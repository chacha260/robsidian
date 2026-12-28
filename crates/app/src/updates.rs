//! 新しい版の知らせ。設定でオンにしたときだけ、1日に1回 GitHub に問い合わせる。

use crate::config::Config;
use eframe::egui;
use robsidian_core::update;
use std::sync::mpsc;

const DAY: i64 = 24 * 60 * 60;
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
pub struct Updates {
    job: Option<mpsc::Receiver<anyhow::Result<Option<String>>>>,
    /// 手で確かめたときの結果
    pub message: Option<String>,
    by_hand: bool,
}

/// 知らせる版（今より新しいもの）
pub fn available(cfg: &Config) -> Option<&str> {
    let tag = cfg.known_release.as_deref()?;
    update::is_newer(tag, CURRENT).then_some(tag)
}

/// 前に確かめてから1日たったか。時計が戻っていても確かめる
fn due(now: i64, last: i64) -> bool {
    !(0..DAY).contains(&(now - last))
}

impl Updates {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// 設定の「今すぐ確かめる」
    pub fn check_now(&mut self, ctx: &egui::Context) {
        if self.job.is_none() {
            self.by_hand = true;
            self.message = None;
            self.start(ctx);
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(update::latest());
            ctx.request_repaint();
        });
        self.job = Some(rx);
    }

    /// 毎フレーム呼ぶ。問い合わせる時刻なら始め、終わっていれば結果を `cfg` に入れる
    pub fn poll(&mut self, cfg: &mut Config, ctx: &egui::Context) {
        let now = chrono::Utc::now().timestamp();
        if let Some(job) = &self.job {
            let result = match job.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!("中断されました")),
            };
            self.job = None;
            match result {
                Ok(tag) => {
                    if tag.is_some() {
                        cfg.known_release = tag;
                    }
                    if self.by_hand && available(cfg).is_none() {
                        self.message = Some("今の版が最新です".into());
                    }
                }
                // 自動の問い合わせの失敗（オフラインなど）は知らせない
                Err(e) if self.by_hand => self.message = Some(format!("確かめられません: {e:#}")),
                Err(_) => {}
            }
            self.by_hand = false;
            cfg.save();
        } else if cfg.check_updates && due(now, cfg.last_update_check) {
            // 失敗しても、次は1日後
            cfg.last_update_check = now;
            self.start(ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_a_day() {
        assert!(due(1_000_000, 0));
        assert!(!due(DAY + 9, 10));
        assert!(due(DAY + 10, 10));
        assert!(due(10, 20));
    }

    #[test]
    fn only_newer_versions_are_shown() {
        let mut cfg = Config::default();
        assert!(!cfg.check_updates);
        assert_eq!(available(&cfg), None);
        cfg.known_release = Some(format!("v{CURRENT}"));
        assert_eq!(available(&cfg), None);
        cfg.known_release = Some("v999.0.0".into());
        assert_eq!(available(&cfg), Some("v999.0.0"));
    }
}
