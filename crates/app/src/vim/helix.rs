//! Helix風のモーダル編集（「選択してから操作する」）。
//!
//! Vim のエンジン（[`super::Vim`]）と、モード・選択の起点（`anchor`）・レジスタ・`:` コマンドを共有する。
//! 選択は「起点」と「頭」（カーソル）の2つの文字で表し、両端の文字を含む。
//! ノーマルモードでは移動のたびに選択を作り直し、`v`（SELECT）では起点を残したまま広げる。

use super::*;

impl Vim {
    /// 選択の範囲（バイト位置、終わりは含まない）
    fn hx_range(&self, t: &str, head: usize) -> (usize, usize) {
        let (a, b) = (self.anchor.min(head), self.anchor.max(head));
        (a, next(t, b).min(t.len()).max(b))
    }

    /// 移動の結果を選択にする。`from` は新しい選択の起点（拡張モードでは起点を変えない）。
    fn hx_select(&mut self, from: usize, to: usize, head: &mut usize, t: &str) {
        if self.mode != Mode::Visual {
            self.anchor = from.min(t.len());
        }
        *head = to.min(t.len());
    }

    /// Helix のキーを1つ処理する（挿入モード以外）。
    pub(super) fn helix_key(&mut self, t: &mut String, cursor: &mut usize, key: Key) -> Effects {
        let mut fx = Effects::default();
        let p = *cursor;
        let extend = self.mode == Mode::Visual;
        match key {
            Key::Esc => {
                self.keys.clear();
                if extend {
                    self.mode = Mode::Normal;
                }
                self.anchor = p;
                return fx;
            }
            Key::CtrlR => {
                self.keys.clear();
                fx.cmd = Some(Cmd::Redo(1));
                return fx;
            }
            Key::CtrlD | Key::CtrlU | Key::Enter | Key::Backspace => {
                self.keys.clear();
                let m = match key {
                    Key::CtrlD => Motion::HalfDown,
                    Key::CtrlU => Motion::HalfUp,
                    Key::Enter => Motion::Down,
                    _ => Motion::Left,
                };
                if let Some((to, _)) = self.motion_target(&m, 1, t, p) {
                    self.hx_select(to, to, cursor, t);
                }
                return fx;
            }
            // ジャンプリストと矩形選択は Vim 風のときだけ
            Key::CtrlO | Key::CtrlI | Key::CtrlV => {
                self.keys.clear();
                return fx;
            }
            Key::Char(_) => self.keys.push(key),
        }
        let chars: Vec<char> = self.pending().chars().collect();
        let digits = chars
            .iter()
            .enumerate()
            .take_while(|(i, c)| c.is_ascii_digit() && (*i > 0 || **c != '0'))
            .count();
        let n: usize = chars[..digits]
            .iter()
            .collect::<String>()
            .parse()
            .unwrap_or(1);
        let body = &chars[digits..];
        let Some(&c) = body.first() else {
            return fx;
        };
        // 2文字のコマンドは、2文字目を待つ（mi( などは3文字目も）
        if matches!(c, 'g' | 'f' | 't' | 'F' | 'T' | 'r' | 'm') && body.len() < 2 {
            return fx;
        }
        if c == 'm' && matches!(body[1], 'i' | 'a') && body.len() < 3 {
            return fx;
        }
        self.keys.clear();
        let body = body.to_vec();
        match c {
            // ---- すべての選択にまとめて効くもの ----
            's' => {
                // 選択の中を正規表現で選ぶ（入力は `:` と同じ行で受ける）
                self.select_prompt = true;
                self.cmdline = Some(String::new());
                return fx;
            }
            ',' => {
                // 主の選択だけを残す
                self.extra.clear();
                return fx;
            }
            'C' => {
                self.hx_copy_below(t, cursor);
                return fx;
            }
            'v' | '%' | 'u' | 'U' | '/' | '?' | 'n' | 'N' | '*' | ':' => {
                if c == '%' {
                    self.extra.clear();
                }
                return self.hx_one(c, &body, n, t, cursor);
            }
            'i' | 'a' | 'c' if !self.extra.is_empty() => {
                self.hx_multi_insert(c, t, cursor, &mut fx);
                return fx;
            }
            // 1つの選択でしか意味の無いもの（挿入の I A o O）は、主の選択だけにする
            'I' | 'A' | 'o' | 'O' => {
                self.extra.clear();
                return self.hx_one(c, &body, n, t, cursor);
            }
            _ => {}
        }
        if self.extra.is_empty() {
            let f = self.hx_one(c, &body, n, t, cursor);
            if matches!(c, 'y' | 'd') {
                self.multi_yank.clear();
            }
            return f;
        }
        self.hx_each(c, &body, n, t, cursor)
    }

    /// すべての選択に同じキーを当てる（後ろの選択から。前の選択の編集で、後ろの位置がずれないように）
    fn hx_each(
        &mut self,
        c: char,
        body: &[char],
        n: usize,
        t: &mut String,
        cursor: &mut usize,
    ) -> Effects {
        let mut fx = Effects::default();
        let mut sels: Vec<(usize, usize)> = std::iter::once((self.anchor, *cursor))
            .chain(std::mem::take(&mut self.extra))
            .collect();
        let range = |t: &str, (a, h): (usize, usize)| {
            let (lo, hi) = (a.min(h).min(t.len()), a.max(h).min(t.len()));
            (lo, next(t, hi).min(t.len()).max(hi))
        };
        // 位置の順（前から）の番号
        let mut by_pos: Vec<usize> = (0..sels.len()).collect();
        by_pos.sort_by_key(|&i| range(t, sels[i]).0);
        // ヤンク・削除は、選択ごとの文字列を覚えておく（貼るときにそれぞれへ）
        let texts: Vec<String> = by_pos
            .iter()
            .map(|&i| {
                let (a, b) = range(t, sels[i]);
                t[a..b].to_string()
            })
            .collect();
        let paste_each = matches!(c, 'p' | 'P') && self.multi_yank.len() == sels.len();
        let saved_register = self.register.clone();
        let mut done: Vec<usize> = Vec::new();
        for (rank, &i) in by_pos.iter().enumerate().rev() {
            if paste_each {
                self.register.text = self.multi_yank[rank].clone();
            }
            self.anchor = sels[i].0;
            let mut head = sels[i].1;
            let before = t.len();
            let f = self.hx_one(c, body, n, t, &mut head);
            fx.changed |= f.changed;
            if f.cmd.is_some() {
                fx.cmd = f.cmd;
            }
            // この選択より後ろ（もう処理した選択）を、長さの変わった分だけずらす
            let delta = t.len() as isize - before as isize;
            if delta != 0 {
                let mv = |x: usize| (x as isize + delta).max(0) as usize;
                for &j in &done {
                    sels[j] = (mv(sels[j].0), mv(sels[j].1));
                }
            }
            sels[i] = (self.anchor, head);
            done.push(i);
        }
        if paste_each {
            self.register = saved_register;
        }
        if matches!(c, 'y' | 'd') {
            let joined = texts.join("\n");
            self.register = Register {
                text: joined.clone(),
                linewise: false,
                block: false,
            };
            self.multi_yank = texts;
            fx.yank = Some(joined);
        }
        // 主の選択と、ほかの選択（重なったものは1つにする）
        (self.anchor, *cursor) = sels[0];
        let mut rest: Vec<(usize, usize)> = sels[1..].to_vec();
        rest.sort();
        rest.dedup();
        rest.retain(|&s| s != sels[0]);
        self.extra = rest;
        fx
    }

    /// 1つの選択（起点は `self.anchor`、頭は `cursor`）にキーを当てる
    fn hx_one(
        &mut self,
        c: char,
        body: &[char],
        n: usize,
        t: &mut String,
        cursor: &mut usize,
    ) -> Effects {
        let mut fx = Effects::default();
        let p = *cursor;
        let extend = self.mode == Mode::Visual;
        let (a, b) = self.hx_range(t, p);
        // 選択を作る移動の起点: すでに選択していれば、その続きから
        let start = if self.anchor != p && !extend && p < t.len() {
            next(t, p).min(t.len())
        } else {
            p
        };
        match c {
            // ---- 移動（選択を作り直す） ----
            'h' | 'j' | 'k' | 'l' => {
                let m = match c {
                    'h' => Motion::Left,
                    'j' => Motion::Down,
                    'k' => Motion::Up,
                    _ => Motion::Right,
                };
                if let Some((to, _)) = self.motion_target(&m, n, t, p) {
                    let to = if extend { to } else { clamp_normal(t, to) };
                    self.hx_select(to, to, cursor, t);
                }
            }
            'w' | 'W' => {
                let big = c == 'W';
                let mut from = start;
                let mut to = from;
                for i in 0..n {
                    if i > 0 {
                        from = next(t, to).min(t.len());
                    }
                    let s = word_fwd(t, from, big);
                    to = if s > from { prev(t, s) } else { from };
                }
                self.hx_select(if n > 1 { start } else { from }, to, cursor, t);
            }
            'e' | 'E' => {
                let big = c == 'E';
                let mut to = start;
                for _ in 0..n {
                    to = word_end(t, to, big);
                }
                self.hx_select(start, to, cursor, t);
            }
            'b' | 'B' => {
                let big = c == 'B';
                let from = if self.anchor != p && !extend && p > 0 {
                    prev(t, p)
                } else {
                    p
                };
                let mut to = from;
                for _ in 0..n {
                    to = word_back(t, to, big);
                }
                self.hx_select(from, to, cursor, t);
            }
            'x' => {
                // 行全体を選ぶ。すでに行全体を選んでいれば、次の行まで広げる
                let ls = line_start(t, a);
                let whole = a == ls && b > a && (t[..b].ends_with('\n') || b == t.len());
                let mut end = if whole { b } else { line_start(t, p) };
                for _ in 0..n {
                    let le = line_end(t, end);
                    end = if le < t.len() { le + 1 } else { le };
                }
                self.anchor = if whole { a } else { line_start(t, p) };
                *cursor = prev(t, end).max(self.anchor);
            }
            '%' => {
                self.anchor = 0;
                *cursor = prev(t, t.len());
            }
            ';' => self.anchor = p,
            'v' => {
                self.mode = if extend { Mode::Normal } else { Mode::Visual };
            }
            'g' => {
                let to = match body[1] {
                    'g' => Some(first_nonblank(t, 0)),
                    'e' => Some(line_start(t, t.len())),
                    'h' => Some(line_start(t, p)),
                    'l' => Some(clamp_normal(t, line_end(t, p))),
                    's' => Some(first_nonblank(t, p)),
                    _ => None,
                };
                if let Some(to) = to {
                    self.hx_select(to, to, cursor, t);
                }
            }
            'f' | 't' | 'F' | 'T' => {
                let fwd = c.is_lowercase();
                let till = c.eq_ignore_ascii_case(&'t');
                self.last_find = Some((body[1], fwd, till));
                if let Some(to) = find_in_line(t, p, body[1], fwd, till, n, false) {
                    self.hx_select(p, to, cursor, t);
                }
            }
            'm' => {
                // mi( / ma( などは、テキストオブジェクトを選ぶ。mm は対になる括弧へ
                match (body[1], body.get(2).copied()) {
                    ('m', _) => {
                        if let Some(to) = match_pair(t, p) {
                            self.hx_select(to, to, cursor, t);
                        }
                    }
                    (ia @ ('i' | 'a'), Some(o)) => {
                        let inner = ia == 'i';
                        let range = match o {
                            'w' => word_object(t, p, false, !inner),
                            'W' => word_object(t, p, true, !inner),
                            'p' => Some(paragraph_object(t, p, !inner)),
                            '(' | ')' | 'b' => bracket_object(t, p, '(', ')', inner),
                            '[' | ']' => bracket_object(t, p, '[', ']', inner),
                            '{' | '}' | 'B' => bracket_object(t, p, '{', '}', inner),
                            '<' | '>' => bracket_object(t, p, '<', '>', inner),
                            '"' | '\'' | '`' => quote_object(t, p, o, inner),
                            _ => None,
                        };
                        if let Some((s, e)) = range.filter(|(s, e)| e > s) {
                            self.anchor = s;
                            *cursor = prev(t, e).max(s);
                        }
                    }
                    _ => {}
                }
            }
            // ---- 選択への操作 ----
            'd' | 'c' => {
                self.yank_text(&t[a..b], false, false, &mut fx);
                t.replace_range(a..b, "");
                fx.changed = b > a;
                self.mode = Mode::Normal;
                if c == 'c' {
                    *cursor = a;
                    self.enter_insert(t, a);
                } else {
                    *cursor = clamp_normal(t, a);
                }
                self.anchor = *cursor;
            }
            'y' => self.yank_text(&t[a..b], false, true, &mut fx),
            'p' | 'P' => {
                let text = self.register.text.clone();
                if !text.is_empty() {
                    let at = if c == 'p' { b } else { a };
                    t.insert_str(at, &text);
                    fx.changed = true;
                    // 貼り付けた文字列を選ぶ
                    self.anchor = at;
                    *cursor = prev(t, at + text.len()).max(at);
                }
            }
            'r' => {
                let r = body[1];
                let replaced: String = t[a..b]
                    .chars()
                    .map(|ch| if ch == '\n' { ch } else { r })
                    .collect();
                if replaced != t[a..b] {
                    let head_is_end = p >= self.anchor;
                    t.replace_range(a..b, &replaced);
                    fx.changed = true;
                    let end = prev(t, a + replaced.len()).max(a);
                    (self.anchor, *cursor) = if head_is_end { (a, end) } else { (end, a) };
                }
            }
            '~' | '`' => {
                let src = t[a..b].to_string();
                let out = if c == '~' {
                    toggle_case(&src)
                } else {
                    src.to_lowercase()
                };
                if out != src {
                    t.replace_range(a..b, &out);
                    fx.changed = true;
                }
            }
            '>' | '<' => {
                let op = if c == '>' { Op::Indent } else { Op::Outdent };
                let keep = self.mode;
                self.apply(op, a, prev(t, b).max(a), true, t, cursor, &mut fx);
                self.mode = keep;
                self.anchor = *cursor;
            }
            'J' => {
                // 選択した行（1行だけなら次の行も）をつなぐ
                let lines = line_no(t, prev(t, b).max(a)) - line_no(t, a);
                *cursor = a;
                self.run(Action::Join, lines.max(1), t, cursor, &mut fx);
                self.anchor = *cursor;
            }
            // ---- 挿入 ----
            'i' | 'a' | 'I' | 'A' | 'o' | 'O' => {
                self.mode = Mode::Normal;
                let at = match c {
                    'i' => a,
                    'a' => b,
                    _ => {
                        *cursor = p;
                        self.run(Action::Insert(c), 1, t, cursor, &mut fx);
                        self.anchor = *cursor;
                        return fx;
                    }
                };
                *cursor = at;
                self.anchor = at;
                self.enter_insert(t, at);
            }
            'u' => fx.cmd = Some(Cmd::Undo(n)),
            'U' => fx.cmd = Some(Cmd::Redo(n)),
            '/' | '?' => fx.cmd = Some(Cmd::OpenFind(c == '/')),
            'n' => fx.cmd = Some(Cmd::FindNext),
            'N' => fx.cmd = Some(Cmd::FindPrev),
            '*' => {
                let w = t[a..b].trim();
                if !w.is_empty() {
                    fx.cmd = Some(Cmd::SearchWord(w.to_string(), true));
                }
            }
            ':' => self.cmdline = Some(String::new()),
            _ => {}
        }
        fx
    }
}

impl Vim {
    /// `s`: いまの選択の中で正規表現に一致するところを、それぞれ選択にする
    pub(super) fn hx_select_regex(
        &mut self,
        pattern: &str,
        t: &str,
        cursor: &mut usize,
        fx: &mut Effects,
    ) {
        if pattern.is_empty() {
            return;
        }
        let re = match regex::Regex::new(pattern) {
            Ok(re) => re,
            Err(e) => {
                fx.cmd = Some(Cmd::Message(format!("パターンが正しくありません: {e}")));
                return;
            }
        };
        let mut ranges: Vec<(usize, usize)> = std::iter::once((self.anchor, *cursor))
            .chain(self.extra.iter().copied())
            .map(|(a, h)| {
                let (lo, hi) = (a.min(h).min(t.len()), a.max(h).min(t.len()));
                (lo, next(t, hi).min(t.len()).max(hi))
            })
            .collect();
        ranges.sort();
        let found: Vec<(usize, usize)> = ranges
            .iter()
            .flat_map(|&(a, b)| {
                re.find_iter(&t[a..b])
                    .filter(|m| !m.is_empty())
                    .map(move |m| (a + m.start(), a + m.end()))
            })
            .collect();
        let Some(&(a, b)) = found.first() else {
            fx.cmd = Some(Cmd::Message(format!("選択の中に見つかりません: {pattern}")));
            return;
        };
        self.anchor = a;
        *cursor = prev(t, b).max(a);
        self.extra = found[1..]
            .iter()
            .map(|&(s, e)| (s, prev(t, e).max(s)))
            .collect();
    }

    /// `C`: 選択を次の行の同じ列にも作る（マルチカーソル）
    fn hx_copy_below(&mut self, t: &str, cursor: &mut usize) {
        let mut add = Vec::new();
        let all: Vec<(usize, usize)> = std::iter::once((self.anchor, *cursor))
            .chain(self.extra.iter().copied())
            .collect();
        // いちばん下の選択の、次の行に作る
        let Some(&(a, h)) = all.iter().max_by_key(|(a, h)| (*a).max(*h)) else {
            return;
        };
        // 選択が何行にまたがるか。その行数だけ下に同じ形で作る
        let (lo, hi) = (line_no(t, a.min(h)), line_no(t, a.max(h)));
        let span = hi - lo + 1;
        if hi + span >= line_count(t) {
            return;
        }
        let to = |p: usize| {
            let ls = nth_line(t, line_no(t, p) + span);
            clamp_normal(t, col_byte(t, ls, col(t, p)))
        };
        add.push((to(a), to(h)));
        self.extra.extend(add);
        self.extra.sort();
        self.extra.dedup();
        let primary = (self.anchor, *cursor);
        self.extra.retain(|&s| s != primary);
    }

    /// 選択が複数のときの `i` `a` `c`: 主の選択で入力し、Esc でほかの位置にも同じ文字列を入れる
    fn hx_multi_insert(&mut self, c: char, t: &mut String, cursor: &mut usize, fx: &mut Effects) {
        let mut sels: Vec<(usize, usize)> = std::iter::once((self.anchor, *cursor))
            .chain(std::mem::take(&mut self.extra))
            .map(|(a, h)| {
                let (lo, hi) = (a.min(h).min(t.len()), a.max(h).min(t.len()));
                (lo, next(t, hi).min(t.len()).max(hi))
            })
            .collect();
        let primary = sels[0];
        sels.sort();
        sels.dedup();
        // 入れる位置（c なら選択を消してから）。後ろから処理して、前の位置がずれないようにする
        let mut points: Vec<(usize, bool)> = Vec::new();
        let mut removed = Vec::new();
        for &(a, b) in sels.iter().rev() {
            let at = match c {
                'i' => a,
                'a' => b,
                _ => {
                    removed.push(t[a..b].to_string());
                    t.replace_range(a..b, "");
                    fx.changed |= b > a;
                    // 後ろの位置を消した分だけ前へ
                    for (p, _) in &mut points {
                        *p -= b - a;
                    }
                    a
                }
            };
            points.push((at, (a, b) == primary));
        }
        if c == 'c' {
            removed.reverse();
            self.multi_yank = removed.clone();
            let joined = removed.join("\n");
            self.register = Register {
                text: joined.clone(),
                linewise: false,
                block: false,
            };
            fx.yank = Some(joined);
        }
        let start = points
            .iter()
            .find(|(_, p)| *p)
            .map_or(points[0].0, |(at, _)| *at);
        self.multi_insert = points
            .iter()
            .filter(|(_, p)| !p)
            .map(|(at, _)| *at)
            .collect();
        self.mode = Mode::Normal;
        *cursor = start;
        self.anchor = start;
        self.enter_insert(t, start);
    }

    /// 挿入を終えたとき: ほかの位置（`multi_insert`）にも、主の位置で入力した文字列を入れる
    pub(super) fn hx_finish_multi_insert(
        &mut self,
        record: Option<(Vec<Key>, usize, usize)>,
        t: &mut String,
        cursor: &mut usize,
        fx: &mut Effects,
    ) {
        let others = std::mem::take(&mut self.multi_insert);
        let Some((_, start, len)) = record else {
            return;
        };
        if others.is_empty() {
            return;
        }
        let grown = t.len().saturating_sub(len);
        let typed = t
            .get(start..start + grown)
            .filter(|_| *cursor == start + grown)
            .map(str::to_string);
        // 入力した位置（入力前の位置）。主の位置も含めて前から並べる
        let mut all: Vec<usize> = others.clone();
        all.push(start);
        all.sort();
        all.dedup();
        let Some(typed) = typed.filter(|s| !s.is_empty()) else {
            // 何も入れなかった: カーソルだけをそれぞれに残す
            self.extra = others
                .into_iter()
                .map(|p| {
                    let p = if p > start { p + grown } else { p };
                    (p, p)
                })
                .collect();
            return;
        };
        // 後ろの位置から入れる（前に入れると、後ろの位置がずれるので）
        let mut rest: Vec<usize> = others.iter().copied().filter(|&p| p != start).collect();
        rest.sort_unstable_by(|a, b| b.cmp(a));
        for p in rest {
            let at = if p > start { p + grown } else { p };
            t.insert_str(at, &typed);
        }
        fx.changed = true;
        // k 番目の位置の終わりは、元の位置 + (k + 1) 回分の入力
        let ends: Vec<usize> = all
            .iter()
            .enumerate()
            .map(|(k, &p)| p + (k + 1) * grown)
            .collect();
        let me = all.iter().position(|&p| p == start).unwrap_or(0);
        *cursor = ends[me];
        self.extra = ends
            .iter()
            .enumerate()
            .filter(|&(k, _)| k != me)
            .map(|(_, &e)| (e, e))
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `[` を起点、`|` を頭（カーソル）としたテキストにキーを送り、結果を同じ書き方で返す。
    /// 起点と頭が同じなら `|` だけを書く。
    fn hx(marked: &str, keys: &str) -> String {
        let mut vim = Vim {
            helix: true,
            ..Vim::default()
        };
        let mut cursor = marked.find('|').expect("cursor");
        let mut text = marked.replacen('|', "", 1);
        vim.anchor = cursor;
        let mut rest = keys;
        while !rest.is_empty() {
            let (key, len) = if rest.starts_with("<esc>") {
                (Key::Esc, 5)
            } else {
                let c = rest.chars().next().unwrap();
                (Key::Char(c), c.len_utf8())
            };
            rest = &rest[len..];
            if vim.mode == Mode::Insert && vim.cmdline.is_none() {
                if let Key::Char(c) = key {
                    text.insert(cursor, c);
                    cursor += c.len_utf8();
                    continue;
                }
            }
            vim.handle(&mut text, &mut cursor, key);
        }
        if vim.anchor == cursor || vim.mode == Mode::Insert {
            return format!("{}|{}", &text[..cursor], &text[cursor..]);
        }
        let mut out = text.clone();
        let (first, second) = if vim.anchor < cursor {
            ((cursor, '|'), (vim.anchor, '['))
        } else {
            ((vim.anchor, '['), (cursor, '|'))
        };
        out.insert(first.0, first.1);
        out.insert(second.0, second.1);
        out
    }

    #[test]
    fn select_then_act() {
        // w は次の単語の手前まで（後ろの空白を含む）を選ぶ
        assert_eq!(hx("|foo bar baz", "w"), "[foo| bar baz");
        assert_eq!(hx("|foo bar baz", "ww"), "foo [bar| baz");
        assert_eq!(hx("|foo bar baz", "wd"), "|bar baz");
        assert_eq!(hx("|foo bar baz", "e"), "[fo|o bar baz");
        assert_eq!(hx("foo ba|r", "b"), "foo |ba[r");
        // c は消して挿入モード
        assert_eq!(hx("|foo bar", "ecX<esc>"), "X| bar");
        // x は行全体、もう一度で次の行まで
        assert_eq!(hx("a|b\ncd\nef", "xd"), "|cd\nef");
        assert_eq!(hx("a|b\ncd\nef", "xxd"), "|ef");
        // % で全体、y と p
        assert_eq!(hx("|ab", "%y<esc>p"), "ab[a|b");
        // f で文字まで選ぶ、r で置き換え
        assert_eq!(hx("|hello world", "fo"), "[hell|o world");
        assert_eq!(hx("|hello world", "fod"), "| world");
        assert_eq!(hx("|abc def", "erx"), "[xx|x def");
        // ~ と `
        assert_eq!(hx("|Abc def", "e~"), "[aB|C def");
        // v で広げる
        assert_eq!(hx("|one two three", "vee"), "[one tw|o three");
        // ; で選択を畳む
        assert_eq!(hx("|one two", "w;"), "one| two");
        // i / a は選択の前 / 後ろに入る
        assert_eq!(hx("|ab cd", "eiX<esc>"), "X|ab cd");
        assert_eq!(hx("|ab cd", "eaX<esc>"), "abX| cd");
        // h j k l は選択を作らない
        assert_eq!(hx("|abc\ndef", "jl"), "abc\nd|ef");
        // 数値の前置
        assert_eq!(hx("|a b c d", "2w"), "[a b| c d");
    }

    /// キーを送って、本文と Vim を返す（`|` は最初のカーソル）
    fn hx_run(marked: &str, keys: &str) -> (String, usize, Vim) {
        let mut vim = Vim {
            helix: true,
            ..Vim::default()
        };
        let mut cursor = marked.find('|').expect("cursor");
        let mut text = marked.replacen('|', "", 1);
        vim.anchor = cursor;
        let mut rest = keys;
        while !rest.is_empty() {
            let (key, len) = if rest.starts_with("<esc>") {
                (Key::Esc, 5)
            } else if rest.starts_with("<cr>") {
                (Key::Enter, 4)
            } else {
                let c = rest.chars().next().unwrap();
                (Key::Char(c), c.len_utf8())
            };
            rest = &rest[len..];
            if vim.mode == Mode::Insert && vim.cmdline.is_none() {
                if let Key::Char(c) = key {
                    text.insert(cursor, c);
                    cursor += c.len_utf8();
                    continue;
                }
            }
            vim.handle(&mut text, &mut cursor, key);
        }
        (text, cursor, vim)
    }

    #[test]
    fn select_inside_with_regex_and_edit_everywhere() {
        // % で全体を選び、s で a を選ぶと3か所
        let (text, _, vim) = hx_run("|a1 a2 a3", "%sa<cr>");
        assert_eq!(vim.selection_count(), 3);
        assert_eq!(
            vim.extra_selections(&text)
                .iter()
                .map(|(r, _)| *r)
                .collect::<Vec<_>>(),
            [(3, 4), (6, 7)]
        );
        // それぞれを消す / 置き換える
        assert_eq!(hx_run("|a1 a2 a3", "%sa<cr>d").0, "1 2 3");
        assert_eq!(hx_run("|a1 a2 a3", "%sa<cr>rb").0, "b1 b2 b3");
        // c は、主の選択で打った文字列をほかにも入れる
        assert_eq!(hx_run("|a1 a2 a3", "%sa<cr>cxy<esc>").0, "xy1 xy2 xy3");
        // i と a
        assert_eq!(hx_run("|a1 a2", "%sa<cr>i(<esc>").0, "(a1 (a2");
        assert_eq!(hx_run("|a1 a2", "%s\\d<cr>a)<esc>").0, "a1) a2)");
        // , で主の選択だけに戻る
        let (_, _, vim) = hx_run("|a1 a2 a3", "%sa<cr>,");
        assert_eq!(vim.selection_count(), 1);
        // 見つからなければ選択は変えない
        let (_, _, vim) = hx_run("|a1 a2", "%sz<cr>");
        assert_eq!(vim.selection_count(), 1);
        // 移動もそれぞれの選択で
        assert_eq!(hx_run("|ab ab", "%sa<cr>ld").0, "a a");
        // ヤンクして貼ると、それぞれの選択に、それぞれの文字列を貼る
        assert_eq!(hx_run("|a1 b2", "%s\\w\\d<cr>y<esc>p").0, "a1a1 b2b2");
    }

    #[test]
    fn copy_selection_below() {
        let (text, _, vim) = hx_run("a|bc\ndef\nghi", "CC");
        assert_eq!(vim.selection_count(), 3);
        // 同じ列の文字にカーソル
        assert_eq!(
            vim.extra_selections(&text)
                .iter()
                .map(|(_, h)| *h)
                .collect::<Vec<_>>(),
            [5, 9]
        );
        assert_eq!(hx_run("a|bc\ndef\nghi", "CCd").0, "ac\ndf\ngi");
        // 最後の行より下には作らない
        let (_, _, vim) = hx_run("a\n|b", "C");
        assert_eq!(vim.selection_count(), 1);
    }

    #[test]
    fn match_text_objects() {
        assert_eq!(hx("f(a, |b)", "mi("), "f([a, |b)");
        assert_eq!(hx("f(a, |b)", "ma("), "f[(a, b|)");
        assert_eq!(hx("say \"hi |there\"", "mi\"d"), "say \"|\"");
        assert_eq!(hx("foo b|ar baz", "miw"), "foo [ba|r baz");
        assert_eq!(hx("|(a [b] c)", "mm"), "(a [b] c|)");
    }
}
