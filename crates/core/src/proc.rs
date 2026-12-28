//! ほかのプログラムの起動。

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

static GUI: AtomicBool = AtomicBool::new(false);

/// GUI から使うときに、アプリの起動時に呼ぶ。
/// - Unix: ユーザーコマンドを自分のプロセスグループで動かす（起動した先のプロセスもまとめて止められる）
/// - Windows: `git` などを呼ぶたびに、黒い窓（コンソール）が一瞬出るのを止める
///
/// CLI では呼ばない（端末の Ctrl+C がコマンドに届かなくなり、`rob` だけが終わってコマンドが残るため）
pub fn for_gui() {
    GUI.store(true, Ordering::Relaxed);
}

pub(crate) fn is_gui() -> bool {
    GUI.load(Ordering::Relaxed)
}

/// 裏で動かすプログラム。窓のあるアプリを開くのには使わない
pub fn background(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    if is_gui() {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(&mut c, CREATE_NO_WINDOW);
    }
    c
}
