//! エディタ（ソース表示とライブ表示）の描画と、キー入力の扱い。

use super::*;

impl App {
    pub(super) fn editor_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, live: bool) {
        let _t = crate::profile::span("editor_ui");
        let Self {
            tabs,
            vault,
            completion,
            completion_dismissed,
            cfg,
            active,
            deferred_events,
            ime_composing,
            hover_cache,
            embed_cache,
            embed_heights,
            query_heights,
            query_results,
            generation,
            read_html,
            plain_paste,
            find: find_bar,
            vim: vim_state,
            theme,
            callout_folds,
            props_panel,
            player,
            plugins,
            ..
        } = self;
        let (Some(tab), Some(vault)) = (tabs.get_mut(*active), vault.as_ref()) else {
            return;
        };
        let ctx = ui.ctx().clone();
        let title = tab.title().to_string();
        let id = editor_id(&tab.path);
        let size = cfg.font_size;
        let colors = theme.colors(cfg.dark);

        // 補完ポップアップが開いている間は、決定/移動キーをエディタより先に受け取る
        let mut accept = false;
        if let Some(c) = completion.as_mut().filter(|c| !c.items.is_empty()) {
            ctx.input_mut(|input| {
                if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    c.selected = (c.selected + 1) % c.items.len();
                }
                if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    c.selected = (c.selected + c.items.len() - 1) % c.items.len();
                }
                accept = input.consume_key(Modifiers::NONE, Key::Enter)
                    | input.consume_key(Modifiers::NONE, Key::Tab);
                if input.consume_key(Modifiers::NONE, Key::Escape) {
                    *completion_dismissed = Some(c.start);
                }
            });
        }

        let mut scroll_to_cursor: Option<CCursor> = None;
        // UTF-8 でないノートは、選択とコピーだけできる
        let read_only = tab.encoding.is_some() && tab.conflict.is_none();
        // ---- Vimキーバインド ----
        let vim_on = cfg.vim && !read_only;
        if vim_state.helix != cfg.helix {
            // 流派を切り替えたら、途中のキーや選択を捨てる
            *vim_state = Vim::default();
            vim_state.helix = cfg.helix;
        }
        if vim_on && ctx.memory(|m| m.has_focus(id)) {
            let normal = vim_state.mode != vim::Mode::Insert;
            let mut keys = Vec::new();
            ctx.input_mut(|input| {
                input.events.retain(|e| {
                    if !normal {
                        // 挿入モードでは Esc（と Ctrl+[）だけを受け取る
                        let esc = matches!(e, egui::Event::Key { key: Key::Escape, pressed: true, .. })
                            || matches!(e, egui::Event::Key { key: Key::OpenBracket, pressed: true, modifiers, .. } if modifiers.command_only());
                        if esc {
                            keys.push(vim::Key::Esc);
                        }
                        return !esc;
                    }
                    match vim_keys(e) {
                        Some(ks) => {
                            keys.extend(ks);
                            false
                        }
                        // ノーマルモードでは、本文を直接変える入力をエディタに渡さない
                        None => !changes_text(e) || is_navigation(e),
                    }
                });
            });
            if !keys.is_empty() {
                let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
                let range = state.cursor.char_range().unwrap_or_default();
                let (primary, secondary) = (
                    editor::byte_of_char(&tab.text, range.primary.index.0),
                    editor::byte_of_char(&tab.text, range.secondary.index.0),
                );
                // エンジンが置いた選択のままなら、エンジンの頭の位置を使う（選択の表示では、
                // 主の端が頭の次の文字になっているため、そのまま読むと1文字ずつずれる）
                let mut cursor = match vim_state.synced {
                    Some((p, s, head)) if (p, s) == (primary, secondary) => {
                        head.min(tab.text.len())
                    }
                    _ => primary,
                };
                // Vim のノーマルモードではカーソルを改行の上に置かない（Helix は行末の改行も選べる）
                if vim_state.mode == vim::Mode::Normal && !vim_state.helix {
                    cursor = vim::clamp_normal(&tab.text, cursor);
                }
                let mut undoer = state.undoer();
                let mut changed = false;
                // 1行や1語ずつの移動は、畳んだ見出しの中を飛び越す（検索や `G` では、そこを開く）
                let steps = keys.iter().all(|k| {
                    matches!(k, vim::Key::Char(c) if "hjklwbeWBE{}".contains(*c) || c.is_ascii_digit())
                        || matches!(k, vim::Key::CtrlD | vim::Key::CtrlU)
                });
                let vertical = keys.iter().any(|k| {
                    matches!(
                        k,
                        vim::Key::Char('j' | 'k' | '{' | '}') | vim::Key::CtrlD | vim::Key::CtrlU
                    )
                });
                let from = cursor;
                for key in keys {
                    let before = (
                        CCursorRange::one(CCursor::new(editor::char_of_byte(&tab.text, cursor))),
                        tab.text.clone(),
                    );
                    let fx = vim_state.handle(&mut tab.text, &mut cursor, key);
                    if fx.changed {
                        // 1キーの変更を1回の「元に戻す」にする
                        undoer.add_undo(&before);
                        changed = true;
                    }
                    if let Some(y) = fx.yank {
                        ctx.copy_text(y);
                    }
                    match fx.cmd {
                        Some(vim::Cmd::Undo(n) | vim::Cmd::Redo(n)) => {
                            let redo = matches!(fx.cmd, Some(vim::Cmd::Redo(_)));
                            for _ in 0..n {
                                let current = (
                                    CCursorRange::one(CCursor::new(editor::char_of_byte(
                                        &tab.text, cursor,
                                    ))),
                                    tab.text.clone(),
                                );
                                let restored = if redo {
                                    undoer.redo(&current).cloned()
                                } else {
                                    undoer.undo(&current).cloned()
                                };
                                let Some((range, text)) = restored else { break };
                                tab.text = text;
                                cursor = vim::clamp_normal(
                                    &tab.text,
                                    editor::byte_of_char(&tab.text, range.primary.index.0),
                                );
                                vim_state.anchor = cursor;
                                changed = true;
                            }
                        }
                        Some(cmd) => actions.push(Action::Vim(cmd)),
                        None => {}
                    }
                }
                if let Some(to) = tab
                    .folds
                    .skip(&tab.text, from, cursor, vertical)
                    .filter(|_| steps)
                {
                    cursor = to;
                }
                state.set_undoer(undoer);
                let to_char = |b: usize| CCursor::new(editor::char_of_byte(&tab.text, b));
                let range = match vim_state.selection(&tab.text, cursor) {
                    Some((a, b)) if cursor < vim_state.anchor => {
                        CCursorRange::two(to_char(b), to_char(a))
                    }
                    Some((a, b)) => CCursorRange::two(to_char(a), to_char(b)),
                    None => CCursorRange::one(to_char(cursor)),
                };
                state.cursor.set_char_range(Some(range));
                state.store(&ctx, id);
                vim_state.synced = Some((
                    editor::byte_of_char(&tab.text, range.primary.index.0),
                    editor::byte_of_char(&tab.text, range.secondary.index.0),
                    cursor,
                ));
                scroll_to_cursor = Some(to_char(cursor));
                tab.cursor = cursor;
                if changed {
                    // 版を上げて、プレビューやアウトラインを作り直させる
                    tab.version += 1;
                    tab.dirty = true;
                    tab.edited_at = Some(Instant::now());
                }
            }
        }

        // ---- 編集補助（リストの継続、インデント、チェックボックス、強調、括弧、貼り付け） ----
        let popup_open = completion.as_ref().is_some_and(|c| !c.items.is_empty());
        let helpers = !read_only && (!vim_on || vim_state.mode == vim::Mode::Insert);
        if helpers && ctx.memory(|m| m.has_focus(id)) && !popup_open && !*ime_composing {
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            let range = state.cursor.char_range();
            let chars = range.map_or(0..0, |r| {
                let r = r.as_sorted_char_range();
                r.start.0..r.end.0
            });
            let sel = editor::byte_of_char(&tab.text, chars.start)
                ..editor::byte_of_char(&tab.text, chars.end);
            let text = &tab.text;
            let (smart_lists, auto_pair) = (cfg.smart_lists, cfg.auto_pair);
            // 書式付きのコピーなら、Markdown にしたもの
            let markdown = |pasted: &str| {
                if !cfg.paste_html || *plain_paste > 0 {
                    return None;
                }
                robsidian_core::html::to_markdown(&read_html()?, pasted)
            };
            let picked = ctx.input_mut(|input| {
                take_edit_event(&mut input.events, deferred_events, |key| match key {
                    EditKey::Enter if !smart_lists => None,
                    EditKey::Tab(_) if !smart_lists => None,
                    EditKey::Type(_) if !auto_pair => None,
                    EditKey::Enter => table::navigate(text, sel.clone(), table::Move::Down)
                        .or_else(|| edit::on_enter(text, sel.clone()))
                        .map(Some),
                    EditKey::Tab(back) => {
                        let to = if *back {
                            table::Move::Prev
                        } else {
                            table::Move::Next
                        };
                        table::navigate(text, sel.clone(), to)
                            .or_else(|| edit::on_tab(text, sel.clone(), *back))
                            .map(Some)
                    }
                    EditKey::Checkbox => Some(Some(edit::toggle_checkbox(text, sel.clone()))),
                    EditKey::Wrap(marker) => {
                        Some(Some(edit::toggle_wrap(text, sel.clone(), marker)))
                    }
                    EditKey::Type(ch) => edit::on_type(text, sel.clone(), *ch).map(Some),
                    EditKey::Paste(pasted) => edit::paste_url(text, sel.clone(), pasted)
                        .or_else(|| edit::paste_markdown(text, sel.clone(), &markdown(pasted)?))
                        .or_else(|| table::paste_tsv(text, sel.clone(), pasted))
                        .map(Some),
                    EditKey::PasteImage(_) => Some(None),
                })
            });
            match picked {
                Some((_, Some(change))) => {
                    // 表のセルの移動のように、カーソルだけが動くこともある
                    let changed = tab.text[change.range.clone()] != change.insert;
                    if changed {
                        // 変更前の状態をTextEditの「元に戻す」履歴に積んでおく（Ctrl+Zで戻せるように）
                        let mut undoer = state.undoer();
                        undoer.add_undo(&(range.unwrap_or_default(), tab.text.clone()));
                        state.set_undoer(undoer);
                        change.apply(&mut tab.text);
                        tab.dirty = true;
                        tab.edited_at = Some(Instant::now());
                        tab.version += 1;
                    }
                    let a = CCursor::new(editor::char_of_byte(&tab.text, change.select.start));
                    let b = CCursor::new(editor::char_of_byte(&tab.text, change.select.end));
                    let new_range = if a == b {
                        CCursorRange::one(a)
                    } else {
                        CCursorRange::two(a, b)
                    };
                    state.cursor.set_char_range(Some(new_range));
                    state.store(&ctx, id);
                    tab.cursor = change.select.end;
                }
                Some((EditKey::PasteImage(image), None)) => {
                    tab.cursor = sel.end;
                    actions.push(Action::PasteImage(image));
                }
                _ => {}
            }
        }

        if tab.focus {
            // ダイアログを閉じた直後のフレームでは、egui が前のフレームのモーダルより下へのフォーカスを止める。
            // その間は要求を保留し、次のフレームで要求し直す
            if ctx.memory(|m| m.is_above_modal_layer(ui.layer_id())) {
                tab.focus = false;
                ctx.memory_mut(|m| m.request_focus(id));
            } else {
                ctx.request_repaint();
            }
        }
        // ライブ表示ではfrontmatterを畳むので、カーソルが入り込まないよう本文の先頭へ寄せる
        let fm_end = if live {
            robsidian_core::props::block(&tab.text).map(|r| r.end)
        } else {
            None
        };
        if let (Some(end), true) = (fm_end, ctx.memory(|m| m.has_focus(id))) {
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            let end_char = editor::char_of_byte(&tab.text, end);
            if state
                .cursor
                .char_range()
                .is_none_or(|r| r.primary.index.0 < end_char)
            {
                state
                    .cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(end_char))));
                state.store(&ctx, id);
                tab.cursor = end;
            }
        }
        if let Some(byte) = tab.place_cursor.take() {
            let ccursor = CCursor::new(editor::char_of_byte(&tab.text, byte));
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(CCursorRange::one(ccursor)));
            state.store(&ctx, id);
            tab.cursor = byte;
        }
        let mut scroll_to = scroll_to_cursor.take();
        if let Some(range) = tab.select.take() {
            let a = CCursor::new(editor::char_of_byte(&tab.text, range.start));
            let b = CCursor::new(editor::char_of_byte(&tab.text, range.end));
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            state.cursor.set_char_range(Some(if a == b {
                CCursorRange::one(a)
            } else {
                CCursorRange::two(a, b)
            }));
            state.store(&ctx, id);
            tab.cursor = range.end;
            scroll_to = Some(b);
        }
        if let Some(line) = tab.jump.take() {
            let byte = editor::line_start(&tab.text, line);
            let ccursor = CCursor::new(editor::char_of_byte(&tab.text, byte));
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(CCursorRange::one(ccursor)));
            state.store(&ctx, id);
            ctx.memory_mut(|m| m.request_focus(id));
            scroll_to = Some(ccursor);
        }

        // リンクや検索で移った先が畳まれていたら、開く
        if !tab.folds.hidden().is_empty() {
            let state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            if let Some(r) = state.cursor.char_range() {
                let at = editor::byte_of_char(&tab.text, r.primary.index.0);
                tab.folds.reveal(&tab.text, at);
            }
        }

        // Live Preview: カーソル（選択範囲）が触れている要素だけ記法を見せる。
        // 組版はTextEditが入力を処理する前の状態で決めるので、カーソルが動いた直後は1フレーム遅れる
        // （下で再描画を要求して追従させる）。
        let span = |range: Option<CCursorRange>| {
            range.map(|r| {
                let (a, b) = (r.primary.index.0, r.secondary.index.0);
                (a.min(b), a.max(b))
            })
        };
        let focused = ctx.memory(|m| m.has_focus(id));
        let cursor = if live && focused {
            span(TextEdit::load_state(&ctx, id).and_then(|s| s.cursor.char_range()))
        } else {
            None
        };

        // 画像の埋め込みは、読み込み済みならその場に表示する
        let max_width =
            (ui.available_width() - 2.0 * side_margin(ui.available_width(), cfg) - 24.0).max(80.0);
        let pending = std::cell::Cell::new(false);
        let note_path = tab.path.clone();
        let embed_key = |path: &str, heading: Option<&str>| {
            format!("{path}#{}@{}", heading.unwrap_or(""), max_width as u32)
        };
        let query_key = |query: &str| format!("{query}@{}", max_width as u32);
        let query_height = |query: &str| -> Option<f32> {
            Some(
                query_heights
                    .get(&query_key(query))
                    .copied()
                    .unwrap_or(EMBED_ESTIMATE),
            )
        };
        let note_embed = |target: &str| -> Option<f32> {
            let heading = hover::split_target(target).1;
            let path = hover::embed_path(vault, target, &note_path)?;
            let height = embed_heights.get(&embed_key(&path, heading)).copied();
            Some(height.unwrap_or(EMBED_ESTIMATE))
        };
        let load_image = |target: &str| -> Option<(egui::TextureId, egui::Vec2)> {
            let rel = vault
                .resolve_file(target, &note_path)
                .filter(|p| preview::is_image(p))?;
            let uri = preview::file_uri(vault, rel);
            let options = egui::TextureOptions::LINEAR;
            match ctx.try_load_texture(&uri, options, egui::load::SizeHint::default()) {
                Ok(egui::load::TexturePoll::Ready { texture }) => {
                    let scale = (max_width / texture.size.x)
                        .min(420.0 / texture.size.y)
                        .min(1.0);
                    Some((texture.id, texture.size * scale))
                }
                Ok(egui::load::TexturePoll::Pending { .. }) => {
                    pending.set(true);
                    None
                }
                Err(_) => None,
            }
        };
        let image_size = |target: &str| load_image(target).map(|(_, size)| size);

        let (marks, current_mark) = find_bar
            .as_ref()
            .filter(|f| f.key.as_ref().is_some_and(|k| k.0 == tab.path))
            .map_or((&[][..], None), |f| (&f.matches[..], f.current));
        let marks_key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            // テーマの色が変わったら組版をやり直す
            let folds = tab.folds.version;
            (marks, current_mark, theme.generation, folds).hash(&mut h);
            h.finish()
        };
        let key: LayoutKey = (size, cfg.dark, live, cursor, max_width as u32, marks_key);
        // カーソルと検索の一致のほかが変わったら、ブロックごとの組版も捨てる
        let blocks_key = (size, cfg.dark, live, max_width as u32, theme.generation);
        let pane = PANE.with(std::cell::Cell::get);
        let layout = tab.layouts.entry(pane).or_default();
        let stale = std::mem::take(&mut layout.stale);
        if layout.blocks_key != Some(blocks_key) || stale {
            layout.blocks_key = Some(blocks_key);
            layout.blocks.clear();
        }
        if layout.key != Some(key) || stale {
            layout.key = Some(key);
            layout.blocks.invalidate();
        }
        let Tab {
            text,
            layouts,
            folds,
            ..
        } = tab;
        let blocks = &mut layouts.entry(pane).or_default().blocks;
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
            let _t = crate::profile::span("editor.layouter");
            if blocks.needs(buf.as_str()) {
                let _t = crate::profile::span("editor.decorate");
                folds.sync(buf.as_str());
                let math_size = |tex: &str, display: bool| {
                    let b = math_view::layout(
                        &ctx,
                        tex,
                        math_font(size, display),
                        display,
                        colors.text,
                    );
                    Some(b.size())
                };
                let fold_path = tab.path.clone();
                let callout_open =
                    |line: usize| callout_folds.get(&(fold_path.clone(), line)).copied();
                let options = editor::Options {
                    size,
                    colors: &colors,
                    live,
                    cursor,
                    image: &image_size,
                    note_embed: &note_embed,
                    math: &math_size,
                    callout_open: &callout_open,
                    query: &query_height,
                    hide_frontmatter: live && cfg.features.properties,
                    hidden: folds.hidden(),
                    marks,
                    current_mark,
                };
                blocks.update(buf.as_str(), &options);
            }
            // 組み立て済みの文は egui が段落ごとに覚えている。毎回 egui に頼むこと
            // （頼まない描画があると、egui は使われなかった段落を捨て、次の編集で全体を組み直すことになる）
            let mut job = blocks.job().clone();
            job.wrap.max_width = wrap_width;
            let _t = crate::profile::span("editor.galley");
            ui.fonts_mut(|f| f.layout_job(job))
        };

        let side = side_margin(ui.available_width(), cfg);
        let block_cursor = vim_on && vim_state.mode != vim::Mode::Insert;
        let mut props_changed: Option<String> = None;
        let (output, background, painter) = ScrollArea::vertical()
            .id_salt(("editor-scroll", id))
            .auto_shrink(false)
            .show(ui, |ui| {
                let (output, background) = egui::Frame::NONE
                    .inner_margin(egui::Margin {
                        left: 0,
                        right: 0,
                        top: 12,
                        bottom: 12,
                    })
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            ui.add_space(side);
                            ui.vertical(|ui| {
                                ui.set_width((ui.available_width() - side).max(80.0));
                                // 文字より後ろに描く装飾（コードブロックの背景）の場所を先に確保しておく
                                if live && cfg.features.properties {
                                    if let Some(new) =
                                        props_panel.show(ui, &note_path, text, &colors, vault)
                                    {
                                        props_changed = Some(new);
                                    }
                                    if let Some(msg) = props_panel.message.take() {
                                        actions.push(Action::Toast(msg));
                                    }
                                    if let Some((old, new)) = props_panel.pending_rename_all.take()
                                    {
                                        actions.push(Action::RenameProperty(old, new));
                                    }
                                    // 型を変えた: .obsidian/types.json に書く
                                    if let Some((key, ty)) = props_panel.pending_type.take() {
                                        if let Err(e) = vault.set_property_type(&key, ty) {
                                            actions.push(Action::Toast(format!(
                                                "型を保存できません: {e:#}"
                                            )));
                                        }
                                        props_panel.forget_types();
                                    }
                                }
                                let background = ui.painter().add(egui::Shape::Noop);
                                if block_cursor {
                                    // ノーマルモードは下でブロック型のカーソルを描く
                                    ui.visuals_mut().text_cursor.stroke.width = 0.0;
                                }
                                let _t = crate::profile::span("editor.textedit");
                                let mut fixed = text.as_str();
                                let buffer: &mut dyn egui::TextBuffer =
                                    if read_only { &mut fixed } else { text };
                                let output = TextEdit::multiline(buffer)
                                    .id(id)
                                    .frame(egui::Frame::NONE)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(30)
                                    .event_filter(egui::EventFilter {
                                        tab: true,
                                        horizontal_arrows: true,
                                        vertical_arrows: true,
                                        // Vimでは Esc でノーマルモードに戻るので、フォーカスを手放さない
                                        escape: vim_on,
                                    })
                                    .layouter(&mut layouter)
                                    .show(ui);
                                output.response.response.clone().named(&title);
                                (output, background)
                            })
                            .inner
                        })
                        .inner
                    })
                    .inner;
                if let Some(ccursor) = scroll_to {
                    let rect = output.galley.pos_from_cursor(ccursor);
                    let rect = rect
                        .translate(output.galley_pos.to_vec2())
                        .expand2(egui::vec2(0.0, 60.0));
                    ui.scroll_to_rect(rect, Some(Align::Center));
                }
                (output, background, ui.painter().clone())
            })
            .inner;
        if let Some(new) = props_changed {
            // プロパティ欄での変更。本文側のカーソルは、frontmatterの長さの変化だけずらす
            let delta = new.len() as isize - tab.text.len() as isize;
            let cursor = (tab.cursor as isize + delta).clamp(0, new.len() as isize) as usize;
            let cursor = (0..=cursor)
                .rev()
                .find(|&c| new.is_char_boundary(c))
                .unwrap_or(0);
            replace_text_undoable(&ctx, tab, new, cursor..cursor);
        }
        if pending.get() {
            tab.layouts.entry(pane).or_default().stale = true;
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if live && response_focus(&output) && span(output.cursor_range) != cursor {
            ctx.request_repaint();
        }

        // ---- 装飾の上描き ----
        let clip = painter.clip_rect();
        let origin = output.galley_pos.to_vec2();
        let left = output.galley_pos.x;
        // 右端はエディタ自身の幅で決める（分割表示で隣の列にはみ出さないように）
        let right = output.response.response.rect.right().max(left + 40.0);
        // 装飾の位置は、行の表から二分探索で引く（pos_from_cursor は先頭から順にたどるので、長いノートで遅い）
        let rows = editor::RowIndex::new(&output.galley);
        let row = |ch: usize| rows.pos(&output.galley, ch).translate(origin);
        let mut behind = Vec::new();
        let mut toggle = None;
        let mut fold_toggle = None;
        let mut heading_toggle = None;
        let mut relayout = false;
        // 整形して見せている表は、元の文字と場所が合わない。押したセルを覚えておき、
        // 離したときにそのセルへカーソルを置く
        let pressed = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()));
        let mut pressed_cell = None;
        let _deco_t = crate::profile::span("editor.paint_decos");
        let decos = tab.layouts.get(&pane).map_or(&[][..], |l| l.blocks.decos());
        for deco in decos {
            let (a, b) = (row(deco.chars.start), row(deco.chars.end));
            if b.bottom() < clip.top() || a.top() > clip.bottom() {
                continue;
            }
            let span = egui::Rect::from_min_max(
                a.left_top(),
                egui::pos2(b.right().max(a.left()), a.bottom()),
            );
            match &deco.kind {
                editor::DecoKind::Code => {
                    let rect = egui::Rect::from_min_max(
                        egui::pos2(left - 10.0, a.top() - 3.0),
                        egui::pos2(right + 10.0, b.bottom() + 3.0),
                    );
                    behind.push(egui::Shape::rect_filled(rect, 0.0, colors.code_bg));
                }
                editor::DecoKind::Heading => {
                    let near = egui::Rect::from_min_max(
                        egui::pos2(left - 22.0, a.top()),
                        egui::pos2(right, b.bottom()),
                    );
                    let near = ui.rect_contains_pointer(near.intersect(clip));
                    if !near && tab.folds.hidden().is_empty() {
                        continue;
                    }
                    let line = editor::byte_of_char(&tab.text, deco.chars.start);
                    let closed = tab.folds.is_closed(line);
                    if closed {
                        painter.text(
                            egui::pos2(b.right() + 6.0, b.center().y),
                            Align2::LEFT_CENTER,
                            "…",
                            egui::FontId::new(size, egui::FontFamily::Proportional),
                            colors.dim,
                        );
                    }
                    // 開いている見出しの三角は、その行を指しているときだけ見せる
                    if closed || (near && fold::foldable(&tab.text, line)) {
                        let c = egui::pos2(left - 12.0, a.center().y);
                        let hit = id.with(("fold-heading", line));
                        if fold_arrow(ui, &painter, hit, c, size, !closed, colors.dim) {
                            heading_toggle = Some(line);
                        }
                    }
                }
                editor::DecoKind::Bullet => {
                    painter.circle_filled(span.center(), size * 0.17, colors.dim);
                }
                editor::DecoKind::Quote => {
                    let x = left + 2.0;
                    let stroke = egui::Stroke::new(3.0, colors.dim.gamma_multiply(0.7));
                    painter
                        .line_segment([egui::pos2(x, a.top()), egui::pos2(x, b.bottom())], stroke);
                }
                editor::DecoKind::Rule => {
                    let y = a.center().y;
                    let stroke = egui::Stroke::new(1.0, colors.dim.gamma_multiply(0.7));
                    painter.line_segment([egui::pos2(left, y), egui::pos2(right, y)], stroke);
                }
                editor::DecoKind::Checkbox(status) => {
                    let side = size * 0.95;
                    let rect = egui::Rect::from_center_size(span.center(), egui::vec2(side, side));
                    let (c, u) = (rect.center(), side * 0.5);
                    let mark = egui::Stroke::new(1.8, colors.code_bg);
                    match status {
                        ' ' => {
                            let stroke = egui::Stroke::new(1.3, colors.dim);
                            painter.rect_stroke(rect, 3.0, stroke, egui::StrokeKind::Inside);
                        }
                        'x' | 'X' => {
                            painter.rect_filled(rect, 3.0, colors.accent);
                            let points = vec![
                                c + egui::vec2(-0.5 * u, 0.0),
                                c + egui::vec2(-0.12 * u, 0.4 * u),
                                c + egui::vec2(0.55 * u, -0.4 * u),
                            ];
                            painter.add(egui::Shape::line(points, mark));
                        }
                        // 進行中: 左半分を塗る
                        '/' => {
                            let stroke = egui::Stroke::new(1.3, colors.accent);
                            painter.rect_stroke(rect, 3.0, stroke, egui::StrokeKind::Inside);
                            let half =
                                egui::Rect::from_min_max(rect.min, egui::pos2(c.x, rect.max.y));
                            painter.rect_filled(
                                half,
                                egui::CornerRadius {
                                    nw: 3,
                                    sw: 3,
                                    ne: 0,
                                    se: 0,
                                },
                                colors.accent,
                            );
                        }
                        // 取り消し: 横線
                        '-' => {
                            painter.rect_filled(rect, 3.0, colors.dim);
                            painter.line_segment(
                                [c + egui::vec2(-0.5 * u, 0.0), c + egui::vec2(0.5 * u, 0.0)],
                                mark,
                            );
                        }
                        // そのほか（`>` `!` `?` など）は、その文字を描く
                        other => {
                            painter.rect_filled(rect, 3.0, colors.accent.gamma_multiply(0.75));
                            painter.text(
                                c,
                                Align2::CENTER_CENTER,
                                other.to_string(),
                                egui::FontId::new(size * 0.75, fonts::bold()),
                                colors.code_bg,
                            );
                        }
                    }
                    // クリックで切り替える（カーソルは動かさない）
                    if clip.contains_rect(rect) {
                        let hit = ui.interact(
                            rect.expand(2.0),
                            id.with(("checkbox", deco.chars.start)),
                            egui::Sense::click(),
                        );
                        if hit.hovered() {
                            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        let label = match status {
                            ' ' => "クリックで完了にする",
                            _ => "クリックで未完了に戻す",
                        };
                        if hit.button_named(label).on_hover_text(label).clicked() {
                            // Obsidian と同じく、未完了なら完了に、それ以外の状態なら未完了に戻す
                            let next = if *status == ' ' { 'x' } else { ' ' };
                            toggle = Some((deco.chars.start + 1, next));
                        }
                    }
                }
                editor::DecoKind::Table(rows) => {
                    let pad = egui::vec2(10.0, 0.0);
                    let cells: Vec<Vec<_>> = rows
                        .iter()
                        .enumerate()
                        .map(|(r, table_row)| {
                            let color = if r == 0 { colors.heading } else { colors.text };
                            table_row
                                .cells
                                .iter()
                                .map(|c| {
                                    let job = editor::inline_job(c, size, &colors, color);
                                    ctx.fonts_mut(|f| f.layout_job(job))
                                })
                                .collect()
                        })
                        .collect();
                    let columns = cells.iter().map(Vec::len).max().unwrap_or(0);
                    let mut xs = vec![left];
                    for col in 0..columns {
                        let widest = cells
                            .iter()
                            .filter_map(|r| r.get(col))
                            .map(|g| g.size().x)
                            .fold(24.0, f32::max);
                        xs.push(xs[col] + widest + pad.x * 2.0);
                    }
                    let table_right = xs[columns];
                    let line = egui::Stroke::new(1.0, colors.dim.gamma_multiply(0.5));
                    for (r, (table_row, galleys)) in rows.iter().zip(&cells).enumerate() {
                        let top = row(table_row.chars.start).top();
                        // 見出し行は、畳んだ区切り行の高さも含めて次の行の上端までとする
                        let bottom = match rows.get(r + 1).filter(|_| r == 0) {
                            Some(next) => row(next.chars.start).top(),
                            None => row(table_row.chars.end).bottom(),
                        };
                        if r == 0 {
                            let header = egui::Rect::from_min_max(
                                egui::pos2(left, top),
                                egui::pos2(table_right, bottom),
                            );
                            painter.rect_filled(header, 0.0, colors.code_bg);
                            painter.hline(left..=table_right, top, line);
                        }
                        for (col, galley) in galleys.iter().enumerate() {
                            let y = (top + bottom - galley.size().y) * 0.5;
                            painter.galley(
                                egui::pos2(xs[col] + pad.x, y),
                                galley.clone(),
                                colors.text,
                            );
                        }
                        painter.hline(left..=table_right, bottom, line);
                        if let Some(p) = pressed.flatten().filter(|p| {
                            clip.contains(*p)
                                && (top..bottom).contains(&p.y)
                                && (left..table_right).contains(&p.x)
                        }) {
                            let col = xs.partition_point(|x| *x <= p.x).saturating_sub(1);
                            let line = editor::byte_of_char(&tab.text, table_row.chars.start);
                            pressed_cell = Some(table::cell(&tab.text, line, col));
                        }
                    }
                    for x in &xs {
                        painter.vline(*x, a.top()..=b.bottom(), line);
                    }
                }
                editor::DecoKind::Callout {
                    color,
                    first,
                    label,
                    fold,
                } => {
                    let rect = egui::Rect::from_min_max(
                        egui::pos2(left - 8.0, a.top() - if *first { 3.0 } else { 0.0 }),
                        egui::pos2(right + 8.0, b.bottom()),
                    );
                    behind.push(egui::Shape::rect_filled(
                        rect,
                        0.0,
                        color.gamma_multiply(0.13),
                    ));
                    let bar =
                        egui::Rect::from_min_size(rect.left_top(), egui::vec2(3.0, rect.height()));
                    behind.push(egui::Shape::rect_filled(bar, 0.0, *color));
                    if let Some((text, at)) = label {
                        painter.text(
                            row(*at).left_center(),
                            Align2::LEFT_CENTER,
                            text,
                            egui::FontId::new(size, fonts::bold()),
                            *color,
                        );
                    }
                    // 折りたためるコールアウトは、右端の三角で開閉する（カーソルは動かさない）
                    if let Some((line, open)) = fold {
                        let c = egui::pos2(right - 6.0, a.center().y);
                        let hit = fold_arrow(
                            ui,
                            &painter,
                            id.with(("fold", *line)),
                            c,
                            size,
                            *open,
                            *color,
                        );
                        if hit {
                            fold_toggle = Some((*line, !*open));
                        }
                    }
                }
                editor::DecoKind::Audio(target) => {
                    let top = a.top() + editor::line_height(size) + 4.0;
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(left, top),
                        egui::vec2((right - left).clamp(80.0, 460.0), editor::AUDIO_HEIGHT),
                    );
                    behind.push(egui::Shape::rect_filled(rect, 16.0, colors.code_bg));
                    let file = vault.resolve_file(target, &tab.path).map(str::to_string);
                    let playing = player
                        .as_ref()
                        .filter(|p| Some(&p.path) == file.as_ref() && !p.finished());
                    // 再生 / 停止のボタン（文字ではなく図形で描く）
                    let c = egui::pos2(rect.left() + 16.0, rect.center().y);
                    let r = 6.0;
                    let mark = if file.is_none() {
                        colors.dim
                    } else {
                        colors.accent
                    };
                    if playing.is_some() {
                        painter.rect_filled(
                            egui::Rect::from_center_size(c, egui::vec2(r * 1.6, r * 1.6)),
                            1.0,
                            mark,
                        );
                    } else {
                        painter.add(egui::Shape::convex_polygon(
                            vec![
                                c + egui::vec2(-r * 0.7, -r),
                                c + egui::vec2(-r * 0.7, r),
                                c + egui::vec2(r, 0.0),
                            ],
                            mark,
                            egui::Stroke::NONE,
                        ));
                    }
                    let name = file_name(file.as_deref().unwrap_or(target)).to_string();
                    let label = match (&file, playing) {
                        (None, _) => format!("{name}（見つかりません）"),
                        (_, Some(p)) => format!("{name}   {}", p.progress_label()),
                        _ => name,
                    };
                    painter.with_clip_rect(rect.intersect(clip)).text(
                        egui::pos2(rect.left() + 32.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        label,
                        egui::FontId::proportional(size * 0.9),
                        colors.text,
                    );
                    if let Some(p) = playing {
                        // 進み具合の細い線
                        let frac = p.fraction();
                        let track = egui::Rect::from_min_max(
                            egui::pos2(rect.left() + 32.0, rect.bottom() - 5.0),
                            egui::pos2(rect.right() - 16.0, rect.bottom() - 3.0),
                        );
                        painter.rect_filled(track, 1.0, colors.dim.gamma_multiply(0.4));
                        let mut done = track;
                        done.set_right(track.left() + track.width() * frac);
                        painter.rect_filled(done, 1.0, colors.accent);
                        ctx.request_repaint_after(std::time::Duration::from_millis(200));
                    }
                    if let Some(file) = file.filter(|_| clip.intersects(rect)) {
                        let hit = ui.interact(
                            rect,
                            id.with(("audio", deco.chars.start)),
                            egui::Sense::click(),
                        );
                        if hit.hovered() {
                            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        let tip = match playing {
                            Some(_) => "止める",
                            None => "再生する",
                        };
                        if hit.button_named(tip).on_hover_text(tip).clicked() {
                            actions.push(Action::PlayAudio(file));
                        }
                    }
                }
                editor::DecoKind::NoteEmbed(target) => {
                    let heading = hover::split_target(target).1;
                    let Some(path) = hover::embed_path(vault, target, &tab.path) else {
                        continue;
                    };
                    let key = embed_key(&path, heading);
                    let reserved = embed_heights.get(&key).copied().unwrap_or(EMBED_ESTIMATE);
                    let top = a.top() + editor::line_height(size) + 4.0;
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(left, top),
                        egui::vec2((right - left).max(80.0), reserved),
                    );
                    behind.push(egui::Shape::rect_filled(rect, 4.0, colors.code_bg));
                    let bar =
                        egui::Rect::from_min_size(rect.left_top(), egui::vec2(3.0, rect.height()));
                    behind.push(egui::Shape::rect_filled(bar, 0.0, colors.accent));
                    let inner = rect.shrink2(egui::vec2(14.0, 8.0));
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(egui::Rect::from_min_size(
                                inner.min,
                                egui::vec2(inner.width(), f32::INFINITY),
                            ))
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(rect.intersect(clip));
                    hover::embed_ui(&mut child, vault, embed_cache, &path, heading);
                    // 実際の高さを覚え、確保した場所と違えば組版をやり直す
                    let used = (child.min_rect().height() + 16.0).min(EMBED_MAX);
                    if (used - reserved).abs() > 1.0 {
                        embed_heights.insert(key, used);
                        relayout = true;
                        ctx.request_repaint();
                    }
                }
                editor::DecoKind::Query(query) => {
                    // 結果は索引が変わるか日付が変わったときだけ作り直す
                    let today = chrono::Local::now().date_naive();
                    let fresh = query_results
                        .get(query)
                        .is_some_and(|(g, d, _)| *g == *generation && *d == today);
                    if !fresh {
                        // リンクをプレビューと同じ形にする
                        let md = preview::to_preview(
                            &preview::render_query(query, vault, today),
                            &tab.path,
                            vault,
                        );
                        query_results.insert(query.clone(), (*generation, today, md));
                    }
                    let Some((_, _, md)) = query_results.get(query) else {
                        continue;
                    };
                    let key = query_key(query);
                    let reserved = query_heights.get(&key).copied().unwrap_or(EMBED_ESTIMATE);
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(left, a.top() + 2.0),
                        egui::vec2((right - left).max(80.0), reserved),
                    );
                    behind.push(egui::Shape::rect_filled(rect, 4.0, colors.code_bg));
                    let inner = rect.shrink2(egui::vec2(14.0, 8.0));
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(egui::Rect::from_min_size(
                                inner.min,
                                egui::vec2(inner.width(), f32::INFINITY),
                            ))
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_clip_rect(rect.intersect(clip));
                    CommonMarkViewer::new()
                        .max_image_width(Some(inner.width().max(80.0) as usize))
                        .show_with_id(
                            egui::Id::unique(("query", &tab.path, query)),
                            &mut child,
                            embed_cache,
                            md,
                        );
                    let used = (child.min_rect().height() + 16.0).min(EMBED_MAX);
                    if (used - reserved).abs() > 1.0 {
                        query_heights.insert(key, used);
                        relayout = true;
                        ctx.request_repaint();
                    }
                }
                editor::DecoKind::Math { tex, display } => {
                    let m = math_view::layout(
                        &ctx,
                        tex,
                        math_font(size, *display),
                        *display,
                        colors.text,
                    );
                    let (x, center) = if *display {
                        (
                            (left + right) / 2.0 - m.w / 2.0,
                            (a.top() + b.bottom()) / 2.0,
                        )
                    } else {
                        // 確保した字間の右端から数式の幅だけ戻る（字間が文字の前後どちらに付いても合う）
                        (b.left() - m.w, a.center().y)
                    };
                    // 上下の中心を、確保した場所の中心にそろえる
                    let baseline = center + (m.asc - m.desc) / 2.0;
                    m.paint(&painter, egui::pos2(x, baseline), colors.text);
                }
                editor::DecoKind::InlineImage(target, shown) => {
                    if let Some((texture, _)) = load_image(target) {
                        // 確保した字間の右端から幅だけ戻り、行の下端にそろえる
                        let rect = egui::Rect::from_min_size(
                            egui::pos2(b.left() - shown.x - 2.0, a.bottom() - shown.y - 2.0),
                            *shown,
                        );
                        let uv =
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                        painter.image(texture, rect, uv, egui::Color32::WHITE);
                    }
                }
                editor::DecoKind::Image(target) => {
                    if let Some((texture, image_size)) = load_image(target) {
                        let top = a.top() + editor::line_height(size) + 4.0;
                        let rect = egui::Rect::from_min_size(egui::pos2(left, top), image_size);
                        let uv =
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                        painter.image(texture, rect, uv, egui::Color32::WHITE);
                    }
                }
            }
        }
        painter.set(background, egui::Shape::Vec(behind));
        if let Some(line) = heading_toggle {
            tab.folds.apply(&tab.text, line, fold::Op::Toggle);
            // 隠れる所にあったカーソルは、見出しの行の終わりへ
            let cursor = tab.cursor.min(tab.text.len());
            if tab.folds.skip(&tab.text, cursor, cursor, false).is_some() {
                let end = tab.text[line..].lines().next().map_or(0, str::len);
                tab.place_cursor = Some(line + end);
                tab.cursor = line + end;
            }
            ctx.request_repaint();
        }
        if let Some((line, open)) = fold_toggle {
            callout_folds.insert((tab.path.clone(), line), open);
            relayout = true;
            ctx.request_repaint();
        }
        if relayout {
            tab.relayout();
        }

        if block_cursor && output.response.response.has_focus() {
            // ノーマルモードではIMEを止める（日本語入力のままでもキーがコマンドとして届くように）
            ctx.output_mut(|o| o.ime = None);
            if let Some(r) = output.cursor_range {
                let (p, s) = (r.primary.index.0, r.secondary.index.0);
                let (pb, sb) = (
                    editor::byte_of_char(&tab.text, p),
                    editor::byte_of_char(&tab.text, s),
                );
                if vim_state.helix {
                    // Helix風: エンジンが置いた選択から変わったとき（マウスで選んだ / クリックした）だけ取り込む
                    let unchanged = vim_state.synced.filter(|&(p, s, _)| (p, s) == (pb, sb));
                    if let Some((_, _, head)) = unchanged {
                        // ブロックカーソルは選択の頭に描く
                        tab.cursor = head;
                    } else if vim_state.mode != vim::Mode::Insert {
                        let (anchor, head) = if p == s {
                            let c = vim::clamp_normal(&tab.text, pb);
                            (c, c)
                        } else if pb > sb {
                            let head =
                                pb - tab.text[..pb].chars().next_back().map_or(0, char::len_utf8);
                            (sb, head)
                        } else {
                            let anchor =
                                sb - tab.text[..sb].chars().next_back().map_or(0, char::len_utf8);
                            (anchor, pb)
                        };
                        vim_state.anchor = anchor;
                        vim_state.clear_extra();
                        tab.cursor = head;
                        vim_state.synced = Some((pb, sb, head));
                    }
                } else if vim_state.mode == vim::Mode::Normal && p != s {
                    // マウスで範囲を選んだらビジュアルモードにする
                    vim_state.mode = vim::Mode::Visual;
                    vim_state.anchor = sb;
                    tab.cursor = if pb > sb {
                        pb - tab.text[..pb].chars().next_back().map_or(0, char::len_utf8)
                    } else {
                        pb
                    };
                } else if vim_state.mode == vim::Mode::Normal {
                    let clamped = vim::clamp_normal(&tab.text, pb);
                    if clamped != pb {
                        let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
                        state
                            .cursor
                            .set_char_range(Some(CCursorRange::one(CCursor::new(
                                editor::char_of_byte(&tab.text, clamped),
                            ))));
                        state.store(&ctx, id);
                        tab.cursor = clamped;
                    }
                }
            }
            let c = editor::char_of_byte(&tab.text, tab.cursor.min(tab.text.len()));
            let here = row(c);
            let after = row(c + 1);
            let width = if tab.text[tab.cursor.min(tab.text.len())..].starts_with('\n')
                || tab.cursor >= tab.text.len()
                || (after.top() - here.top()).abs() > 1.0
            {
                size * 0.55
            } else {
                (after.left() - here.left()).max(2.0)
            };
            let rect = egui::Rect::from_min_size(here.left_top(), egui::vec2(width, here.height()));
            painter.rect_filled(rect, 1.0, colors.accent.gamma_multiply(0.45));
            // 矩形選択と Helix のほかの選択（エディタの選択では表せないので、ここで塗る）
            let mut blocks = vim_state.block_ranges(&tab.text, tab.cursor);
            let extras = vim_state.extra_selections(&tab.text);
            blocks.extend(extras.iter().map(|(r, _)| *r));
            blocks.sort();
            // ほかの選択の頭にも、ブロック型のカーソルを描く
            for &(_, head) in &extras {
                let c = editor::char_of_byte(&tab.text, head);
                let (here, after) = (row(c), row(c + 1));
                let width = if (after.top() - here.top()).abs() > 1.0 {
                    size * 0.55
                } else {
                    (after.left() - here.left()).max(2.0)
                };
                let rect =
                    egui::Rect::from_min_size(here.left_top(), egui::vec2(width, here.height()));
                painter.rect_filled(rect, 1.0, colors.accent.gamma_multiply(0.45));
            }
            let fill = ui.visuals().selection.bg_fill.gamma_multiply(0.6);
            let (mut last_byte, mut last_char) = (0, 0);
            for (a, b) in blocks {
                let ca = last_char + tab.text[last_byte..a].chars().count();
                let cb = ca + tab.text[a..b].chars().count();
                (last_byte, last_char) = (b, cb);
                for ch in ca..cb {
                    let (here, after) = (row(ch), row(ch + 1));
                    let width = if (after.top() - here.top()).abs() > 1.0 {
                        size * 0.55
                    } else {
                        (after.left() - here.left()).max(2.0)
                    };
                    let rect = egui::Rect::from_min_size(
                        here.left_top(),
                        egui::vec2(width, here.height()),
                    );
                    painter.rect_filled(rect, 0.0, fill);
                }
            }
        }
        if let Some((ch, _next)) = toggle {
            let byte = editor::byte_of_char(&tab.text, ch);
            // 完了日や繰り返しの次の回も付ける（core::task::toggle。状態の切り替え方は Obsidian と同じ）
            let line = tab.text[..byte].matches('\n').count();
            if let Some(new) = robsidian_core::task::toggle(&tab.text, line) {
                // Ctrl+Zで戻せるよう、変更前の状態をTextEditの履歴に積む
                let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
                let range = state.cursor.char_range().unwrap_or_default();
                let mut undoer = state.undoer();
                undoer.add_undo(&(range, tab.text.clone()));
                state.set_undoer(undoer);
                state.store(&ctx, id);
                tab.text = new;
                // チェックボックスのクリックでエディタのフォーカスが外れないようにする
                ctx.memory_mut(|m| m.request_focus(id));
                tab.dirty = true;
                tab.edited_at = Some(Instant::now());
                tab.version += 1;
            }
        }

        let response = &output.response.response;
        if response.changed() {
            tab.dirty = true;
            tab.edited_at = Some(Instant::now());
            tab.version += 1;
            // 行頭か空白の直後に `/` を入力したら、コマンドパレットを開く（スラッシュコマンド）
            let typed_slash = ctx.input(|i| {
                i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Text(t) if t == "/"))
            });
            if typed_slash
                && cfg.features.slash_commands
                && !(vim_on && vim_state.mode != vim::Mode::Insert)
            {
                if let Some(c) = output.cursor_range.map(|r| r.primary.index.0) {
                    let at = editor::byte_of_char(&tab.text, c);
                    if at > 0 && tab.text[..at].ends_with('/') {
                        let before = tab.text[..at - 1].chars().next_back();
                        if before.is_none_or(char::is_whitespace) {
                            actions.push(Action::Slash(tab.path.clone(), at - 1));
                        }
                    }
                }
            }
        }
        let cursor_char = output.cursor_range.map(|r| r.primary.index.0);
        if let Some(c) = cursor_char {
            let from = tab.cursor;
            tab.cursor = editor::byte_of_char(&tab.text, c);
            // 矢印で畳んだ見出しの中に入ったら、飛び越す。書き込みで入ったら、開く
            // （次の描画の前に、上の「開く」が効く）
            let pressed = |keys: &[Key]| ctx.input(|i| keys.iter().any(|&k| i.key_pressed(k)));
            let vertical = pressed(&[Key::ArrowDown, Key::ArrowUp, Key::PageDown, Key::PageUp]);
            let step = vertical || pressed(&[Key::ArrowLeft, Key::ArrowRight]);
            if let Some(to) = tab.folds.skip(&tab.text, from, tab.cursor, vertical) {
                if step {
                    let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
                    let primary = CCursor::new(editor::char_of_byte(&tab.text, to));
                    let range = state.cursor.char_range().unwrap_or_default();
                    let range =
                        if range.primary == range.secondary || !ctx.input(|i| i.modifiers.shift) {
                            CCursorRange::one(primary)
                        } else {
                            CCursorRange { primary, ..range }
                        };
                    state.cursor.set_char_range(Some(range));
                    state.store(&ctx, id);
                    tab.cursor = to;
                }
                ctx.request_repaint();
            }
        }
        // 埋め込みの中のリンクのクリックを横取りしてノートを開く
        ctx.output_mut(|out| {
            out.commands.retain(|cmd| {
                if let egui::OutputCommand::OpenUrl(open) = cmd {
                    if let Some(target) = preview::decode_link(&open.url) {
                        actions.push(Action::FollowLink {
                            target,
                            from: tab.path.clone(),
                        });
                        return false;
                    }
                }
                true
            });
        });
        // Ctrl+ホバーでリンク先を覗く
        if response.hovered() && ctx.input(|i| i.modifiers.command) {
            if let Some(pointer) = ctx.pointer_hover_pos() {
                let at = output.galley.cursor_from_pos(pointer - output.galley_pos);
                let byte = editor::byte_of_char(&tab.text, at.index.0);
                let target = editor::link_at(&tab.text, byte);
                let resolved = target.as_deref().and_then(|t| {
                    let (note, heading) = hover::split_target(t);
                    let path = if note.is_empty() {
                        Some(tab.path.as_str())
                    } else {
                        vault.resolve(note, &tab.path)
                    };
                    path.map(|p| (p.to_string(), heading.map(str::to_string)))
                });
                // ページプレビュー（オフなら、リンクの上でも中身は見せない）
                if let Some((path, heading)) = resolved.filter(|_| cfg.features.page_preview) {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                    egui::Tooltip::always_open(
                        ctx.clone(),
                        ui.layer_id(),
                        id.with("hover"),
                        pointer,
                    )
                    .width(hover::WIDTH)
                    .show(|ui| {
                        hover::note_preview(ui, vault, hover_cache, &path, heading.as_deref())
                    });
                }
            }
        }
        // Ctrl+クリックでリンクを辿る
        if response.clicked() && ctx.input(|i| i.modifiers.command) {
            if let Some(target) = editor::follow_at(&tab.text, tab.cursor.min(tab.text.len())) {
                actions.push(Action::FollowLink {
                    target,
                    from: tab.path.clone(),
                });
            }
        }

        if pressed.is_some() {
            ctx.data_mut(|d| d.insert_temp(id.with("pressed-cell"), pressed_cell));
        }
        let cell = ctx
            .data(|d| d.get_temp::<Option<usize>>(id.with("pressed-cell")))
            .flatten()
            .filter(|&c| c <= tab.text.len() && tab.text.is_char_boundary(c));
        if let Some(cell) = cell.filter(|_| {
            response.clicked()
                && !response.double_clicked()
                && !response.triple_clicked()
                && ctx.input(|i| i.modifiers.is_none())
        }) {
            tab.place_cursor = Some(cell);
            tab.cursor = cell;
            ctx.request_repaint();
        }

        // ---- 右クリックのメニュー ----
        if response.secondary_clicked() {
            // 選択範囲の外なら、押した所にカーソルを移す（表の行と列は、カーソルの位置で決まる）
            if let Some(pointer) = response.interact_pointer_pos() {
                let at = output.galley.cursor_from_pos(pointer - output.galley_pos);
                let (a, b) = span(output.cursor_range).unwrap_or_default();
                if a == b || !(a..=b).contains(&at.index.0) {
                    let byte = cell.unwrap_or_else(|| editor::byte_of_char(&tab.text, at.index.0));
                    tab.place_cursor = Some(byte);
                    tab.cursor = byte;
                    ctx.request_repaint();
                }
                tab.focus = true;
            }
        }
        response.context_menu(|ui| {
            let at = tab.cursor.min(tab.text.len());
            let selected = span(output.cursor_range).is_some_and(|(a, b)| a != b);
            if let Some(action) = editor_menu(ui, &tab.text, at, selected, read_only) {
                tab.focus = true;
                actions.extend(action);
            }
        });

        // ---- `[[` 補完 ----
        let cursor = tab.cursor.min(tab.text.len());
        if accept {
            if let Some(c) = completion.take() {
                if let Some(item) = c.items.get(c.selected) {
                    let mut start = c.start.min(cursor);
                    let mut cursor = cursor;
                    let mut insert = item.insert.clone();
                    if let Some((path, line, label)) = &item.mark {
                        let same = *path == tab.path;
                        let text = if same {
                            tab.text.as_str()
                        } else {
                            vault.note(path).map_or("", |n| n.text.as_str())
                        };
                        if let Some(b) = find_block(text, *line, label) {
                            let new = b.new_id(text);
                            insert.push_str(&new);
                            if same {
                                // 同じノートなら、リンクと一緒に書く（元に戻すのも一度で済む）
                                let (at, mark) = b.add_id(text, &new);
                                tab.text.insert_str(at, &mark);
                                if at <= start {
                                    start += mark.len();
                                    cursor += mark.len();
                                }
                            } else {
                                actions.push(Action::MarkBlock {
                                    path: path.clone(),
                                    line: *line,
                                    text: label.clone(),
                                    id: new,
                                });
                            }
                        }
                    }
                    // リンクの補完は `]]` で閉じる。プラグインの補完は `trigger` と入力した語を置き換える
                    let close = if c.plugin.is_some() || tab.text[cursor..].starts_with("]]") {
                        ""
                    } else {
                        "]]"
                    };
                    tab.text
                        .replace_range(start..cursor, &format!("{insert}{close}"));
                    let new_cursor = start + insert.len() + if c.plugin.is_some() { 0 } else { 2 };
                    let ccursor = CCursor::new(editor::char_of_byte(&tab.text, new_cursor));
                    let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
                    state
                        .cursor
                        .set_char_range(Some(CCursorRange::one(ccursor)));
                    state.store(&ctx, id);
                    tab.cursor = new_cursor;
                    tab.dirty = true;
                    tab.edited_at = Some(Instant::now());
                    tab.version += 1;
                }
            }
            return;
        }
        let focused = response.has_focus() && cursor_char.is_some();
        let start = focused
            .then(|| editor::completion_start(&tab.text, cursor))
            .flatten();
        // リンクの補完でなければ、プラグインの補完（`trigger` の文字の後の語）
        let plugin_start = (start.is_none() && focused)
            .then(|| {
                plugins.list.iter().find_map(|p| {
                    if crate::plugins::usable(cfg, vault.root(), p) != crate::plugins::Usable::Yes {
                        return None;
                    }
                    p.manifest.completion.iter().find_map(|c| {
                        let t = c.trigger.chars().next()?;
                        let at = editor::trigger_start(&tab.text, cursor, t)?;
                        let prefix = &tab.text[at + t.len_utf8()..cursor];
                        (prefix.chars().count() >= c.min_chars)
                            .then(|| (p.id.clone(), c.id.clone(), at, prefix.to_string()))
                    })
                })
            })
            .flatten();
        let plugin_at = plugin_start.as_ref().map(|p| p.2);
        if let Some((plugin, cid, at, prefix)) = plugin_start {
            if Some(at) == *completion_dismissed {
                *completion = None;
                return;
            }
            let same = completion.as_ref().is_some_and(|c| {
                c.plugin.as_ref() == Some(&plugin) && c.start == at && c.query == prefix
            });
            if !same {
                // 前の候補は、返事が来るまで残す（入力のたびにちらつかないように）
                let items = completion
                    .take()
                    .filter(|c| c.plugin.as_ref() == Some(&plugin) && c.start == at)
                    .map(|c| c.items)
                    .unwrap_or_default();
                let line = tab.text[..cursor].matches('\n').count() + 1;
                actions.push(Action::PluginComplete {
                    plugin: plugin.clone(),
                    id: cid,
                    path: tab.path.clone(),
                    start: at,
                    prefix: prefix.clone(),
                    line,
                });
                *completion = Some(Completion {
                    start: at,
                    query: prefix,
                    items,
                    selected: 0,
                    plugin: Some(plugin),
                });
            }
        }
        let from_plugin = start.is_none() && plugin_at.is_some();
        let start = start.or(plugin_at);
        let Some(start) = start.filter(|s| Some(*s) != *completion_dismissed) else {
            if start.is_none() {
                *completion_dismissed = None;
            }
            *completion = None;
            return;
        };
        let query = &tab.text[start..cursor];
        if !from_plugin
            && completion
                .as_ref()
                .is_none_or(|c| c.plugin.is_some() || c.start != start || c.query != query)
        {
            let items = match query.split_once('#') {
                // `[[ノート#見出し` → そのノートの見出しを候補にする（`[[#見出し` は同じノート）
                Some((note, heading)) => {
                    let target = if note.trim().is_empty() {
                        Some(tab.path.as_str())
                    } else {
                        vault.resolve(note, &tab.path)
                    };
                    let same = target == Some(tab.path.as_str());
                    let text = if same {
                        Some(tab.text.as_str())
                    } else {
                        target.and_then(|p| vault.note(p)).map(|n| n.text.as_str())
                    };
                    let want = heading.trim().to_lowercase();
                    if let (Some(want), Some(text), Some(path)) =
                        (want.strip_prefix('^'), text, target)
                    {
                        // `[[ノート#^` → ブロック。いま書いている行は出さない
                        let here = same.then(|| tab.text[..cursor].matches('\n').count());
                        block_items(text, path, note, want, here)
                    } else {
                        text.map(|t| parse::parse(t).headings)
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|h| h.text.to_lowercase().contains(&want))
                            .take(20)
                            .map(|h| {
                                let shown =
                                    format!("{}{}", "  ".repeat(usize::from(h.level) - 1), h.text);
                                let insert = format!("{note}#{}", h.text);
                                CompletionItem {
                                    label: insert.clone(),
                                    insert,
                                    detail: shown,
                                    mark: None,
                                }
                            })
                            .collect()
                    }
                }
                None => search::fuzzy(vault, query, 8)
                    .into_iter()
                    .filter(|p| *p != tab.path)
                    .map(|path| {
                        let full = path.strip_suffix(".md").unwrap_or(&path);
                        let name = file_name(full);
                        // 同名ノートがあって名前だけでは別のノートに解決される場合はパスで書く
                        let unique = vault.resolve(name, &tab.path) == Some(path.as_str());
                        let insert = if unique { name } else { full }.to_string();
                        CompletionItem {
                            label: insert.clone(),
                            insert,
                            detail: path.clone(),
                            mark: None,
                        }
                    })
                    .collect(),
            };
            *completion = Some(Completion {
                start,
                query: query.to_string(),
                items,
                selected: 0,
                plugin: None,
            });
        }
        let Some(c) = completion.as_mut().filter(|c| !c.items.is_empty()) else {
            return;
        };
        let cursor_rect = output
            .galley
            .pos_from_cursor(CCursor::new(cursor_char.unwrap_or(0)))
            .translate(output.galley_pos.to_vec2());
        let mut clicked = None;
        egui::Area::new(id.with("completion"))
            .order(egui::Order::Foreground)
            .fixed_pos(cursor_rect.left_bottom() + egui::vec2(0.0, 4.0))
            .show(&ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(260.0);
                    for (i, item) in c.items.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let mut row = ui.selectable_label(i == c.selected, &item.label);
                            if c.plugin.is_some() {
                                // プラグインの候補は説明を横に出す
                                if !item.detail.is_empty() {
                                    ui.weak(&item.detail);
                                }
                            } else if !item.detail.is_empty() {
                                row = row.on_hover_text(&item.detail);
                            }
                            if row.clicked() {
                                clicked = Some(i);
                            }
                        });
                    }
                    ui.weak(RichText::new("↑↓ 選択  Enter 決定  Esc 閉じる").small());
                });
            });
        if let Some(i) = clicked {
            // クリックで選んだ場合は、次フレームでEnterと同じ経路を通す
            c.selected = i;
            ctx.memory_mut(|m| m.request_focus(id));
            ctx.input_mut(|input| {
                input.events.push(egui::Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            });
            ctx.request_repaint();
        }
    }
}

/// プレビューの ```mermaid ブロックを、画像ができていれば画像に置き換える。
/// 作成中・失敗のときは、コードのまま見せて一言添える。
pub(super) fn mermaid_images(
    src: &str,
    root: &std::path::Path,
    mermaid: &mut crate::mermaid::Mermaid,
    cfg: &Config,
    ctx: &egui::Context,
) -> String {
    use crate::mermaid::State;
    let blocks = crate::mermaid::blocks(src);
    if blocks.is_empty() {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len());
    let mut at = 0;
    for (range, body) in blocks {
        out.push_str(&src[at..range.start]);
        let block = &src[range.clone()];
        match mermaid.image(root, &body, cfg.dark, &cfg.mermaid_command, ctx) {
            Some(State::Ready(png)) => {
                let uri = png.display().to_string().replace('\\', "/");
                let uri = if uri.starts_with('/') {
                    format!("file://{uri}")
                } else {
                    format!("file:///{uri}")
                };
                // 空白を含むパスでも切れないよう <…> で囲む（エンコードはしない。読み込み側が解かないため）
                out.push_str(&format!("![Mermaid](<{uri}>)\n"));
            }
            Some(State::Pending) => {
                out.push_str("*Mermaid図を作成中…*\n\n");
                out.push_str(block);
            }
            Some(State::Failed(e)) => {
                out.push_str(&format!(
                    "*Mermaid図を作れませんでした: {e}（コマンドは設定で変えられます）*\n\n"
                ));
                out.push_str(block);
            }
            None => out.push_str(block),
        }
        at = range.end;
    }
    out.push_str(&src[at..]);
    out
}

/// 数式の文字の大きさ（表示数式は少し大きくする）
pub(super) fn math_font(size: f32, display: bool) -> f32 {
    if display {
        size * 1.1
    } else {
        size
    }
}

/// ノーマルモードで、Vimのキーとして扱う入力。
pub(super) fn vim_keys(event: &egui::Event) -> Option<Vec<vim::Key>> {
    use egui::Event;
    match event {
        Event::Text(t) => Some(
            t.chars()
                .map(|c| vim::Key::Char(vim::normalize_key(c)))
                .collect(),
        ),
        Event::Ime(egui::ImeEvent::Commit(t)) => Some(
            t.chars()
                .map(|c| vim::Key::Char(vim::normalize_key(c)))
                .collect(),
        ),
        Event::Ime(_) => Some(Vec::new()),
        // Ctrl+V は貼り付けとして届く（クリップボードが空なら届かないので、Ctrl+Q も使える）
        Event::Paste(_) | Event::PasteImage(_) => Some(vec![vim::Key::CtrlV]),
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => match (key, *modifiers) {
            (Key::Escape, _) => Some(vec![vim::Key::Esc]),
            (Key::Enter, m) if m.is_none() => Some(vec![vim::Key::Enter]),
            (Key::Backspace, m) if m.is_none() => Some(vec![vim::Key::Backspace]),
            (Key::Delete, m) if m.is_none() => Some(vec![vim::Key::Char('x')]),
            (Key::R, m) if m.command_only() => Some(vec![vim::Key::CtrlR]),
            (Key::D, m) if m.command_only() => Some(vec![vim::Key::CtrlD]),
            (Key::U, m) if m.command_only() => Some(vec![vim::Key::CtrlU]),
            (Key::OpenBracket, m) if m.command_only() => Some(vec![vim::Key::Esc]),
            (Key::O, m) if m.command_only() => Some(vec![vim::Key::CtrlO]),
            (Key::I, m) if m.command_only() => Some(vec![vim::Key::CtrlI]),
            (Key::Tab, m) if m.is_none() => Some(vec![vim::Key::CtrlI]),
            (Key::Q, m) if m.command_only() => Some(vec![vim::Key::CtrlV]),
            _ => None,
        },
        _ => None,
    }
}

/// カーソルの移動だけで本文を変えない入力（ノーマルモードでもエディタに渡す）。
pub(super) fn is_navigation(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Key {
            key: Key::ArrowLeft
                | Key::ArrowRight
                | Key::ArrowUp
                | Key::ArrowDown
                | Key::Home
                | Key::End
                | Key::PageUp
                | Key::PageDown,
            ..
        }
    ) || matches!(event, egui::Event::Key { modifiers, .. } if modifiers.command && !matches!(event, egui::Event::Key { key: Key::V | Key::X, .. }))
}

/// 編集補助が受け取る入力。
pub(super) enum EditKey {
    Enter,
    /// trueならShift+Tab
    Tab(bool),
    Checkbox,
    Wrap(&'static str),
    Type(char),
    Paste(String),
    PasteImage(std::sync::Arc<egui::ColorImage>),
}

pub(super) fn classify(event: &egui::Event) -> Option<EditKey> {
    use egui::Event;
    match event {
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => match (key, *modifiers) {
            (Key::Enter, m) if m.is_none() => Some(EditKey::Enter),
            (Key::Tab, m) if m.is_none() => Some(EditKey::Tab(false)),
            (Key::Tab, m) if m == Modifiers::SHIFT => Some(EditKey::Tab(true)),
            (Key::L, m) if m.command_only() => Some(EditKey::Checkbox),
            (Key::B, m) if m.command_only() => Some(EditKey::Wrap("**")),
            (Key::I, m) if m.command_only() => Some(EditKey::Wrap("*")),
            _ => None,
        },
        Event::Text(t) => {
            let mut chars = t.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if "([{\"`*_=~)]".contains(c) => Some(EditKey::Type(c)),
                _ => None,
            }
        }
        Event::Paste(t) => Some(EditKey::Paste(t.clone())),
        Event::PasteImage(img) => Some(EditKey::PasteImage(img.clone())),
        _ => None,
    }
}

/// TextEditが本文を変える入力か（編集補助の入力より前にあると、順序が崩れる）。
pub(super) fn changes_text(event: &egui::Event) -> bool {
    use egui::Event;
    match event {
        Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Ime(_) => true,
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => {
            modifiers.command
                || matches!(
                    key,
                    Key::Enter
                        | Key::Tab
                        | Key::Backspace
                        | Key::Delete
                        | Key::ArrowLeft
                        | Key::ArrowRight
                        | Key::ArrowUp
                        | Key::ArrowDown
                        | Key::Home
                        | Key::End
                        | Key::PageUp
                        | Key::PageDown
                )
        }
        _ => false,
    }
}

/// 入力の中から、編集補助で扱える最初のものを取り出す。`try_edit` が Some を返したものだけを取る
/// （Noneなら通常の入力としてTextEditに任せる）。それより前に本文を変える入力があれば、
/// 順序を保つためにその入力以降を次のフレームへ回す。
pub(super) fn take_edit_event<T>(
    events: &mut Vec<egui::Event>,
    deferred: &mut Vec<egui::Event>,
    mut try_edit: impl FnMut(&EditKey) -> Option<T>,
) -> Option<(EditKey, T)> {
    let mut blocked = false;
    for i in 0..events.len() {
        if let Some(key) = classify(&events[i]) {
            if let Some(result) = try_edit(&key) {
                if blocked {
                    deferred.extend(events.drain(i..));
                    return None;
                }
                events.remove(i);
                return Some((key, result));
            }
        }
        blocked |= changes_text(&events[i]);
    }
    None
}

/// 折りたたみの三角。押されたら true
pub(super) fn fold_arrow(
    ui: &egui::Ui,
    painter: &egui::Painter,
    id: egui::Id,
    c: egui::Pos2,
    size: f32,
    open: bool,
    color: egui::Color32,
) -> bool {
    let r = size * 0.32;
    let v = |x: f32, y: f32| c + egui::vec2(x * r, y * r);
    let points = if open {
        vec![v(-1.0, -0.5), v(1.0, -0.5), v(0.0, 0.6)]
    } else {
        vec![v(-0.5, -1.0), v(-0.5, 1.0), v(0.6, 0.0)]
    };
    painter.add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
    let rect = egui::Rect::from_center_size(c, egui::Vec2::splat(size * 1.4));
    if !painter.clip_rect().contains_rect(rect) {
        return false;
    }
    let hit = ui.interact(rect, id, egui::Sense::click());
    if hit.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let tip = if open { "折りたたむ" } else { "開く" };
    hit.button_named(tip).on_hover_text(tip).clicked()
}

/// 本文の右クリックのメニュー。何か選んだら Some（アプリの動作が要らないものは中身が None）
pub(super) fn editor_menu(
    ui: &mut egui::Ui,
    text: &str,
    at: usize,
    selected: bool,
    read_only: bool,
) -> Option<Option<Action>> {
    let mut picked = None;
    if editor::follow_at(text, at).is_some() {
        if ui.button("リンクを開く").clicked() {
            picked = Some(Some(Action::Run(Command::FollowLink)));
        }
        ui.separator();
    }
    for (name, command, enabled) in [
        (
            "切り取り",
            egui::ViewportCommand::RequestCut,
            selected && !read_only,
        ),
        ("コピー", egui::ViewportCommand::RequestCopy, selected),
        ("貼り付け", egui::ViewportCommand::RequestPaste, !read_only),
    ] {
        if ui.add_enabled(enabled, egui::Button::new(name)).clicked() {
            ui.ctx().send_viewport_cmd(command);
            picked = Some(None);
        }
    }
    if read_only {
        return picked;
    }
    ui.separator();
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
    // 全体を読むのは、見出しらしい行のときだけ
    let heading = text[line..]
        .trim_start_matches([' ', '\t'])
        .starts_with('#')
        && {
            let n = text[..line].matches('\n').count();
            parse::parse(text).headings.iter().any(|h| h.line == n)
        };
    if heading && ui.button("見出しを改名…").clicked() {
        picked = Some(Some(Action::Run(Command::RenameHeading)));
    }
    if !table::contains(text, at) {
        if ui.button("表を挿入…").clicked() {
            picked = Some(Some(Action::Run(Command::InsertTable)));
        }
        return picked;
    }
    let groups: [(&str, &[(&str, Op)]); 3] = [
        (
            "行",
            &[
                ("上に追加", Op::RowAbove),
                ("下に追加", Op::RowBelow),
                ("上へ移動", Op::RowUp),
                ("下へ移動", Op::RowDown),
                ("削除", Op::RowDelete),
            ],
        ),
        (
            "列",
            &[
                ("左に追加", Op::ColumnBefore),
                ("右に追加", Op::ColumnAfter),
                ("左へ移動", Op::ColumnLeft),
                ("右へ移動", Op::ColumnRight),
                ("削除", Op::ColumnDelete),
            ],
        ),
        (
            "列の寄せ",
            &[
                ("左", Op::AlignLeft),
                ("中央", Op::AlignCenter),
                ("右", Op::AlignRight),
            ],
        ),
    ];
    for (title, ops) in groups {
        ui.menu_button(title, |ui| {
            for &(name, op) in ops {
                if ui.button(name).clicked() {
                    picked = Some(Some(Action::Run(Command::Table(op))));
                }
            }
        });
    }
    if ui.button("桁をそろえる").clicked() {
        picked = Some(Some(Action::Run(Command::Table(Op::Format))));
    }
    picked
}

pub(super) fn response_focus(output: &egui::text_edit::TextEditOutput) -> bool {
    output.response.response.has_focus()
}
