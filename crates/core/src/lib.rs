//! Robsidianのコア: vaultの索引・リンクグラフ・検索。
//!
//! GUI（`robsidian`）とCLI（`rob`）の両方がこのクレートだけに依存する。

pub mod bases;
pub mod block;
pub mod canvas;
pub mod encoding;
pub mod export;
pub mod formula;
pub mod git;
pub mod history;
pub mod html;
pub mod math;
pub mod mathml;
pub mod parse;
pub mod plugin;
pub mod plugin_catalog;
pub mod plugin_wasm;
pub mod proc;
pub mod props;
pub mod related;
pub mod replace;
pub mod search;
pub mod table;
pub mod task;
pub mod template;
pub mod text;
pub mod theme;
pub mod unused;
pub mod update;
pub mod uri;
pub mod usercmd;
pub mod vault;

pub use parse::{Heading, Link, LinkKind, Parsed};
pub use search::{LineHit, NoteHit};
pub use task::Task;
pub use vault::{Backlink, Mention, Note, Rewritten, Vault};
