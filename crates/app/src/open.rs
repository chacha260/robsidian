//! ファイルと URL を、OS の既定のアプリで開く。
//!
//! リンク先は人からもらったノートに書かれていることもある。押しただけでプログラムが動かないように、
//! 実行できる種類のファイルは開かず、URL は Web とメールだけを通す。

use std::path::Path;
use std::process::{Command, Stdio};

/// 開くと動いてしまう種類のファイル
const PROGRAMS: [&str; 40] = [
    "exe",
    "com",
    "bat",
    "cmd",
    "msi",
    "msix",
    "appx",
    "ps1",
    "psm1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "scr",
    "cpl",
    "msc",
    "reg",
    "inf",
    "lnk",
    "pif",
    "scf",
    "url",
    "jar",
    "gadget",
    "application",
    "settingcontent-ms",
    "library-ms",
    "sh",
    "command",
    "tool",
    "terminal",
    "workflow",
    "app",
    "pkg",
    "desktop",
    "appimage",
    "run",
];

#[derive(Debug, PartialEq, Eq)]
pub enum Opened {
    Yes,
    /// 実行できる種類のファイルなので、OS のファイル一覧で見せた
    Revealed,
    No,
}

/// 開くと動いてしまう種類のファイルか
fn is_program(path: &Path) -> bool {
    // Windows は、名前の後ろの空白と点を無視する
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase());
    let name = name.unwrap_or_default();
    let ext = name.trim_end_matches([' ', '.']).rsplit_once('.');
    ext.is_some_and(|(_, ext)| PROGRAMS.contains(&ext))
}

/// 開いてよい URL か（Web とメール）
fn is_safe_url(url: &str) -> bool {
    let lower = url.to_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|s| lower.starts_with(s))
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"')
}

/// ファイルを既定のアプリで開く
pub fn file(path: &Path) -> Opened {
    if is_program(path) {
        return match reveal(path) {
            true => Opened::Revealed,
            false => Opened::No,
        };
    }
    if !path.exists() {
        return Opened::No;
    }
    #[cfg(windows)]
    let command = explorer(&format!("\"{}\"", windows_path(path)));
    #[cfg(not(windows))]
    let command = {
        let mut c = Command::new(OPENER);
        c.arg(path);
        c
    };
    match spawn(command) {
        true => Opened::Yes,
        false => Opened::No,
    }
}

/// URL を既定のブラウザ（かメールのアプリ）で開く。開いてよい URL でなければ false
pub fn url(url: &str) -> bool {
    if !is_safe_url(url) {
        return false;
    }
    #[cfg(windows)]
    let command = {
        let mut c = Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler").arg(url);
        c
    };
    #[cfg(not(windows))]
    let command = {
        let mut c = Command::new(OPENER);
        c.arg(url);
        c
    };
    spawn(command)
}

/// OS のファイル一覧で、そのファイルを選んだ状態で見せる。できない環境では false
pub fn reveal(path: &Path) -> bool {
    #[cfg(windows)]
    let command = explorer(&format!("/select,\"{}\"", windows_path(path)));
    #[cfg(target_os = "macos")]
    let command = {
        let mut c = Command::new(OPENER);
        c.arg("-R").arg(path);
        c
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let command = {
        // 選んだ状態で見せる決まった方法が無いので、フォルダを開く
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        let mut c = Command::new(OPENER);
        c.arg(dir);
        c
    };
    spawn(command)
}

#[cfg(target_os = "macos")]
const OPENER: &str = "open";
#[cfg(not(any(windows, target_os = "macos")))]
const OPENER: &str = "xdg-open";

/// explorer は、`/select,"パス"` の形（引用符はパスだけを囲む）しか受け付けない
#[cfg(windows)]
fn explorer(arg: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new("explorer.exe");
    c.raw_arg(arg);
    c
}

#[cfg(windows)]
fn windows_path(path: &Path) -> String {
    path.display().to_string().replace('/', "\\")
}

fn spawn(mut command: Command) -> bool {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_and_odd_urls_are_not_opened() {
        for name in ["a.exe", "x/A.BAT", "a.pdf.lnk", "a.exe. ", "a.Desktop"] {
            assert!(is_program(Path::new(name)), "{name}");
        }
        for name in ["a.pdf", "a.exe.txt", "exe", "図.png", "a.html"] {
            assert!(!is_program(Path::new(name)), "{name}");
        }
        for url in ["https://a.jp/x?y=1&z=%20#a", "HTTP://a.jp", "mailto:a@b.c"] {
            assert!(is_safe_url(url), "{url}");
        }
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ms-msdt:/id",
            "a.exe",
            "https://a.jp\" & calc",
            "-a",
        ] {
            assert!(!is_safe_url(url), "{url}");
        }
    }
}
