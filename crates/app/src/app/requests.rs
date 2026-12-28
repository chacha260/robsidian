//! 起動のしかたと、ほかのアプリからのリンク。

use super::*;

impl App {
    /// `robsidian://` のリンクを開く。ほかのアプリや Web ページからも届くので、
    /// 今の vault の中を見せるだけで、書き換えや、ほかのアプリの起動はしない
    pub(super) fn open_link(&mut self, url: &str, ctx: &egui::Context) {
        let Some(link) = uri::parse(url) else {
            return self.toast(format!("読めないリンクです: {url}"));
        };
        let Some(vault) = &self.vault else {
            return self.toast("vault を開いてから、もう一度リンクを開いてください");
        };
        let mut wrong = None;
        if let Some(name) = link
            .vault
            .filter(|n| vault_name(vault.root()) != n.as_str())
        {
            wrong = Some(format!(
                "リンクの vault「{name}」は、いま開いているものと違います"
            ));
        }
        let mut action = link.action;
        if let Some(path) = link.path {
            match vault.rel(std::path::Path::new(&path)) {
                Some(rel) => action = uri::Action::Open(Some(rel)),
                None => wrong = Some("リンクの指す場所は、いま開いている vault の外です".into()),
            }
        }
        if let Some(message) = wrong {
            return self.toast(message);
        }
        match action {
            uri::Action::Open(None) => {}
            uri::Action::Open(Some(file)) => {
                let (target, heading) = match file.split_once('#') {
                    Some((t, h)) => (t.trim(), Some(h)),
                    None => (file.trim(), None),
                };
                let note = vault.resolve(target, "").map(str::to_string);
                let other = vault.resolve_file(target, "").map(str::to_string);
                if let Some(path) = note {
                    self.open_note(&path, None);
                    if let Some(heading) = heading {
                        self.jump_to_heading(&path, heading);
                    }
                } else if let Some(path) =
                    other.filter(|f| f.ends_with(".canvas") || f.ends_with(".base"))
                {
                    self.apply(Action::OpenExternal(path), ctx);
                } else {
                    self.toast(format!("ノートが見つかりません: {target}"));
                }
            }
            uri::Action::Search(query) => {
                self.search_query = query;
                self.run(Command::SearchAll, ctx);
            }
            uri::Action::Other(name) => {
                self.toast(format!("この操作（{name}）は、リンクからは行えません"));
            }
        }
    }

    /// もう一度起動したときや、リンクを開いたときの頼みを受ける
    pub(super) fn receive_requests(&mut self, ctx: &egui::Context) {
        while let Some(request) = self.server.as_ref().and_then(|s| s.try_recv()) {
            crate::instance::raise(ctx);
            if let Some(url) = request.url {
                self.open_link(&url, ctx);
            }
        }
    }
}

/// 起動のしかた: `robsidian [vault のフォルダ | robsidian://…]`
pub struct Start {
    pub(super) cfg: Config,
    pub(super) vault: Option<PathBuf>,
    pub(super) url: Option<String>,
}

impl Start {
    pub fn new(arg: Option<std::ffi::OsString>, cfg: Config) -> Self {
        let url = arg.as_ref().and_then(|a| a.to_str());
        let url = url.filter(|s| uri::is_link(s)).map(str::to_string);
        let vault = match &url {
            Some(url) => uri::parse(url).and_then(|l| known_vault(&cfg, &l)),
            None => arg.map(PathBuf::from),
        };
        Self { cfg, vault, url }
    }

    /// 起動中の窓に頼むこと
    pub fn request(&self) -> crate::instance::Request {
        let here = self.vault.as_ref();
        crate::instance::Request {
            // 相手と作業フォルダが違っていても通じるように
            vault: here.map(|v| std::path::absolute(v).unwrap_or_else(|_| v.clone())),
            url: self.url.clone(),
        }
    }
}

/// リンクの指す vault。開いたことのあるものだけ
pub(super) fn known_vault(cfg: &Config, link: &uri::Link) -> Option<PathBuf> {
    let mut known = cfg.recent_vaults.iter();
    match (&link.vault, &link.path) {
        (Some(name), _) => known.find(|v| vault_name(v) == name.as_str()).cloned(),
        (None, Some(path)) => known
            .filter(|v| std::path::Path::new(path).starts_with(v))
            .max_by_key(|v| v.components().count())
            .cloned(),
        (None, None) => None,
    }
}

pub(super) fn vault_name(root: &std::path::Path) -> std::borrow::Cow<'_, str> {
    root.file_name().unwrap_or_default().to_string_lossy()
}

/// クリップボードの HTML（書式付きのコピー）
pub(super) fn clipboard_html() -> Option<String> {
    arboard::Clipboard::new().ok()?.get().html().ok()
}
