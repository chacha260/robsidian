//! ユーザーコマンド: `.robsidian/commands.toml` に書いたシェルコマンドを、パレットやショートカットから実行する。
//!
//! ```toml
//! [[command]]
//! name = "選択範囲を翻訳"
//! run = "trans -b :en"
//! input = "selection"   # none / selection / note
//! output = "replace"    # none / replace / insert / notice
//! key = "ctrl+alt+t"
//! timeout = 60          # 秒。これを過ぎても終わらなければ止める（省くと60、0なら止めない）
//! ```
//!
//! コマンドはvaultのフォルダで `sh -c`（Windowsは `cmd /C`）として実行し、入力は標準入力に渡す。
//! 環境変数 `ROB_VAULT`・`ROB_FILE`・`ROB_NOTE`・`ROB_LINE` で、vaultと現在のノートを知らせる。

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// `timeout` を書かなかったときの上限（秒）
pub const DEFAULT_TIMEOUT: u64 = 60;

/// 標準入力に渡すもの
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Input {
    #[default]
    None,
    /// 選択範囲（選択が無ければ空）
    Selection,
    /// ノートの本文すべて
    Note,
}

/// 標準出力をどう使うか
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Output {
    /// 捨てる
    None,
    /// 入力（選択範囲 / ノート全体）を置き換える。入力が無ければカーソル位置に挿入する
    Replace,
    /// カーソル位置（選択があればその後ろ）に挿入する
    Insert,
    /// 通知として表示する
    #[default]
    Notice,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserCommand {
    pub name: String,
    pub run: String,
    #[serde(default)]
    pub input: Input,
    #[serde(default)]
    pub output: Output,
    /// 例: `ctrl+alt+t`
    #[serde(default)]
    pub key: Option<String>,
    /// 実行時間の上限（秒）。省くと `DEFAULT_TIMEOUT`、0 なら止めない
    #[serde(default)]
    pub timeout: Option<u64>,
}

impl UserCommand {
    /// 実行時間の上限。無ければ None
    pub fn limit(&self) -> Option<Duration> {
        match self.timeout.unwrap_or(DEFAULT_TIMEOUT) {
            0 => None,
            s => Some(Duration::from_secs(s)),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    command: Vec<UserCommand>,
}

/// 設定ファイルの場所
pub fn path(root: &Path) -> PathBuf {
    root.join(".robsidian").join("commands.toml")
}

pub fn parse(text: &str) -> Result<Vec<UserCommand>> {
    let file: File = toml::from_str(text)?;
    for c in &file.command {
        if c.name.trim().is_empty() {
            bail!("name が空のコマンドがあります");
        }
        if c.run.trim().is_empty() {
            bail!("コマンド「{}」の run が空です", c.name);
        }
    }
    Ok(file.command)
}

/// 設定ファイルの本文と、解析したコマンド。ファイルが無ければ `None`。
pub fn load(root: &Path) -> Result<Option<(String, Vec<UserCommand>)>> {
    let p = path(root);
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", p.display())),
    };
    let list =
        parse(&text).with_context(|| format!("{} の書き方が正しくありません", p.display()))?;
    Ok(Some((text, list)))
}

/// 実行時の状況
#[derive(Debug, Clone, Default)]
pub struct Env {
    /// 現在のノートのvault内パス
    pub note: Option<String>,
    /// カーソルの行（1始まり）
    pub line: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Finished {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Finished {
    /// 失敗したときに見せる1行
    pub fn error_line(&self) -> String {
        let line = self.stderr.lines().find(|l| !l.trim().is_empty());
        line.unwrap_or("終了コードが0ではありません")
            .trim()
            .to_string()
    }
}

/// 起動するコマンドを、自分のプロセスグループで動かすか（`run_in_own_group`）
static OWN_GROUP: AtomicBool = AtomicBool::new(false);

/// これから起動するコマンドを、それぞれ自分のプロセスグループで動かす（Unix）。止めるときに、コマンドから
/// 起動したプロセスもまとめて止められる。アプリが起動したときに呼ぶ。
/// CLI では呼ばない（端末の Ctrl+C がコマンドに届かなくなり、`rob` だけが終わってコマンドが残るため）
pub fn run_in_own_group() {
    OWN_GROUP.store(true, Ordering::Relaxed);
}

pub(crate) fn shell(run: &str) -> Command {
    if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(run);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(run);
        #[cfg(unix)]
        if OWN_GROUP.load(Ordering::Relaxed) {
            std::os::unix::process::CommandExt::process_group(&mut c, 0);
        }
        c
    }
}

/// シェルと、そこから起動したプロセスをまとめて止める（`sh -c "a; b"` の a が残らないように）
pub(crate) fn kill_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        if let Ok(pid) = i32::try_from(child.id()) {
            // SAFETY: シグナルを送るだけ。このプロセスがグループの頭でなければ、そのグループは無いので何も起きない
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// シェルから実行するとき（`rob run`）: 終わるまで待つ。上限は `timeout` を書いたときだけ
/// （端末からは Ctrl+C で止められるので、省いたときの上限は掛けない）
pub fn execute(cmd: &UserCommand, root: &Path, env: &Env, input: &str) -> Result<Finished> {
    let cmd = UserCommand {
        timeout: Some(cmd.timeout.unwrap_or(0)),
        ..cmd.clone()
    };
    execute_cancellable(&cmd, root, env, input, &AtomicBool::new(false))
}

/// 画面から実行するとき: 終わるまで待つ（呼び出し側で別スレッドに載せる）。
/// 上限（`timeout`）を過ぎるか、`cancel` が true になったら、そこで止める
pub fn execute_cancellable(
    cmd: &UserCommand,
    root: &Path,
    env: &Env,
    input: &str,
    cancel: &AtomicBool,
) -> Result<Finished> {
    let mut c = shell(&cmd.run);
    c.current_dir(root)
        .env("ROB_VAULT", root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(note) = &env.note {
        c.env("ROB_NOTE", note).env("ROB_FILE", root.join(note));
    }
    if let Some(line) = env.line {
        c.env("ROB_LINE", line.to_string());
    }
    let mut child = c
        .spawn()
        .with_context(|| format!("「{}」を起動できません", cmd.name))?;
    // 大きな入力でも詰まらないよう、書き込みは別スレッドで行う
    let writer = child.stdin.take().map(|mut stdin| {
        let input = input.to_string();
        std::thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        })
    });
    // 出力は別スレッドで読みながら、終わるのを待つ（上限と「止める」を見るため）
    let out = Reader::new(child.stdout.take());
    let err = Reader::new(child.stderr.take());
    let started = Instant::now();
    let limit = cmd.limit();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        let over = limit.is_some_and(|l| started.elapsed() > l);
        if over || cancel.load(Ordering::Relaxed) {
            kill_tree(&mut child);
            if over {
                bail!(
                    "「{}」が{}秒で終わらなかったので止めました（commands.toml の timeout で変えられます）",
                    cmd.name,
                    limit.map_or(0, |l| l.as_secs())
                );
            }
            bail!("「{}」を止めました", cmd.name);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if let Some(w) = writer {
        let _ = w.join();
    }
    Ok(Finished {
        success: status.success(),
        stdout: out.finish(),
        stderr: err.finish(),
    })
}

/// 子のプロセスの出力を、別スレッドで読みためる
struct Reader {
    buf: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    done: std::sync::mpsc::Receiver<()>,
}

impl Reader {
    fn new(pipe: Option<impl Read + Send + 'static>) -> Self {
        let buf = std::sync::Arc::<std::sync::Mutex<Vec<u8>>>::default();
        let (tx, done) = std::sync::mpsc::channel();
        let to = buf.clone();
        std::thread::spawn(move || {
            let _tx = tx; // 読み終わったら落ちて、待っている側に知らせる
            let Some(mut p) = pipe else { return };
            let mut chunk = [0; 8192];
            while let Ok(n) = p.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                if let Ok(mut b) = to.lock() {
                    b.extend_from_slice(&chunk[..n]);
                }
            }
        });
        Self { buf, done }
    }

    /// コマンドが終わった後に、出力を受け取る。裏に回したプロセス（`xdg-open … &` など）が出力を
    /// つかんだままのことがあるので、少しだけ待って、そこまでの分を返す
    fn finish(self) -> String {
        let _ = self.done.recv_timeout(Duration::from_millis(500));
        let b = self.buf.lock().map(|b| b.clone()).unwrap_or_default();
        String::from_utf8_lossy(&b).into_owned()
    }
}

/// 出力で入力を置き換えるときの本文。入力の末尾に改行が無ければ、出力の末尾の改行を1つ落とす
/// （`echo` などは必ず改行を付けるため、選択した単語を置き換えると行が割れてしまう）。
pub fn fit_output(input: &str, output: &str) -> String {
    if input.ends_with('\n') {
        return output.to_string();
    }
    let trimmed = output
        .strip_suffix("\r\n")
        .or_else(|| output.strip_suffix('\n'))
        .unwrap_or(output);
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        let list = parse(
            r#"
[[command]]
name = "大文字に"
run = "tr a-z A-Z"
input = "selection"
output = "replace"
key = "ctrl+alt+u"

[[command]]
name = "日付"
run = "date"
"#,
        )
        .unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].input, Input::Selection);
        assert_eq!(list[0].output, Output::Replace);
        assert_eq!(list[0].key.as_deref(), Some("ctrl+alt+u"));
        assert_eq!(list[1].input, Input::None);
        assert_eq!(list[1].output, Output::Notice);
        assert!(parse("[[command]]\nname = \"x\"\nrun = \"\"\n").is_err());
        assert!(parse("[[command]]\nname = \"x\"\nrun = \"y\"\noutput = \"bogus\"\n").is_err());
        assert!(parse("[[command]]\nname = \"x\"\nrun = \"y\"\ntypo = 1\n").is_err());
        assert!(parse("").unwrap().is_empty());
    }

    #[test]
    fn trims_one_trailing_newline() {
        assert_eq!(fit_output("abc", "ABC\n"), "ABC");
        assert_eq!(fit_output("abc\n", "ABC\n"), "ABC\n");
        assert_eq!(fit_output("abc", "ABC\n\n"), "ABC\n");
        assert_eq!(fit_output("", "x"), "x");
    }

    #[cfg(unix)]
    #[test]
    fn runs_with_stdin_and_env() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = UserCommand {
            name: "t".into(),
            run: "printf '%s|%s|' \"$ROB_NOTE\" \"$ROB_LINE\"; tr a-z A-Z".into(),
            input: Input::Selection,
            output: Output::Replace,
            key: None,
            timeout: None,
        };
        let env = Env {
            note: Some("a/b.md".into()),
            line: Some(3),
        };
        let done = execute(&cmd, dir.path(), &env, "hello").unwrap();
        assert!(done.success);
        assert_eq!(done.stdout, "a/b.md|3|HELLO");

        let fail = UserCommand {
            run: "echo oops >&2; exit 2".into(),
            ..cmd
        };
        let done = execute(&fail, dir.path(), &Env::default(), "").unwrap();
        assert!(!done.success);
        assert_eq!(done.error_line(), "oops");
    }

    #[cfg(unix)]
    #[test]
    fn stops_at_the_limit_or_when_cancelled() {
        run_in_own_group();
        let dir = tempfile::tempdir().unwrap();
        let slow = UserCommand {
            name: "遅い".into(),
            // シェルの子のプロセス（sleep）も止まること
            run: "sleep 31.7; echo done".into(),
            input: Input::None,
            output: Output::None,
            key: None,
            timeout: Some(1),
        };
        let started = Instant::now();
        let e = execute(&slow, dir.path(), &Env::default(), "").unwrap_err();
        assert!(format!("{e:#}").contains("1秒で終わらなかった"), "{e:#}");
        assert!(started.elapsed() < Duration::from_secs(10));
        let left = Command::new("pgrep").args(["-xf", "sleep 31.7"]).output();
        if let Ok(left) = left {
            assert!(left.stdout.is_empty(), "起動したプロセスが残っている");
        }

        // 止める
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            flag.store(true, Ordering::Relaxed);
        });
        let forever = UserCommand {
            timeout: Some(0),
            ..slow
        };
        assert_eq!(forever.limit(), None);
        let e =
            execute_cancellable(&forever, dir.path(), &Env::default(), "", &cancel).unwrap_err();
        assert!(format!("{e:#}").contains("止めました"));
        // 裏に回したプロセスが出力をつかんだままでも、コマンドが終われば返る
        let bg = UserCommand {
            run: "sleep 5 & echo hi".into(),
            ..forever.clone()
        };
        let started = Instant::now();
        let done = execute(&bg, dir.path(), &Env::default(), "").unwrap();
        assert_eq!(done.stdout, "hi\n");
        assert!(started.elapsed() < Duration::from_secs(4));
        // 書かなければ60秒
        let text = "[[command]]\nname = \"a\"\nrun = \"b\"\n";
        assert_eq!(
            parse(text).unwrap()[0].limit(),
            Some(Duration::from_secs(60))
        );
    }
}
