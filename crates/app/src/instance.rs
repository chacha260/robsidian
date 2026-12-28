//! 起動中の窓への受け渡し。もう一度起動したときや `robsidian://` のリンクを開いたときに、
//! 新しい窓を出さず、いまの窓に頼む。
//!
//! 自分のパソコンの中だけで受ける TCP（127.0.0.1）を使う。ポートと合言葉は、設定のフォルダの
//! `run/<プロセス番号>` に書く。合言葉を知らない相手（ブラウザで開いたページなど）の頼みは聞かない。

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const HELLO: &str = "robsidian 1";
const WAIT: Duration = Duration::from_millis(1500);
const MAX_MESSAGE: u64 = 64 * 1024;

/// 頼むこと。何も無ければ、窓を前に出すだけ
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// この vault を開いている窓だけが受ける。None ならどの窓でもよい
    pub vault: Option<PathBuf>,
    /// `robsidian://…`
    pub url: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Message {
    token: String,
    request: Request,
}

fn same_place(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// 起動中の窓に頼む。引き受けた窓があれば true
pub fn send(dir: &Path, request: &Request) -> bool {
    let Ok(files) = std::fs::read_dir(dir) else {
        return false;
    };
    for file in files.flatten() {
        let path = file.path();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let Some((port, token)) = text.trim().split_once(' ') else {
            continue;
        };
        let Ok(port) = port.parse() else { continue };
        match ask(port, token, request) {
            Some(true) => return true,
            Some(false) => {}
            // 異常終了した窓の残り
            None => drop(std::fs::remove_file(path)),
        }
    }
    false
}

/// 引き受けたか。相手が Robsidian でなければ None
fn ask(port: u16, token: &str, request: &Request) -> Option<bool> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, WAIT).ok()?;
    stream.set_read_timeout(Some(WAIT)).ok()?;
    stream.set_write_timeout(Some(WAIT)).ok()?;
    let mut lines = BufReader::new(stream.try_clone().ok()?.take(1024)).lines();
    // 同じポートを別のプログラムが使っているなら、合言葉を渡さない
    if lines.next()?.ok()? != HELLO {
        return None;
    }
    let message = Message {
        token: token.to_string(),
        request: request.clone(),
    };
    let mut json = serde_json::to_string(&message).ok()?;
    json.push('\n');
    stream.write_all(json.as_bytes()).ok()?;
    Some(lines.next().is_some_and(|l| l.is_ok_and(|l| l == "ok")))
}

pub struct Server {
    rx: mpsc::Receiver<Request>,
    vault: Arc<Mutex<Option<PathBuf>>>,
    file: PathBuf,
}

impl Server {
    /// 頼みを受け始める。届いたら `wake` を呼ぶ
    pub fn start(dir: &Path, wake: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let token = new_token();
        std::fs::create_dir_all(dir)?;
        let file = dir.join(std::process::id().to_string());
        write_private(&file, &format!("{} {token}", listener.local_addr()?.port()))?;
        let (tx, rx) = mpsc::channel();
        let vault = Arc::new(Mutex::new(None));
        let current = vault.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Some((mut stream, message)) = stream.ok().and_then(receive) else {
                    continue;
                };
                let here: Option<PathBuf> = current.lock().ok().and_then(|v| v.clone());
                let wanted = message.request.vault.as_deref();
                let mine = wanted.is_none_or(|w| here.is_some_and(|h| same_place(w, &h)));
                let ok = message.token == token && mine;
                if ok {
                    if tx.send(message.request).is_err() {
                        return;
                    }
                    wake();
                }
                let _ = stream.write_all(if ok { b"ok\n" } else { b"no\n" });
            }
        });
        Ok(Self { rx, vault, file })
    }

    pub fn set_vault(&self, path: &Path) {
        if let Ok(mut v) = self.vault.lock() {
            *v = Some(path.to_path_buf());
        }
    }

    pub fn try_recv(&self) -> Option<Request> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

fn receive(mut stream: TcpStream) -> Option<(TcpStream, Message)> {
    stream.set_read_timeout(Some(WAIT)).ok()?;
    stream.set_write_timeout(Some(WAIT)).ok()?;
    stream.write_all(format!("{HELLO}\n").as_bytes()).ok()?;
    let mut line = String::new();
    let reader = stream.try_clone().ok()?.take(MAX_MESSAGE);
    BufReader::new(reader).read_line(&mut line).ok()?;
    Some((stream, serde_json::from_str(&line).ok()?))
}

/// 推測できない文字列（標準ライブラリのハッシュの種は、OS の乱数から作られる）
fn new_token() -> String {
    use std::hash::{BuildHasher, RandomState};
    let part = || format!("{:016x}", RandomState::new().hash_one(std::process::id()));
    part() + &part()
}

/// 自分だけが読めるファイルに書く
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

/// 窓を前に出す
pub fn raise(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_reach_the_window_with_the_vault() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let any = Request::default();
        assert!(!send(&run, &any));

        let server = Server::start(&run, || {}).unwrap();
        server.set_vault(&a);
        let link = Request {
            vault: Some(a.join("../a")),
            url: Some("robsidian://open".into()),
        };
        assert!(send(&run, &link));
        assert_eq!(server.try_recv(), Some(link));
        let other = Request {
            vault: Some(b),
            url: None,
        };
        assert!(!send(&run, &other));
        assert!(send(&run, &any));
        assert_eq!(server.try_recv(), Some(any.clone()));

        // 合言葉が違えば聞かない
        let text = std::fs::read_to_string(&server.file).unwrap();
        let port = text.split_once(' ').unwrap().0.parse().unwrap();
        assert_eq!(ask(port, "x", &any), Some(false));
        assert_eq!(server.try_recv(), None);

        // 終わった窓の残りは片付ける
        let stale = run.join("0");
        let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        std::fs::write(&stale, format!("{port} x")).unwrap();
        drop(server);
        assert!(!send(&run, &any));
        assert!(!stale.exists());
    }
}
