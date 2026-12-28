//! 数式を MathML にする（書き出した HTML 用。いまの主なブラウザは、そのまま表示できる）。

use crate::math::{self, Accent, Node};

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// TeX の数式を `<math>` にする。`display` は `$$…$$`（表示数式）か
pub fn from_tex(tex: &str, display: bool) -> String {
    let mut body = String::new();
    write(&math::parse(tex, display), display, &mut body);
    let block = if display { " display=\"block\"" } else { "" };
    // 元の TeX を残す（コピーや、MathML を読めない環境のため）
    format!(
        "<math{block}><semantics><mrow>{body}</mrow><annotation encoding=\"application/x-tex\">{}</annotation></semantics></math>",
        escape(tex.trim())
    )
}

/// 1つの要素として書く（添字や分数の中身は、要素の数が決まっているため）
fn one(node: &Node, display: bool) -> String {
    let mut out = String::from("<mrow>");
    write(node, display, &mut out);
    out.push_str("</mrow>");
    out
}

fn fence(s: &str, form: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let s = escape(s);
    format!("<mo stretchy=\"true\" fence=\"true\" form=\"{form}\">{s}</mo>")
}

/// 文字の並び。数字は続くものをまとめる
fn text(s: &str, italic: bool, out: &mut String) {
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let mut end = i + 1;
        let part = |end: usize| escape(&chars[i..end].iter().collect::<String>());
        if c.is_ascii_digit() {
            let more = |c: char| c.is_ascii_digit() || c == '.';
            while end < chars.len() && more(chars[end]) {
                end += 1;
            }
            out.push_str(&format!("<mn>{}</mn>", part(end)));
        } else if c.is_whitespace() {
            out.push_str("<mspace width=\"0.25em\"/>");
        } else if c.is_alphabetic() || c == '∞' || c == '∂' {
            let variant = if italic {
                ""
            } else {
                " mathvariant=\"normal\""
            };
            out.push_str(&format!("<mi{variant}>{}</mi>", part(end)));
        } else {
            // 普通の括弧は、中身に合わせて伸ばさない（伸ばすのは `\left` だけ）
            out.push_str(&format!("<mo stretchy=\"false\">{}</mo>", part(end)));
        }
        i = end;
    }
}

fn write(node: &Node, display: bool, out: &mut String) {
    match node {
        Node::Text { text: t, italic } => text(t, *italic, out),
        Node::Upright(t) => out.push_str(&format!("<mtext>{}</mtext>", escape(t))),
        Node::Row(items) => {
            // 解析は1文字ずつ分けるので、`12.5` のような数字はまとめてから書く
            let mut number = String::new();
            for item in items {
                match item {
                    Node::Text { text: t, .. }
                        if t.chars().all(|c| c.is_ascii_digit())
                            || (t == "." && !number.is_empty()) =>
                    {
                        number.push_str(t);
                    }
                    _ => {
                        text(&std::mem::take(&mut number), false, out);
                        write(item, display, out);
                    }
                }
            }
            text(&number, false, out);
        }
        Node::Frac { num, den, line } => {
            let thin = if *line { "" } else { " linethickness=\"0\"" };
            let (num, den) = (one(num, false), one(den, false));
            out.push_str(&format!("<mfrac{thin}>{num}{den}</mfrac>"));
        }
        Node::Sqrt { index, body } => {
            let body = one(body, display);
            match index {
                Some(i) => out.push_str(&format!("<mroot>{body}{}</mroot>", one(i, false))),
                None => out.push_str(&format!("<msqrt>{body}</msqrt>")),
            }
        }
        Node::Scripts { base, sub, sup } => {
            // 表示数式の `\sum` などは、添字を上下に置く
            let limits = display && matches!(&**base, Node::BigOp { limits: true, .. });
            let part = |n: &Option<Box<Node>>| n.as_ref().map(|n| one(n, false));
            let (tag, parts) = match (part(sub), part(sup)) {
                (Some(a), Some(b)) => (["msubsup", "munderover"], a + &b),
                (Some(a), None) => (["msub", "munder"], a),
                (None, Some(b)) => (["msup", "mover"], b),
                (None, None) => return write(base, display, out),
            };
            let tag = tag[usize::from(limits)];
            out.push_str(&format!("<{tag}>{}{parts}</{tag}>", one(base, display)));
        }
        Node::BigOp { symbol, .. } => {
            // `\lim` のような名前は、記号ではなく文字
            if symbol.chars().any(char::is_alphabetic) {
                out.push_str(&format!("<mtext>{}</mtext>", escape(symbol)));
            } else {
                out.push_str(&format!("<mo largeop=\"true\">{}</mo>", escape(symbol)));
            }
        }
        Node::Accent { mark, body } => {
            let (tag, sign) = match mark {
                Accent::Hat => ("mover", "^"),
                Accent::Tilde => ("mover", "~"),
                Accent::Dot => ("mover", "˙"),
                Accent::DDot => ("mover", "¨"),
                Accent::Vec => ("mover", "→"),
                Accent::Bar => ("mover", "‾"),
                Accent::Underline => ("munder", "_"),
            };
            let kind = if tag == "mover" {
                "accent"
            } else {
                "accentunder"
            };
            let body = one(body, display);
            out.push_str(&format!(
                "<{tag} {kind}=\"true\">{body}<mo>{sign}</mo></{tag}>"
            ));
        }
        Node::Delim { open, close, body } => {
            out.push_str("<mrow>");
            out.push_str(&fence(open, "prefix"));
            write(body, display, out);
            out.push_str(&fence(close, "postfix"));
            out.push_str("</mrow>");
        }
        Node::Matrix {
            rows,
            open,
            close,
            align_pairs,
        } => {
            out.push_str("<mrow>");
            out.push_str(&fence(open, "prefix"));
            out.push_str("<mtable>");
            for row in rows {
                out.push_str("<mtr>");
                for (i, cell) in row.iter().enumerate() {
                    let style = match (align_pairs, i % 2) {
                        (false, _) => "",
                        (true, 0) => " style=\"text-align:right;padding-right:0\"",
                        (true, _) => " style=\"text-align:left;padding-left:0\"",
                    };
                    out.push_str(&format!("<mtd{style}>{}</mtd>", one(cell, display)));
                }
                out.push_str("</mtr>");
            }
            out.push_str("</mtable>");
            out.push_str(&fence(close, "postfix"));
            out.push_str("</mrow>");
        }
        Node::Space(em) => out.push_str(&format!("<mspace width=\"{em}em\"/>")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(tex: &str, display: bool) -> String {
        let all = from_tex(tex, display);
        let start = all.find("<semantics><mrow>").unwrap() + "<semantics><mrow>".len();
        all[start..all.rfind("</mrow><annotation").unwrap()].to_string()
    }

    #[test]
    fn common_forms() {
        assert_eq!(
            body("x^2", false),
            "<msup><mrow><mi>x</mi></mrow><mrow><mn>2</mn></mrow></msup>"
        );
        assert!(body(r"\frac{a}{12.5}", false)
            .contains("<mfrac><mrow><mi>a</mi></mrow><mrow><mn>12.5</mn></mrow></mfrac>"));
        assert!(body(r"\sum_{i}^{n} i", true).starts_with("<munderover>"));
        assert!(body(r"\sum_{i}^{n} i", false).starts_with("<msubsup>"));
        assert!(body(r"\begin{pmatrix}1&2\\3&4\end{pmatrix}", true).contains("</mtr><mtr>"));
        assert!(body("a<b", false).contains("&lt;"));
        // 書きかけでも、開いた要素は閉じる
        for tex in [
            r"\frac{",
            r"\left(",
            "x^",
            r"\sqrt[3",
            "}",
            r"\begin{matrix}1&",
        ] {
            let html = from_tex(tex, true);
            for tag in ["mrow", "mfrac", "msup", "mtable", "mtr", "mtd", "math"] {
                let open = html.matches(&format!("<{tag}>")).count()
                    + html.matches(&format!("<{tag} ")).count();
                let close = html.matches(&format!("</{tag}>")).count();
                assert_eq!(open, close, "{tex}: {tag}: {html}");
            }
        }
    }
}
