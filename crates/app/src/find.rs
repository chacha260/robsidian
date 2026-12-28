//! ノート内の検索バーの部品。探し方と置き換え方は core の `replace` にある。

pub use robsidian_core::replace::Query;
use std::ops::Range;

/// `cursor` 以降で最初の一致（無ければ先頭に戻る）の番号。
pub fn next_from(matches: &[Range<usize>], cursor: usize) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    Some(matches.iter().position(|m| m.start >= cursor).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_around() {
        assert_eq!(next_from(&[2..3, 8..9], 5), Some(1));
        assert_eq!(next_from(&[2..3, 8..9], 9), Some(0));
        assert_eq!(next_from(&[], 0), None);
    }
}
