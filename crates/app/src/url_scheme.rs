//! `robsidian://` と `obsidian://` のリンクを、このアプリで開くように OS に登録する。
//! 自分のユーザーの設定だけを変えるので、管理者の権限は要らない。

use anyhow::{bail, Context, Result};

/// この OS で登録できるか。macOS は、リンクの受け取り方が違うため未対応
pub const SUPPORTED: bool = cfg!(any(windows, target_os = "linux"));

pub fn set(scheme: &str, on: bool) -> Result<()> {
    if on == registered(scheme) {
        return Ok(());
    }
    if on {
        let exe = std::env::current_exe().context("このアプリの場所が分かりません")?;
        let exe = exe.to_str().context("このアプリの場所を文字にできません")?;
        os::register(scheme, exe)
    } else {
        os::unregister(scheme)
    }
}

pub fn registered(scheme: &str) -> bool {
    os::registered(scheme)
}

#[cfg(windows)]
mod os {
    use super::*;
    use robsidian_core::proc::background;

    const CLASSES: &str = r"HKCU\Software\Classes";

    fn reg(args: &[&str]) -> Result<Vec<u8>> {
        let out = background("reg")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .context("reg を実行できません")?;
        if !out.status.success() {
            bail!("レジストリを変えられません");
        }
        Ok(out.stdout)
    }

    pub fn registered(scheme: &str) -> bool {
        let key = format!(r"{CLASSES}\{scheme}\shell\open\command");
        let Ok(out) = reg(&["query", &key, "/ve"]) else {
            return false;
        };
        let name = std::env::current_exe()
            .ok()
            .and_then(|p| Some(p.file_name()?.to_str()?.to_ascii_lowercase()))
            .unwrap_or_else(|| "robsidian.exe".into());
        let out = String::from_utf8_lossy(&out).to_ascii_lowercase();
        // `obsidian.exe` を取り違えないように、区切りから比べる
        out.contains(&format!("\\{name}"))
    }

    pub fn register(scheme: &str, exe: &str) -> Result<()> {
        let key = format!(r"{CLASSES}\{scheme}");
        let old = format!("{key}.before-robsidian");
        if reg(&["query", &key]).is_ok() {
            // 元のアプリ（Obsidian など）の登録を取っておく
            reg(&["copy", &key, &old, "/s", "/f"])?;
        }
        reg(&["add", &key, "/ve", "/d", "URL:Robsidian", "/f"])?;
        reg(&["add", &key, "/v", "URL Protocol", "/d", "", "/f"])?;
        let command = format!("\"{exe}\" \"%1\"");
        let sub = format!(r"{key}\shell\open\command");
        reg(&["add", &sub, "/ve", "/d", &command, "/f"])?;
        Ok(())
    }

    pub fn unregister(scheme: &str) -> Result<()> {
        let key = format!(r"{CLASSES}\{scheme}");
        let old = format!("{key}.before-robsidian");
        reg(&["delete", &key, "/f"])?;
        if reg(&["query", &old]).is_ok() {
            reg(&["copy", &old, &key, "/s", "/f"])?;
            reg(&["delete", &old, "/f"])?;
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod os {
    use super::*;
    use robsidian_core::proc::background;
    use std::path::PathBuf;

    fn file(scheme: &str) -> Option<PathBuf> {
        let dir = dirs::data_dir()?.join("applications");
        Some(dir.join(format!("robsidian-link-{scheme}.desktop")))
    }

    /// 無い環境もあるので、できなくても続ける
    fn try_run(program: &str, args: &[&std::ffi::OsStr]) {
        let _ = background(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output();
    }

    fn refresh(file: &std::path::Path) {
        if let Some(dir) = file.parent() {
            try_run("update-desktop-database", &[dir.as_os_str()]);
        }
    }

    pub fn registered(scheme: &str) -> bool {
        file(scheme).is_some_and(|f| f.exists())
    }

    pub(super) fn entry(scheme: &str, exe: &str) -> Result<String> {
        if exe.contains('\n') {
            bail!("このアプリの場所に改行が入っています");
        }
        // 引用符の中の記号と、.desktop の値としての `\` の、2段階で逃がす
        let mut quoted = String::new();
        for c in exe.chars() {
            match c {
                '"' | '`' | '$' => quoted.extend(["\\\\", c.to_string().as_str()]),
                '\\' => quoted.push_str("\\\\\\\\"),
                '%' => quoted.push_str("%%"),
                c => quoted.push(c),
            }
        }
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName=Robsidian\nExec=\"{quoted}\" %u\nIcon=robsidian\n\
             Terminal=false\nNoDisplay=true\nStartupWMClass=robsidian\nMimeType=x-scheme-handler/{scheme};\n"
        ))
    }

    pub fn register(scheme: &str, exe: &str) -> Result<()> {
        let file = file(scheme).context("アプリの一覧のフォルダが分かりません")?;
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&file, entry(scheme, exe)?)?;
        refresh(&file);
        let name = file.file_name().unwrap_or_default();
        let mime = format!("x-scheme-handler/{scheme}");
        try_run("xdg-mime", &["default".as_ref(), name, mime.as_ref()]);
        Ok(())
    }

    pub fn unregister(scheme: &str) -> Result<()> {
        let file = file(scheme).context("アプリの一覧のフォルダが分かりません")?;
        std::fs::remove_file(&file)?;
        refresh(&file);
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod os {
    use super::*;

    pub fn registered(_: &str) -> bool {
        false
    }
    pub fn register(_: &str, _: &str) -> Result<()> {
        bail!("この OS では、まだ使えません")
    }
    pub fn unregister(_: &str) -> Result<()> {
        bail!("この OS では、まだ使えません")
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn desktop_entry_escapes_the_path() {
        let text = super::os::entry("robsidian", "/home/a b/100%/$x").unwrap();
        assert!(
            text.contains("Exec=\"/home/a b/100%%/\\\\$x\" %u\n"),
            "{text}"
        );
        assert!(text.contains("MimeType=x-scheme-handler/robsidian;"));
    }

    /// 本物のレジストリを書き換えるので、CI でだけ動かす
    #[cfg(windows)]
    #[test]
    fn registry_keeps_the_former_app() {
        use super::*;
        if std::env::var_os("CI").is_none() {
            return;
        }
        let scheme = "robsidian-test-scheme";
        assert!(!registered(scheme));
        os::register(scheme, r"C:\other app\obsidian.exe").unwrap();
        assert!(!registered(scheme), "ほかのアプリの登録");
        set(scheme, true).unwrap();
        assert!(registered(scheme));
        set(scheme, false).unwrap();
        let key = format!(r"HKCU\Software\Classes\{scheme}");
        let command = format!(r"{key}\shell\open\command");
        let out = std::process::Command::new("reg")
            .args(["query", &command, "/ve"])
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.contains("\"C:\\other app\\obsidian.exe\" \"%1\""),
            "{out}"
        );
        os::unregister(scheme).unwrap();
        assert!(!registered(scheme));
    }
}
