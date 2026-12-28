//! ノートと添付ファイルの作成・改名・移動・削除・切り出し。

use super::*;

impl App {
    pub(super) fn toggle_bookmark(&mut self, path: &str) {
        let added = self.workspace.toggle_bookmark(path);
        self.save_workspace();
        let name = file_name(path).trim_end_matches(".md");
        self.toast(if added {
            format!("ブックマークに追加しました: {name}")
        } else {
            format!("ブックマークから外しました: {name}")
        });
    }

    pub(super) fn create_and_open(&mut self, name: &str) {
        self.create_from(name, None);
    }

    /// ノートを作って開く。`template` があれば、ノート名を `{{title}}` として展開した本文で作る。
    pub(super) fn create_from(&mut self, name: &str, template: Option<&str>) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let title = file_name(name.trim().trim_end_matches('/')).trim_end_matches(".md");
        let body = template
            .and_then(|t| vault.render_template(t, title))
            .unwrap_or_default();
        match vault.create_note(name, &body) {
            Ok(path) => {
                self.generation += 1;
                self.open_note(&path, None);
            }
            Err(e) => self.toast(format!("作成できません: {e:#}")),
        }
    }

    /// 新しいファイル（キャンバス・ベース）を、開いているノートと同じフォルダに作って開く。
    /// 同じ名前があれば「名前 1」「名前 2」…にする
    pub(super) fn create_file(&mut self, stem: &str, ext: &str, body: &str, ctx: &egui::Context) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let dir = self
            .tabs
            .get(self.active)
            .map(|t| robsidian_core::vault::parent_dir(&t.path).to_string())
            .unwrap_or_default();
        let join = |name: &str| {
            if dir.is_empty() {
                name.to_string()
            } else {
                format!("{dir}/{name}")
            }
        };
        let mut path = join(&format!("{stem}.{ext}"));
        let mut n = 1;
        while vault.abs(&path).exists() {
            path = join(&format!("{stem} {n}.{ext}"));
            n += 1;
        }
        if let Err(e) = vault.write_file(&path, body.as_bytes()) {
            self.toast(format!("作れませんでした: {e:#}"));
            return;
        }
        self.generation += 1;
        self.apply(Action::OpenExternal(path), ctx);
    }

    /// ノートのブロックの終わりに `^id` を書き足す（リンクの補完で選んだとき）。
    /// タブで開いていれば編集中の本文に、そうでなければファイルに書く
    pub(super) fn mark_block(&mut self, path: &str, line: usize, label: &str, id: &str) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let tab = self.tabs.iter_mut().find(|t| t.path == path);
        let source = match &tab {
            Some(t) => Some(t.text.clone()),
            None => vault.disk_text(path),
        };
        let Some(mut text) = source else {
            self.toast(format!("ノートが見つかりません: {path}"));
            return;
        };
        let Some((at, insert)) = find_block(&text, line, label).map(|b| b.add_id(&text, id)) else {
            self.toast("リンク先のブロックが見つからないので、目印（^id）を付けられませんでした");
            return;
        };
        text.insert_str(at, &insert);
        match tab {
            Some(tab) => {
                tab.set_text(text);
                tab.dirty = true;
                tab.edited_at = Some(Instant::now());
            }
            None => {
                let done = vault.write_note(path, &text);
                self.generation += 1;
                if let Err(e) = done {
                    self.toast(format!("目印（^id）を付けられませんでした: {e:#}"));
                }
            }
        }
    }

    pub(super) fn rename(&mut self, old: &str, new: &str) {
        self.rename_all(&[(old.to_string(), new.to_string())]);
    }

    pub(super) fn rename_heading(&mut self, path: &str, line: usize, old: &str, new: &str) {
        self.save_all();
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        // 確認の窓を開いている間に、外部で変わっていたらやめる
        vault.reload(path);
        let same = vault.note(path).is_some_and(|n| {
            let mut headings = n.parsed.headings.iter();
            headings.any(|h| h.line == line && h.text == old)
        });
        if !same {
            self.toast("ノートが変わったため、見出しを改名しませんでした");
            return;
        }
        match vault.rename_heading(path, line, new) {
            Ok(done) => {
                self.generation += 1;
                self.sync_tabs();
                let others = done.updated.iter().filter(|p| *p != path).count();
                let mut msg = vec!["見出しを改名しました".to_string()];
                if others > 0 {
                    msg.push(format!("ほかの{others}件のノートのリンクを更新しました"));
                }
                msg.extend(skipped_message(&done.skipped));
                self.toast(msg.join("\n"));
            }
            Err(e) => self.toast(format!("改名できません: {e:#}")),
        }
    }

    /// 選んだファイルとフォルダを、フォルダ `dir` へ移す（リンクは追従する）
    pub(super) fn move_files(&mut self, paths: &[String], dir: &str) {
        let dir = dir.trim().replace('\\', "/");
        let dir = dir.trim_matches('/');
        let moves: Vec<(String, String)> = tree::outermost(paths)
            .into_iter()
            .filter(|p| parent_dir(p) != dir)
            .map(|p| {
                let name = file_name(&p).to_string();
                let new = if dir.is_empty() {
                    name
                } else {
                    format!("{dir}/{name}")
                };
                (p, new)
            })
            .collect();
        if moves
            .iter()
            .any(|(old, new)| new.starts_with(&format!("{old}/")))
        {
            self.toast("フォルダを、それ自身の中には移せません");
            return;
        }
        if let Some(vault) = &self.vault {
            if let Some((_, taken)) = moves.iter().find(|(_, new)| vault.abs(new).exists()) {
                self.toast(format!("移せません。同じ名前のものがあります: {taken}"));
                return;
            }
        }
        if !moves.is_empty() && self.rename_all(&moves) {
            self.files.selected.clear();
        }
    }

    /// ファイルとフォルダを移し、開いているタブや履歴を合わせる。移せたら true
    pub(super) fn rename_all(&mut self, moves: &[(String, String)]) -> bool {
        self.save_all();
        let Some(vault) = self.vault.as_mut() else {
            return false;
        };
        let done = match vault.rename_all(moves) {
            Ok(done) => done,
            Err(e) => {
                self.toast(format!("改名できません: {e:#}"));
                return false;
            }
        };
        self.generation += 1;
        for (old, new) in moves {
            let old = old.trim_matches('/');
            let new = new.trim().replace('\\', "/");
            let new = new.trim_matches('/');
            // `.md` を省いて改名したら、補われている
            let new = [new.to_string(), format!("{new}.md")]
                .into_iter()
                .find(|p| vault.note(p).is_some() || vault.abs(p).exists())
                .unwrap_or_else(|| new.to_string());
            for tab in &mut self.tabs {
                if let Some(moved) = workspace::moved_path(&tab.path, old, &new) {
                    tab.path = moved;
                }
            }
            self.workspace.renamed(old, &new);
            self.panes.rename(|p| workspace::moved_path(p, old, &new));
            let visited = self.nav_back.iter_mut().chain(self.nav_forward.iter_mut());
            let closed = self.closed.iter_mut().map(|c| &mut c.path);
            for path in visited.map(|(path, _)| path).chain(closed) {
                if let Some(moved) = workspace::moved_path(path, old, &new) {
                    *path = moved;
                }
            }
        }
        self.save_workspace();
        self.sync_tabs();
        let mut msg = Vec::new();
        if let [(_, new)] = moves {
            if parent_dir(&moves[0].0) != parent_dir(new) {
                msg.push(format!("移しました: {new}"));
            }
        } else {
            msg.push(format!("{}件を移しました", moves.len()));
        }
        if !done.updated.is_empty() {
            msg.push(format!(
                "{}件のノートのリンクを更新しました",
                done.updated.len()
            ));
        }
        msg.extend(skipped_message(&done.skipped));
        if !msg.is_empty() {
            self.toast(msg.join("\n"));
        }
        true
    }

    pub(super) fn delete(&mut self, paths: &[String]) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let mut gone = Vec::new();
        let mut failed = None;
        for path in tree::outermost(paths) {
            match trash::delete(vault.abs(&path)) {
                Ok(()) => gone.push(path),
                Err(e) => failed = failed.or(Some(format!("{path}: {e}"))),
            }
        }
        if !gone.is_empty() {
            vault.rescan();
            self.generation += 1;
            for path in &gone {
                let prefix = format!("{path}/");
                self.tabs
                    .retain(|t| t.path != *path && !t.path.starts_with(&prefix));
                self.workspace.removed(path);
            }
            self.active = self.active.min(self.tabs.len().saturating_sub(1));
            self.save_workspace();
        }
        self.toast(match (failed, gone.as_slice()) {
            (Some(e), _) => format!("ゴミ箱へ移動できません: {e}"),
            (None, [one]) => format!("ゴミ箱へ移動しました: {one}"),
            (None, many) => format!("{}件をゴミ箱へ移動しました", many.len()),
        });
    }

    /// OS から落とされたファイルを、フォルダ `dir` へ写す
    pub(super) fn import_files(&mut self, paths: &[PathBuf], dir: &str) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let mut added = 0;
        let mut failed = None;
        for path in paths {
            if vault.rel(path).is_some() {
                failed = Some("すでに vault の中にあります".to_string());
                continue;
            }
            match vault.import(path, dir) {
                Ok(_) => added += 1,
                Err(e) => failed = Some(format!("{e:#}")),
            }
        }
        if added > 0 {
            self.generation += 1;
        }
        self.toast(match failed {
            Some(e) => format!("{added}件を取り込みました。取り込めないものがあります: {e}"),
            None => format!("{added}件を取り込みました"),
        });
    }

    /// OS から落とされたファイルを添付フォルダに写し、開いているノートのカーソルの位置に埋め込む
    pub(super) fn attach_files(&mut self, paths: &[PathBuf], ctx: &egui::Context) {
        let Some(note) = self.current().map(|t| t.path.clone()) else {
            return self.import_files(paths, "");
        };
        if self.refuse_read_only(&note) {
            return;
        }
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let mut links = Vec::new();
        let mut failed = None;
        for path in paths {
            let name = path
                .file_name()
                .map_or(String::new(), |n| n.to_string_lossy().into());
            // vault の中のファイルなら、写さずにそれを指す
            let rel = match vault.rel(path).filter(|_| path.is_file()) {
                Some(rel) => Ok(rel),
                None => {
                    let to = vault.attachment_path(&note, &name);
                    vault.import(path, parent_dir(&to))
                }
            };
            match rel {
                Ok(rel) => links.push(embed_link(vault, &rel, &note)),
                Err(e) => failed = Some(format!("{e:#}")),
            }
        }
        if !links.is_empty() {
            self.generation += 1;
            let tab = &self.tabs[self.active];
            let at = tab.cursor.min(tab.text.len());
            let insert = links.join("\n");
            let end = at + insert.len();
            self.apply_edit(
                ctx,
                &edit::Edit {
                    range: at..at,
                    insert,
                    select: end..end,
                },
            );
        }
        if let Some(e) = failed {
            self.toast(format!("添付できないものがあります: {e}"));
        }
    }

    /// クリップボードの画像を添付フォルダにPNGで保存し、カーソル位置に埋め込む。
    pub(super) fn paste_image(&mut self, image: &egui::ColorImage) {
        let Some(path) = self.current().map(|t| t.path.clone()) else {
            return;
        };
        if self.refuse_read_only(&path) {
            return;
        }
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let [w, h] = image.size;
        let rgba: Vec<u8> = image
            .pixels
            .iter()
            .flat_map(|c| c.to_srgba_unmultiplied())
            .collect();
        let mut png = Vec::new();
        let encoded = image::RgbaImage::from_raw(w as u32, h as u32, rgba)
            .map(|img| img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png));
        if !matches!(encoded, Some(Ok(()))) {
            self.toast("画像を変換できませんでした");
            return;
        }
        let name = format!(
            "Pasted image {}.png",
            chrono::Local::now().format("%Y%m%d%H%M%S")
        );
        let rel = vault.attachment_path(&path, &name);
        if let Err(e) = vault.write_file(&rel, &png) {
            self.toast(format!("画像を保存できません: {e:#}"));
            return;
        }
        self.generation += 1;
        let link = embed_link(vault, &rel, &path);
        self.insert_at_cursor(&link);
    }

    /// 録音を止めて添付フォルダに WAV で保存し、録音を始めたノートに埋め込む。
    pub(super) fn finish_recording(&mut self, rec: crate::recorder::Recorder) {
        let note = rec.note.clone();
        let bytes = match rec.finish() {
            Ok(b) => b,
            Err(e) => {
                self.toast(format!("録音を保存できません: {e:#}"));
                return;
            }
        };
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let name = format!(
            "Recording {}.wav",
            chrono::Local::now().format("%Y%m%d%H%M%S")
        );
        let rel = vault.attachment_path(&note, &name);
        if let Err(e) = vault.write_file(&rel, &bytes) {
            self.toast(format!("録音を保存できません: {e:#}"));
            return;
        }
        self.generation += 1;
        let shown = if vault.resolve_file(file_name(&rel), &note) == Some(rel.as_str()) {
            file_name(&rel).to_string()
        } else {
            rel.clone()
        };
        // 別のノートに移っていたら、録音を始めたノートに戻ってから埋め込む
        if self.current().map(|t| t.path.as_str()) != Some(note.as_str()) {
            self.open_note(&note, None);
        }
        if self
            .current()
            .is_some_and(|t| t.path == note && t.encoding.is_none())
        {
            self.insert_at_cursor(&format!("![[{shown}]]"));
        } else {
            self.toast(format!("録音を保存しました: {rel}"));
        }
    }

    /// 未リンクの言及を `[[リンク]]` に書き換える。開いているタブはタブの本文を、
    /// そうでなければファイルを書き換える。後ろの言及から順に処理するので範囲はずれない。
    pub(super) fn link_mentions(&mut self, mentions: &[Mention], target: &str) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let mut sorted: Vec<&Mention> = mentions.iter().collect();
        sorted.sort_by(|a, b| {
            a.source
                .cmp(&b.source)
                .then(b.range.start.cmp(&a.range.start))
        });
        let (mut done, mut skipped) = (0, 0);
        for m in sorted {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == m.source) {
                if tab.encoding.is_some() {
                    skipped += 1;
                    continue;
                }
                match vault.link_mention_text(&tab.text, m, target) {
                    Some(new) => {
                        tab.set_text(new);
                        tab.dirty = true;
                        tab.edited_at = Some(Instant::now());
                        done += 1;
                    }
                    None => skipped += 1,
                }
                continue;
            }
            let Some(text) = vault.note(&m.source).map(|n| n.text.clone()) else {
                skipped += 1;
                continue;
            };
            match vault.link_mention_text(&text, m, target) {
                Some(new) => match vault.write_note(&m.source, &new) {
                    Ok(()) => done += 1,
                    Err(_) => skipped += 1,
                },
                None => skipped += 1,
            }
        }
        // 開いているタブの変更もすぐ保存して、索引（バックリンク）に反映する
        self.save_all();
        self.generation += 1;
        self.toast(if skipped == 0 {
            format!("{done}件をリンクにしました")
        } else {
            format!("{done}件をリンクにしました（本文が変わっていた・書き込めない{skipped}件は飛ばしました）")
        });
    }

    /// タスクの完了状態を切り替える。開いているタブは未保存の編集ごと書き換え、
    /// そうでなければファイルを書き換える。行がずれていたら、同じ本文のタスクを探す。
    pub(super) fn toggle_task(&mut self, path: &str, line: usize, text: &str, ctx: &egui::Context) {
        use robsidian_core::task;
        let find_line = |body: &str| -> Option<usize> {
            let same = |n: usize| {
                body.lines()
                    .nth(n)
                    .and_then(task::task_in_line)
                    .is_some_and(|(_, _, b)| task::meta(b).text == text)
            };
            if same(line) {
                return Some(line);
            }
            (0..body.lines().count()).find(|&n| same(n))
        };
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == path) {
            let toggled = find_line(&tab.text).and_then(|n| task::toggle(&tab.text, n));
            match toggled {
                Some(new) => {
                    let cursor = tab.cursor.min(new.len());
                    let cursor = (0..=cursor)
                        .rev()
                        .find(|&c| new.is_char_boundary(c))
                        .unwrap_or(0);
                    replace_text_undoable(ctx, tab, new, cursor..cursor);
                    self.save_all();
                }
                None => {
                    self.toast("タスクが見つかりませんでした（内容が変わった可能性があります）")
                }
            }
            return;
        }
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let Some(body) = vault.note(path).map(|n| n.text.clone()) else {
            return;
        };
        match find_line(&body).and_then(|n| task::toggle(&body, n)) {
            Some(new) => match vault.write_note(path, &new) {
                Ok(()) => self.generation += 1,
                Err(e) => self.toast(format!("保存できません: {e:#}")),
            },
            None => self.toast("タスクが見つかりませんでした（内容が変わった可能性があります）"),
        }
    }

    /// すべてのノートでプロパティの名前を変える。開いているノートはタブを書き換え（Ctrl+Z で戻せる）、
    /// ほかのノートは Vault を通して書く
    pub(super) fn rename_property(&mut self, old: &str, new: &str, ctx: &egui::Context) {
        let mut done = 0;
        let mut failed: Vec<(String, String)> = Vec::new();
        for tab in &mut self.tabs {
            let has = robsidian_core::props::read(&tab.text)
                .is_some_and(|ps| ps.iter().any(|p| p.key == old));
            if !has {
                continue;
            }
            if tab.encoding.is_some() {
                failed.push((tab.path.clone(), READ_ONLY.to_string()));
                continue;
            }
            match robsidian_core::props::rename(&tab.text, old, new) {
                Ok(text) => {
                    let cursor = tab.cursor.min(text.len());
                    let cursor = (0..=cursor)
                        .rev()
                        .find(|&c| text.is_char_boundary(c))
                        .unwrap_or(0);
                    replace_text_undoable(ctx, tab, text, cursor..cursor);
                    done += 1;
                }
                Err(why) => failed.push((tab.path.clone(), why)),
            }
        }
        let open: Vec<String> = self.tabs.iter().map(|t| t.path.clone()).collect();
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        match vault.rename_property(old, new, &|p: &str| open.iter().any(|o| o == p)) {
            Ok(r) => {
                done += r.updated.len();
                failed.extend(r.skipped);
            }
            Err(e) => return self.toast(format!("名前を変えられません: {e:#}")),
        }
        self.generation += 1;
        self.props_panel.forget_types();
        let mut msg = format!("プロパティ「{old}」を「{new}」に変えました（{done}ノート）");
        if !failed.is_empty() {
            let names: Vec<String> = failed
                .iter()
                .take(3)
                .map(|(p, why)| format!("{p}: {why}"))
                .collect();
            msg.push_str(&format!(
                "。{}ノートは変えられませんでした（{}{}）",
                failed.len(),
                names.join("、"),
                if failed.len() > 3 { "…" } else { "" }
            ));
        }
        self.toast(msg);
    }

    /// そのペインのタブを閉じる。同じノートをほかのペインにも出していれば、このペインから除くだけ
    /// その日のデイリーノートを（無ければ作って）開く
    pub(super) fn open_daily(&mut self, date: chrono::NaiveDate) {
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        match vault.daily_on(date) {
            Ok(path) => {
                self.generation += 1;
                self.open_note(&path, None);
            }
            Err(e) => self.toast(format!("デイリーノートを作成できません: {e:#}")),
        }
    }

    /// vault 全体でタグを改名する（子タグも）
    pub(super) fn rename_tag(&mut self, old: &str, new: &str) {
        self.save_all();
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        match vault.rename_tag(old, new) {
            Ok(done) => {
                self.generation += 1;
                self.sync_tabs();
                let mut msg = vec![format!(
                    "{}件のノートのタグを変えました",
                    done.updated.len()
                )];
                msg.extend(skipped_message(&done.skipped));
                self.toast(msg.join("\n"));
            }
            Err(e) => self.toast(format!("タグを改名できません: {e:#}")),
        }
    }

    /// 切り出しの準備: 選択範囲か、カーソルのある見出しの節を決めて、名前を聞くダイアログを出す。
    pub(super) fn start_extract(&mut self, ctx: &egui::Context) {
        let Some(tab) = self.tabs.get(self.active) else {
            self.toast("切り出すノートを開いてください");
            return;
        };
        let sel = selection_bytes(ctx, tab);
        let (range, heading, name) = if !sel.is_empty() {
            let text = &tab.text[sel.clone()];
            (sel, false, suggested_name(text))
        } else {
            // カーソルのある見出しの節（見出しの次の行から、同じかより上の見出しの手前まで）
            let headings = parse::parse(&tab.text).headings;
            let line = tab.text[..tab.cursor.min(tab.text.len())]
                .matches('\n')
                .count();
            let Some(i) = headings.iter().rposition(|h| h.line <= line) else {
                self.toast("切り出す範囲を選ぶか、見出しの中で実行してください");
                return;
            };
            let h = &headings[i];
            let end_line = headings[i + 1..]
                .iter()
                .find(|n| n.level <= h.level)
                .map(|n| n.line);
            let start = editor::line_start(&tab.text, h.line + 1).min(tab.text.len());
            let end = end_line.map_or(tab.text.len(), |l| editor::line_start(&tab.text, l));
            if start >= end || tab.text[start..end].trim().is_empty() {
                self.toast("この見出しの下には切り出す本文がありません");
                return;
            }
            (start..end, true, sanitize_name(&h.text))
        };
        self.dialog = Some(Dialog::Extract {
            path: tab.path.clone(),
            range,
            version: tab.version,
            heading,
            name,
        });
    }

    /// 切り出しを行う: 新しいノートを作り、元の範囲をそのノートへのリンクに置き換える（Ctrl+Zで戻せる）。
    pub(super) fn extract(
        &mut self,
        path: &str,
        range: std::ops::Range<usize>,
        version: u64,
        heading: bool,
        name: &str,
        ctx: &egui::Context,
    ) {
        if self.refuse_read_only(path) {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|t| t.path == path) else {
            return;
        };
        if tab.version != version || range.end > tab.text.len() {
            self.toast("ノートが変わったので切り出しを取りやめました。もう一度選んでください");
            return;
        }
        let body = tab.text[range.clone()].trim_matches('\n').to_string() + "\n";
        let body_starts_blank = tab.text[range.clone()].starts_with('\n');
        let dir = parent_dir(path);
        let full = if dir.is_empty() {
            name.to_string()
        } else {
            format!("{dir}/{name}")
        };
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let created = match vault.create_note(&full, &body) {
            Ok(p) => p,
            Err(e) => return self.toast(format!("作れません: {e:#}")),
        };
        self.generation += 1;
        let title = file_name(&created).trim_end_matches(".md").to_string();
        let link = if heading {
            // 見出しの直後の空行は残す
            let blank = if body_starts_blank { "\n" } else { "" };
            format!("{blank}[[{title}]]\n\n")
        } else {
            format!("[[{title}]]")
        };
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == path) {
            let mut text = tab.text.clone();
            text.replace_range(range.clone(), &link);
            let end = range.start + link.trim_end().len();
            replace_text_undoable(ctx, tab, text, range.start..end);
            tab.focus = true;
        }
        self.toast(format!(
            "「{title}」に切り出しました（Ctrl+Zで元の本文に戻せます）"
        ));
    }

    /// 結合を行う: 結合先の末尾に本文を足し、リンクを付け替え、結合元をゴミ箱へ移す。
    pub(super) fn merge(&mut self, source: &str, target: &str) {
        self.save_all();
        let Some(vault) = self.vault.as_mut() else {
            return;
        };
        let done = match vault.merge(source, target) {
            Ok(u) => u,
            Err(e) => return self.toast(format!("結合できません: {e:#}")),
        };
        let trashed = trash::delete(vault.abs(source));
        vault.rescan();
        self.generation += 1;
        self.tabs.retain(|t| t.path != source);
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        self.workspace.renamed(source, target);
        self.save_workspace();
        self.sync_tabs();
        self.open_note(target, None);
        let links = done.updated.len().saturating_sub(1);
        if let Err(e) = trashed {
            return self.toast(format!("結合しましたが、結合元をゴミ箱へ移せません: {e}"));
        }
        let mut msg = format!(
            "「{}」を「{}」に結合しました（リンクを{links}件のノートで付け替え、結合元はゴミ箱へ）",
            file_name(source).trim_end_matches(".md"),
            file_name(target).trim_end_matches(".md"),
        );
        if let Some(skipped) = skipped_message(&done.skipped) {
            msg.push('\n');
            msg.push_str(&skipped);
        }
        self.toast(msg);
    }
}

/// ファイル名に使えない文字を除く
pub(super) fn sanitize_name(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| {
            !matches!(
                c,
                '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#' | '^' | '[' | ']'
            )
        })
        .collect();
    cleaned
        .trim()
        .chars()
        .take(50)
        .collect::<String>()
        .trim()
        .to_string()
}

/// 切り出す文字列から、新しいノートの名前の候補を作る（最初の空でない行。見出しや箇条書きの記号は除く）
pub(super) fn suggested_name(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let line = line.trim_start_matches(['#', '-', '*', '+', '>', ' ']);
    sanitize_name(line)
}

/// まとめての書き換えで飛ばしたノートの知らせ
/// ファイルを埋め込む書き方（ノートは埋め込まず、リンクにする）。
/// ファイル名だけで一意に辿れるなら、Obsidianと同じく名前だけで書く
pub(super) fn embed_link(vault: &Vault, rel: &str, note: &str) -> String {
    if is_note_path(rel) {
        let shown = rel.trim_end_matches(".md");
        let name = file_name(shown);
        let short = vault.resolve(name, note) == Some(rel);
        return format!("[[{}]]", if short { name } else { shown });
    }
    let short = vault.resolve_file(file_name(rel), note) == Some(rel);
    format!("![[{}]]", if short { file_name(rel) } else { rel })
}

pub(super) fn skipped_message(skipped: &[(String, String)]) -> Option<String> {
    let (path, why) = skipped.first()?;
    Some(format!(
        "{}件のノートは書き換えられませんでした: {path}{}（{why}）",
        skipped.len(),
        if skipped.len() > 1 { " ほか" } else { "" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_for_extracted_notes() {
        assert_eq!(suggested_name("\n\n## 設計の方針\n本文"), "設計の方針");
        assert_eq!(suggested_name("- 買い物: 牛乳/卵 [[x]]"), "買い物 牛乳卵 x");
        assert_eq!(sanitize_name("  a#b^c?  "), "abc");
        assert_eq!(sanitize_name(&"長".repeat(80)).chars().count(), 50);
    }
}
