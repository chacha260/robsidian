//! 左サイドバーのファイル一覧。並び順、複数の選択、ドラッグでの移動、OS からのドロップ先を扱う。

use super::*;
use crate::config::FileSort;
use std::collections::BTreeSet;

/// 開いたノートの場所まで一覧を開くのに待つ時間（フォルダの開くアニメーションが終わるまで追う）
const REVEAL: Duration = Duration::from_millis(400);
/// ドラッグしたまま閉じたフォルダの上で止まったら、開くまでの時間（秒）
const HOVER_OPEN: f32 = 0.6;

pub(super) struct TreeDir {
    name: String,
    path: String,
    dirs: Vec<usize>,
    /// (表示名, パス, ノートか)
    files: Vec<(String, String, bool)>,
}

/// ドラッグしている、一覧のファイルとフォルダ
struct FileDrag(Vec<String>);

/// 一覧の状態（索引が変わっても残るもの）
#[derive(Default)]
pub(super) struct FileList {
    tree: Option<(u64, FileSort, Vec<TreeDir>)>,
    /// Ctrl / Shift+クリックで選んだもの
    pub selected: BTreeSet<String>,
    /// Shift+クリックの起点
    anchor: Option<String>,
    /// 最後に見たアクティブなノート
    active: Option<String>,
    reveal: Option<(String, Instant)>,
    /// ファイルの作成日時（変わらないので、覚えておく）
    created: HashMap<String, u64>,
}

fn dir_index(tree: &mut Vec<TreeDir>, map: &mut HashMap<String, usize>, path: &str) -> usize {
    if let Some(&i) = map.get(path) {
        return i;
    }
    let parent = dir_index(tree, map, parent_dir(path));
    let i = tree.len();
    tree.push(TreeDir {
        name: file_name(path).to_string(),
        path: path.to_string(),
        dirs: Vec::new(),
        files: Vec::new(),
    });
    tree[parent].dirs.push(i);
    map.insert(path.to_string(), i);
    i
}

/// ファイルの日時（UNIX秒）
fn seconds(time: std::io::Result<std::time::SystemTime>) -> Option<u64> {
    let since = time.ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(since.as_secs())
}

fn build(vault: &Vault, sort: FileSort, created: &mut HashMap<String, u64>) -> Vec<TreeDir> {
    let mut tree = vec![TreeDir {
        name: String::new(),
        path: String::new(),
        dirs: Vec::new(),
        files: Vec::new(),
    }];
    let mut map = HashMap::from([(String::new(), 0)]);
    for dir in vault.dirs() {
        dir_index(&mut tree, &mut map, dir);
    }
    let notes = vault.notes().map(|n| (n.path.as_str(), true));
    let files = vault.files().map(|f| (f, false));
    for (path, note) in notes.chain(files) {
        let i = dir_index(&mut tree, &mut map, parent_dir(path));
        let name = file_name(path);
        let name = if note {
            name.strip_suffix(".md").unwrap_or(name)
        } else {
            name
        };
        tree[i]
            .files
            .push((name.to_string(), path.to_string(), note));
    }
    let meta = |path: &str| std::fs::metadata(vault.abs(path));
    let modified = |path: &str| match vault.note(path) {
        Some(n) => n.mtime,
        None => meta(path)
            .ok()
            .and_then(|m| seconds(m.modified()))
            .unwrap_or(0),
    };
    let mut birth = |path: &str| {
        if let Some(t) = created.get(path) {
            return *t;
        }
        // 作成日時の無いファイルシステムでは、更新日時で代える
        let time = meta(path).ok().and_then(|m| seconds(m.created()));
        let time = time.unwrap_or_else(|| modified(path));
        created.insert(path.to_string(), time);
        time
    };
    use std::cmp::Reverse;
    for dir in &mut tree {
        dir.files.sort_by_cached_key(|f| f.0.to_lowercase());
        // 日時が同じものは、名前の順のまま
        match sort {
            FileSort::Name => {}
            FileSort::NameDesc => dir.files.reverse(),
            FileSort::Modified => dir.files.sort_by_cached_key(|f| Reverse(modified(&f.1))),
            FileSort::ModifiedAsc => dir.files.sort_by_cached_key(|f| modified(&f.1)),
            FileSort::Created => dir.files.sort_by_cached_key(|f| Reverse(birth(&f.1))),
            FileSort::CreatedAsc => dir.files.sort_by_cached_key(|f| birth(&f.1)),
        }
    }
    tree
}

/// 選んだものから、同じく選んだフォルダの中にあるものを除く（フォルダごと動くので）
pub(super) fn outermost(paths: &[String]) -> Vec<String> {
    let inside = |p: &String| {
        paths.iter().any(|d| {
            p.strip_prefix(d.as_str())
                .is_some_and(|r| r.starts_with('/'))
        })
    };
    paths.iter().filter(|p| !inside(p)).cloned().collect()
}

struct View<'a> {
    tree: &'a [TreeDir],
    active: Option<&'a str>,
    selected: &'a BTreeSet<String>,
    vault: &'a Vault,
    actions: &'a mut Vec<Action>,
    cache: &'a mut CommonMarkCache,
    /// いま場所を見せるノート
    reveal: Option<&'a str>,
    /// 一覧の中か OS から、何かをドラッグしている
    dragging: bool,
    /// 上から順に描いた行
    rows: Vec<String>,
    /// 押した行（パス, 修飾キー）
    clicked: Option<(String, Modifiers)>,
    /// ポインタの下にある、落とす先のフォルダと、その見出しの場所
    target: Option<(String, Option<egui::Rect>)>,
}

impl View<'_> {
    fn dir_ui(&mut self, ui: &mut egui::Ui, idx: usize) {
        let tree = self.tree;
        for &d in &tree[idx].dirs {
            self.folder_ui(ui, d);
        }
        for (name, path, note) in &tree[idx].files {
            self.file_ui(ui, name, path, *note);
        }
    }

    fn folder_ui(&mut self, ui: &mut egui::Ui, d: usize) {
        let dir = &self.tree[d];
        self.rows.push(dir.path.clone());
        let inside = |p: &str| {
            p.strip_prefix(&dir.path)
                .is_some_and(|r| r.starts_with('/'))
        };
        let open = self.reveal.is_some_and(inside).then_some(true);
        let shown = egui::CollapsingHeader::new(&dir.name)
            .id_salt(("dir", &dir.path))
            .open(open)
            .show(ui, |ui| self.dir_ui(ui, d));
        let header = shown.header_response.interact(egui::Sense::drag());
        if self.selected.contains(&dir.path) {
            let color = ui.visuals().selection.bg_fill.gamma_multiply(0.4);
            ui.painter().rect_filled(header.rect, 3.0, color);
        }
        self.drag(&header, &dir.path);
        // 中の行の上なら、その行が先に落とす先を決めている
        if self.dragging && header.contains_pointer() {
            self.target = Some((dir.path.clone(), Some(header.rect)));
            let still = ui.input(|i| i.pointer.time_since_last_movement());
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                header.id,
                false,
            );
            if !state.is_open() {
                if still > HOVER_OPEN {
                    state.set_open(true);
                    state.store(ui.ctx());
                }
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
        } else if let Some((path, rect @ None)) = &mut self.target {
            if *path == dir.path {
                *rect = Some(header.rect);
            }
        }
        if header.clicked() {
            let modifiers = ui.input(|i| i.modifiers);
            if modifiers.command || modifiers.shift {
                // 選ぶだけで、開け閉めはしない
                let state = egui::collapsing_header::CollapsingState::load(ui.ctx(), header.id);
                if let Some(mut state) = state {
                    state.toggle(ui);
                    state.store(ui.ctx());
                }
            }
            self.clicked = Some((dir.path.clone(), modifiers));
        }
        header.context_menu(|ui| {
            if self.group_menu(ui, &dir.path) {
                return;
            }
            let path = dir.path.clone();
            if ui.button("ここに新規ノート").clicked() {
                self.actions.push(Action::Dialog(Dialog::NewNote {
                    dir: path.clone(),
                    name: String::new(),
                    template: None,
                }));
            }
            if ui.button("ここに新規フォルダ").clicked() {
                self.actions.push(Action::Dialog(Dialog::NewFolder {
                    dir: path.clone(),
                    name: String::new(),
                }));
            }
            self.common_menu(ui, &path);
        });
    }

    fn file_ui(&mut self, ui: &mut egui::Ui, name: &str, path: &str, note: bool) {
        self.rows.push(path.to_string());
        let text = if note {
            RichText::new(name)
        } else {
            RichText::new(name).weak()
        };
        let chosen = self.active == Some(path) || self.selected.contains(path);
        let mut row = ui
            .selectable_label(chosen, text)
            .interact(egui::Sense::drag());
        if self.reveal == Some(path) {
            row.scroll_to_me(None);
        }
        self.drag(&row, path);
        if self.dragging && row.contains_pointer() {
            self.target = Some((parent_dir(path).to_string(), None));
        }
        // ファイル一覧では、Ctrlを押しているときだけプレビューを出す（一覧を眺めるときに邪魔にならないように）
        if note && !self.dragging && ui.input(|i| i.modifiers.command) {
            let (vault, cache) = (self.vault, &mut *self.cache);
            row = row.on_hover_preview(|ui| hover::note_preview(ui, vault, cache, path, None));
        }
        if row.clicked() {
            let modifiers = ui.input(|i| i.modifiers);
            if !modifiers.command && !modifiers.shift {
                self.actions.push(if note {
                    Action::Open(path.to_string(), None)
                } else {
                    Action::OpenExternal(path.to_string())
                });
            }
            self.clicked = Some((path.to_string(), modifiers));
        }
        row.context_menu(|ui| {
            if self.group_menu(ui, path) {
                return;
            }
            if note && preview::bookmarks_on() && ui.button("ブックマークに追加 / 解除").clicked()
            {
                self.actions.push(Action::ToggleBookmark(path.to_string()));
            }
            if note && preview::file_recovery_on() && ui.button("履歴…").clicked() {
                self.actions.push(Action::History(path.to_string()));
            }
            if ui.button("複製").clicked() {
                self.actions.push(Action::Duplicate(path.to_string()));
            }
            self.common_menu(ui, path);
        });
    }

    fn drag(&self, row: &egui::Response, path: &str) {
        if row.drag_started() {
            let paths = if self.selected.contains(path) {
                self.selected.iter().cloned().collect()
            } else {
                vec![path.to_string()]
            };
            row.dnd_set_drag_payload(FileDrag(paths));
        }
    }

    /// 複数を選んでいて、その上で右クリックしたときのメニュー。出したら true
    fn group_menu(&mut self, ui: &mut egui::Ui, path: &str) -> bool {
        if self.selected.len() < 2 || !self.selected.contains(path) {
            return false;
        }
        let paths: Vec<String> = self.selected.iter().cloned().collect();
        ui.weak(format!("{}件を選んでいます", paths.len()));
        if ui.button("フォルダへ移動…").clicked() {
            self.actions.push(Action::Dialog(Dialog::MoveTo {
                dir: parent_dir(path).to_string(),
                paths,
            }));
        } else if ui.button("ゴミ箱へ移動").clicked() {
            self.actions.push(Action::Dialog(Dialog::Delete { paths }));
        }
        true
    }

    fn common_menu(&mut self, ui: &mut egui::Ui, path: &str) {
        if ui.button("改名/移動…").clicked() {
            self.actions.push(Action::Dialog(Dialog::Rename {
                path: path.to_string(),
                new: path.to_string(),
            }));
        }
        if ui.button("OS のファイル一覧で表示").clicked() {
            self.actions.push(Action::RevealInOs(path.to_string()));
        }
        if ui.button("ゴミ箱へ移動").clicked() {
            let paths = vec![path.to_string()];
            self.actions.push(Action::Dialog(Dialog::Delete { paths }));
        }
    }
}

impl FileList {
    /// 一覧を描く。`landing` は、OS からいま落とされたファイル
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        vault: &Vault,
        generation: u64,
        cfg: &Config,
        active: Option<&str>,
        landing: &[PathBuf],
        actions: &mut Vec<Action>,
        cache: &mut CommonMarkCache,
    ) {
        let sort = cfg.file_sort;
        if self
            .tree
            .as_ref()
            .is_none_or(|(g, s, _)| (*g, *s) != (generation, sort))
        {
            let tree = build(vault, sort, &mut self.created);
            self.tree = Some((generation, sort, tree));
            let exists = |p: &String| vault.abs(p).exists();
            self.selected.retain(exists);
        }
        let ctx = ui.ctx().clone();
        // ノートを切り替えたら、その場所まで開く
        if self.active.as_deref() != active {
            self.active = active.map(str::to_string);
            self.reveal = self
                .active
                .clone()
                .filter(|_| cfg.reveal_active)
                .map(|p| (p, Instant::now()));
        }
        self.reveal.take_if(|(_, at)| at.elapsed() > REVEAL);
        if self.reveal.is_some() {
            ctx.request_repaint();
        }

        let drag = egui::DragAndDrop::payload::<FileDrag>(&ctx);
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let Some((_, _, tree)) = &self.tree else {
            return;
        };
        let mut view = View {
            tree,
            active,
            selected: &self.selected,
            vault,
            actions,
            cache,
            reveal: self.reveal.as_ref().map(|(p, _)| p.as_str()),
            dragging: drag.is_some() || hovering || !landing.is_empty(),
            rows: Vec::new(),
            clicked: None,
            target: None,
        };
        let area = ui.available_rect_before_wrap();
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            view.dir_ui(ui, 0);
        });
        let View {
            rows,
            clicked,
            target,
            dragging,
            ..
        } = view;

        if let Some((path, modifiers)) = clicked {
            self.click(&rows, path, modifiers);
        }
        let pointer = ctx.input(|i| i.pointer.latest_pos());
        let Some(pointer) = pointer.filter(|p| dragging && area.contains(*p)) else {
            return;
        };
        // 何もない所は、いちばん上のフォルダ
        let (dir, rect) = target.unwrap_or_default();
        let stroke = egui::Stroke::new(1.5, ui.visuals().selection.stroke.color);
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("file-drop"),
        ));
        painter.rect_stroke(
            rect.unwrap_or(area).intersect(area),
            3.0,
            stroke,
            egui::StrokeKind::Inside,
        );
        let to = if dir.is_empty() {
            "いちばん上"
        } else {
            &dir
        };
        if !landing.is_empty() {
            actions.push(Action::Import(landing.to_vec(), dir));
        } else if let Some(drag) = drag {
            let what = match drag.0.as_slice() {
                [one] => file_name(one).trim_end_matches(".md").to_string(),
                many => format!("{}件", many.len()),
            };
            let text = format!("{what} → {to}");
            let font = egui::TextStyle::Body.resolve(ui.style());
            let galley = painter.layout_no_wrap(text, font, ui.visuals().strong_text_color());
            let at = pointer + egui::vec2(14.0, 10.0);
            let back = egui::Rect::from_min_size(at, galley.size()).expand(5.0);
            painter.rect(
                back,
                4.0,
                ui.visuals().window_fill,
                stroke,
                egui::StrokeKind::Outside,
            );
            painter.galley(at, galley, egui::Color32::WHITE);
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            if ctx.input(|i| i.pointer.any_released()) {
                egui::DragAndDrop::clear_payload(&ctx);
                actions.push(Action::MoveFiles(drag.0.clone(), dir));
            }
        }
    }

    /// 行を押した後の選択。`rows` は、描いた行を上から並べたもの
    fn click(&mut self, rows: &[String], path: String, modifiers: Modifiers) {
        let at = |p: &str| rows.iter().position(|r| r == p);
        // 起点が無ければ、開いているノートから
        let anchor = self.anchor.clone().or_else(|| self.active.clone());
        let anchor = anchor.as_deref().and_then(at);
        match (anchor, at(&path)) {
            (Some(a), Some(b)) if modifiers.shift => {
                if !modifiers.command {
                    self.selected.clear();
                }
                self.selected
                    .extend(rows[a.min(b)..=a.max(b)].iter().cloned());
                return;
            }
            _ if modifiers.command || modifiers.shift => {
                if !self.selected.remove(&path) {
                    self.selected.insert(path.clone());
                }
            }
            _ => self.selected.clear(),
        }
        self.anchor = Some(path);
    }
}

/// OS のファイル一覧で、そのファイルを選んだ状態で見せる。できない環境では false
pub(super) fn reveal_in_os(path: &std::path::Path) -> bool {
    use std::process::Command;
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        // explorer は、`/select,"パス"` の形（引用符はパスだけを囲む）しか受け付けない
        let path = path.display().to_string().replace('/', "\\");
        let mut c = Command::new("explorer");
        c.raw_arg(format!("/select,\"{path}\""));
        c
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut c = Command::new("open");
        c.arg("-R").arg(path);
        c
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut command = {
        // 選んだ状態で見せる決まった方法が無いので、フォルダを開く
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        let mut c = Command::new("xdg-open");
        c.arg(dir);
        c
    };
    let child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match child {
        Ok(mut child) => {
            // 終わったプロセスを残さないように、終わりを待つ
            std::thread::spawn(move || child.wait());
            true
        }
        Err(_) => false,
    }
}
