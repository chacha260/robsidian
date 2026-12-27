//! ノートの文字コード。
//!
//! Robsidian が書くのは UTF-8 だけ。それ以外のノートは、推定した文字コードで読んで見せるが、書き換えない
//! （読めない文字を置き換えたまま書くと、元に戻せないため）。編集するには、先に UTF-8 へ変換する。

use encoding_rs::Encoding;

/// 変換のときに選べる文字コード（名前は WHATWG のもの）
pub const CHOICES: &[&str] = &[
    "Shift_JIS",
    "EUC-JP",
    "UTF-16LE",
    "UTF-16BE",
    "windows-1252",
    "GBK",
    "Big5",
    "EUC-KR",
    "UTF-8",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub text: String,
    /// 正しい UTF-8 なら None。そうでなければ推定した文字コード（一部が壊れた UTF-8 なら "UTF-8"）
    pub encoding: Option<&'static str>,
}

/// ファイルの中身を文字列にする。UTF-8 でなければ文字コードを推定する
pub fn decode(bytes: Vec<u8>) -> Decoded {
    match String::from_utf8(bytes) {
        Ok(text) => Decoded {
            text,
            encoding: None,
        },
        Err(e) => {
            let bytes = e.as_bytes();
            let encoding = guess(bytes);
            let (text, _) = encoding.decode_with_bom_removal(bytes);
            Decoded {
                text: text.into_owned(),
                encoding: Some(encoding.name()),
            }
        }
    }
}

/// 文字コードを指定して読む。返すのは本文と、読めない文字（`�` に置き換えたもの）があったか。
/// 知らない文字コードなら None
pub fn decode_as(bytes: &[u8], name: &str) -> Option<(String, bool)> {
    let encoding = Encoding::for_label(name.trim().as_bytes())?;
    let (text, lossy) = encoding.decode_with_bom_removal(bytes);
    Some((text.into_owned(), lossy))
}

/// UTF-8 として読めないファイルの文字コードを推定する
fn guess(bytes: &[u8]) -> &'static Encoding {
    if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        return encoding;
    }
    // ほとんどが UTF-8 として読めるなら、一部が壊れた UTF-8 とみなす
    let (mut good, mut bad) = (0, 0);
    for chunk in bytes.utf8_chunks() {
        good += chunk.valid().chars().filter(|c| !c.is_ascii()).count();
        bad += usize::from(!chunk.invalid().is_empty());
    }
    if good > bad * 2 {
        return encoding_rs::UTF_8;
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    // 短い文では決め手が少ないので、日本語の文字コードを優先する
    detector.guess(Some(b"jp"), chardetng::Utf8Detection::Deny)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(name: &str, text: &str) -> Vec<u8> {
        let e = Encoding::for_label(name.as_bytes()).unwrap();
        let (out, _, lossy) = e.encode(text);
        assert!(!lossy);
        out.into_owned()
    }

    #[test]
    fn detects_japanese_encodings() {
        for text in ["日本語 [[a]]\n", "# 買い物\n\n- 牛乳とパンを買う\n- ﾊﾝｶｸ\n"]
        {
            for name in ["Shift_JIS", "EUC-JP"] {
                let d = decode(encode(name, text));
                assert_eq!((d.text.as_str(), d.encoding), (text, Some(name)));
            }
        }
        // BOM 付きの UTF-16。BOM は本文に入れない
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend("日本語".encode_utf16().flat_map(u16::to_le_bytes));
        let d = decode(utf16);
        assert_eq!((d.text.as_str(), d.encoding), ("日本語", Some("UTF-16LE")));
    }

    #[test]
    fn utf8_stays_as_is() {
        let d = decode("日本語".into());
        assert_eq!((d.text.as_str(), d.encoding), ("日本語", None));
        // 途中が壊れた UTF-8 を、別の文字コードと取り違えない
        let mut broken = "これは長めの日本語の文です。".as_bytes().to_vec();
        broken.push(0xe3);
        broken.extend(" 続き".as_bytes());
        let d = decode(broken);
        assert_eq!(d.encoding, Some("UTF-8"));
        assert_eq!(d.text, "これは長めの日本語の文です。\u{fffd} 続き");
    }

    #[test]
    fn decodes_with_a_given_encoding() {
        let bytes = encode("EUC-JP", "漢字");
        assert_eq!(decode_as(&bytes, "euc-jp"), Some(("漢字".into(), false)));
        assert!(decode_as(&bytes, "UTF-8").unwrap().1);
        assert_eq!(decode_as(&bytes, "なにか"), None);
        for name in CHOICES {
            assert!(decode_as(b"a", name).is_some(), "{name}");
        }
    }
}
