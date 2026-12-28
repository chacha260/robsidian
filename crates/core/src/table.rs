//! Markdown の表の編集。
//!
//! どれも「本文とカーソル位置 → 置き換え」の関数で、画面なしで動く。セルの移動と行の操作は、
//! 触る行のほかを書き換えない。列の操作と桁そろえだけが、表全体を組み直す。

use crate::block::verbatim_end;
use crate::parse::frontmatter_end;
use std::ops::Range;
use unicode_width::UnicodeWidthStr;

/// 本文の `range` を `insert` で置き換え、置き換え後の本文で `select` を選択状態にする。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub insert: String,
    pub select: Range<usize>,
}

impl Edit {
    pub fn apply(&self, text: &mut String) {
        text.replace_range(self.range.clone(), &self.insert);
    }

    /// 本文は変えず、カーソルだけを動かす
    fn cursor(at: usize) -> Self {
        Self {
            range: at..at,
            insert: String::new(),
            select: at..at,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    /// 右のセル（行の終わりなら次の行の先頭、表の終わりなら行を足す）
    Next,
    Prev,
    /// 下のセル（表の終わりなら行を足す。空の行なら消して表を抜ける）
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    RowAbove,
    RowBelow,
    RowUp,
    RowDown,
    RowDelete,
    ColumnBefore,
    ColumnAfter,
    ColumnLeft,
    ColumnRight,
    ColumnDelete,
    AlignLeft,
    AlignCenter,
    AlignRight,
    Format,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Align {
    None,
    Left,
    Center,
    Right,
}

struct Row {
    /// 行のバイト範囲（改行を除く）
    line: Range<usize>,
    /// 区切りの `|` の間（空白を含む）
    cells: Vec<Range<usize>>,
}

struct Table {
    /// 見出し行, 区切り行, 中身の行…
    rows: Vec<Row>,
    /// 行頭の空白と引用の記号（`> `）
    prefix: String,
    /// カーソルのあるセル
    row: usize,
    col: usize,
}

/// 行頭の空白と引用の記号の長さ
fn prefix_len(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t', '>']).len()
}

fn is_row(line: &str) -> bool {
    line[prefix_len(line)..].starts_with('|')
}

/// 表の2行目（`|---|:--:|`）か
fn is_separator(line: &str) -> bool {
    let t = line[prefix_len(line)..].trim_end();
    t.starts_with('|')
        && t.contains('-')
        && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

/// プロパティ（frontmatter）の次の行の番号
fn body_line(text: &str) -> usize {
    let end = frontmatter_end(text).unwrap_or(0);
    text[..end].matches('\n').count()
}

/// 行を `|` で区切る（`\|` は区切りではない）。`start` は行の先頭のバイト位置
fn split(line: &str, start: usize) -> Row {
    let mut bars = Vec::new();
    let mut escaped = false;
    for (i, c) in line.char_indices().skip_while(|&(_, c)| c != '|') {
        if c == '|' && !escaped {
            bars.push(i);
        }
        escaped = c == '\\' && !escaped;
    }
    let mut cells: Vec<Range<usize>> = bars
        .windows(2)
        .map(|w| start + w[0] + 1..start + w[1])
        .collect();
    let last = bars.last().map_or(0, |i| i + 1);
    if cells.is_empty() || !line[last..].trim().is_empty() {
        cells.push(start + last..start + line.len());
    }
    Row {
        line: start..start + line.len(),
        cells,
    }
}

/// セルの中で、カーソルを置く位置（中身の終わり。空なら空白を1つ空けた所）
fn caret(text: &str, cell: &Range<usize>) -> usize {
    let raw = &text[cell.clone()];
    if raw.trim().is_empty() {
        cell.start + raw.chars().next().map_or(0, char::len_utf8)
    } else {
        cell.start + raw.trim_end().len()
    }
}

/// `pos` のある表。コードブロックと数式の中や、区切り行の無いものは表ではない
fn find(text: &str, pos: usize) -> Option<Table> {
    let line_start = text[..pos].rfind('\n').map_or(0, |i| i + 1);
    // ほとんどの行は表ではないので、先にここで帰る
    if !is_row(text[line_start..].lines().next().unwrap_or("")) {
        return None;
    }
    let mut starts = Vec::new();
    let mut lines = Vec::new();
    let mut at = 0;
    for raw in text.split_inclusive('\n') {
        starts.push(at);
        lines.push(raw.trim_end_matches(['\n', '\r']));
        at += raw.len();
    }
    let here = starts.partition_point(|&s| s <= pos) - 1;
    let mut first = here;
    while first > 0 && is_row(lines[first - 1]) {
        first -= 1;
    }
    // 区切り行が2行目に来る所から、表が始まる
    let first = (first..=here).find(|&i| lines.get(i + 1).is_some_and(|l| is_separator(l)))?;
    let mut n = body_line(text);
    while n <= here {
        n = match verbatim_end(&lines, n) {
            Some(end) if end >= first => return None,
            Some(end) => end + 1,
            None => n + 1,
        };
    }
    if n > here + 1 {
        return None;
    }
    let rows: Vec<Row> = (first..lines.len())
        .take_while(|&i| is_row(lines[i]))
        .map(|i| split(lines[i], starts[i]))
        .collect();
    let row = here - first;
    let col = rows[row]
        .cells
        .iter()
        .rposition(|c| c.start <= pos)
        .unwrap_or(0);
    Some(Table {
        prefix: lines[first][..prefix_len(lines[first])].to_string(),
        rows,
        row,
        col,
    })
}

/// `line` バイト目から始まる表の行の、`col` 番目のセルでカーソルを置く位置
pub fn cell(text: &str, line: usize, col: usize) -> usize {
    let row = split(text[line..].lines().next().unwrap_or(""), line);
    caret(text, &row.cells[col.min(row.cells.len() - 1)])
}

/// `pos` が表の中か
pub fn contains(text: &str, pos: usize) -> bool {
    find(text, pos).is_some()
}

/// `col` 列の、いちばん広いセルの幅（`except` 行目は除く）
fn width(text: &str, table: &Table, col: usize, except: usize) -> usize {
    let rows = table.rows.iter().enumerate().filter(|(i, _)| *i != except);
    rows.filter_map(|(_, r)| r.cells.get(col))
        .map(|c| text[c.clone()].width())
        .max()
        .unwrap_or(0)
}

/// 空の行（列の数と幅は、見出しの行と表にそろえる）
fn blank_row(text: &str, table: &Table) -> String {
    let mut line = format!("{}|", table.prefix);
    for col in 0..table.rows[0].cells.len() {
        line.push_str(&" ".repeat(width(text, table, col, usize::MAX).max(3)));
        line.push('|');
    }
    line
}

/// 空白で埋めたセルに打つと、打った分だけ幅がはみ出す。その余った空白の範囲
fn surplus(text: &str, table: &Table) -> Option<Range<usize>> {
    let cell = table.rows[table.row].cells.get(table.col)?;
    let raw = &text[cell.clone()];
    let body = raw.trim_end_matches(' ');
    let spaces = raw.len() - body.len();
    let want = width(text, table, table.col, table.row).max(body.width() + 1);
    let extra = raw.width().saturating_sub(want).min(spaces);
    (extra > 0 && table.row != 1).then(|| cell.end - extra..cell.end)
}

/// `row` 行目の後ろに空の行を足し、その `col` 番目のセルへ移る
fn add_row(text: &str, table: &Table, row: usize, col: usize) -> Edit {
    let at = table.rows[row].line.end;
    let line = blank_row(text, table);
    let cells = split(&line, at + 1).cells;
    let caret = cells[col.min(cells.len() - 1)].start + 1;
    Edit {
        range: at..at,
        insert: format!("\n{line}"),
        select: caret..caret,
    }
}

/// Tab / Shift+Tab / Enter での移動。表の外（行頭の `|` より前を含む）なら None
pub fn navigate(text: &str, sel: Range<usize>, to: Move) -> Option<Edit> {
    if text[sel.clone()].contains('\n') {
        return None;
    }
    let pos = sel.end;
    let table = find(text, pos)?;
    let Some(cut) = surplus(text, &table) else {
        return step(text, pos, &table, to);
    };
    // 余った空白を詰めた本文で動き、2つの変更を1つにまとめる
    let mut tidy = text.to_string();
    tidy.replace_range(cut.clone(), "");
    let pos = if pos >= cut.end {
        pos - cut.len()
    } else {
        pos.min(cut.start)
    };
    let edit = step(&tidy, pos, &find(&tidy, pos)?, to)?;
    let start = edit.range.start.min(cut.start);
    let end = edit.range.end.max(cut.start);
    let insert = [
        &tidy[start..edit.range.start],
        &edit.insert,
        &tidy[edit.range.end..end],
    ]
    .concat();
    Some(Edit {
        range: start..end + cut.len(),
        insert,
        select: edit.select,
    })
}

fn step(text: &str, pos: usize, table: &Table, to: Move) -> Option<Edit> {
    let here = &table.rows[table.row];
    // 行の先頭での Enter は、表の前に行を空けるためのもの
    if to == Move::Down && pos <= here.line.start + table.prefix.len() {
        return None;
    }
    let last = table.rows.len() - 1;
    let go = |row: usize, col: usize| {
        let cells = &table.rows[row].cells;
        Edit::cursor(caret(text, &cells[col.min(cells.len() - 1)]))
    };
    // 区切り行には止まらない
    let below = if table.row == 0 { 2 } else { table.row + 1 };
    Some(match to {
        Move::Next if table.row != 1 && table.col + 1 < here.cells.len() => {
            go(table.row, table.col + 1)
        }
        Move::Next if below <= last => go(below, 0),
        Move::Next => add_row(text, table, last, 0),
        Move::Prev if table.row != 1 && table.col > 0 => go(table.row, table.col - 1),
        Move::Prev => match table.row {
            0 => go(0, 0),
            1 | 2 => go(0, usize::MAX),
            row => go(row - 1, usize::MAX),
        },
        Move::Down if below <= last => go(below, table.col),
        Move::Down
            if table.row >= 2 && here.cells.iter().all(|c| text[c.clone()].trim().is_empty()) =>
        {
            // 空の行での Enter: 行を消して表を抜ける。続けて書いた文が表の行にならないよう、
            // 空行を1つ挟む
            let start = here.line.start;
            let quote = table.prefix.trim_end();
            let insert = format!("{quote}\n{}", table.prefix);
            let caret = start + insert.len();
            Edit {
                range: start..here.line.end,
                insert,
                select: caret..caret,
            }
        }
        Move::Down => {
            // 行の `|` をすべて打ち終えた後なら、次の行は先頭のセルから書く
            let typed = table.row == 1 || pos > here.cells.last().map_or(0, |c| c.end);
            add_row(text, table, last, if typed { 0 } else { table.col })
        }
    })
}

/// 表の中身を取り出したもの（列の操作で、表全体を組み直すため）
struct Grid {
    /// 見出し行と中身の行（区切り行は除く）。どの行も同じ列数
    rows: Vec<Vec<String>>,
    aligns: Vec<Align>,
}

impl Grid {
    fn read(text: &str, table: &Table) -> Self {
        let columns = table.rows.iter().map(|r| r.cells.len()).max().unwrap_or(1);
        let read = |r: &Row| -> Vec<String> {
            let cells = r.cells.iter().map(|c| text[c.clone()].trim().to_string());
            let mut cells: Vec<String> = cells.collect();
            cells.resize(columns, String::new());
            cells
        };
        let aligns = read(&table.rows[1])
            .iter()
            .map(|c| match (c.starts_with(':'), c.ends_with(':')) {
                (true, true) if c.len() > 1 => Align::Center,
                (true, _) => Align::Left,
                (_, true) => Align::Right,
                _ => Align::None,
            })
            .collect();
        let rows = table.rows.iter().enumerate().filter(|(i, _)| *i != 1);
        Self {
            rows: rows.map(|(_, r)| read(r)).collect(),
            aligns,
        }
    }

    /// 列の幅をそろえた表にする。`at`（行, 列）のセルの、カーソルを置く位置も返す
    fn render(&self, prefix: &str, at: (usize, usize)) -> (String, usize) {
        let widths: Vec<usize> = (0..self.aligns.len())
            .map(|c| {
                let cells = self.rows.iter().map(|r| r[c].width());
                cells.max().unwrap_or(0).max(3)
            })
            .collect();
        let mut out = String::new();
        let mut caret = 0;
        for (r, row) in self.rows.iter().enumerate() {
            if r > 0 {
                out.push('\n');
            }
            out.push_str(prefix);
            out.push('|');
            for (c, cell) in row.iter().enumerate() {
                let space = widths[c] - cell.width();
                let left = match self.aligns[c] {
                    Align::Right if !cell.is_empty() => space,
                    Align::Center if !cell.is_empty() => space / 2,
                    _ => 0,
                };
                out.push_str(&" ".repeat(left + 1));
                out.push_str(cell);
                if (r, c) == at {
                    caret = out.len();
                }
                out.push_str(&" ".repeat(space - left + 1));
                out.push('|');
            }
            if r == 0 {
                out.push('\n');
                out.push_str(prefix);
                out.push('|');
                for (align, width) in self.aligns.iter().zip(&widths) {
                    let (a, b) = match align {
                        Align::None => ('-', '-'),
                        Align::Left => (':', '-'),
                        Align::Center => (':', ':'),
                        Align::Right => ('-', ':'),
                    };
                    out.push_str(&format!(" {a}{}{b} |", "-".repeat(width - 2)));
                }
            }
        }
        (out, caret)
    }
}

/// 行と列の操作。表の外なら None、できない操作（見出しの行を消すなど）なら Err
pub fn apply(text: &str, pos: usize, op: Op) -> Option<Result<Edit, &'static str>> {
    let table = find(text, pos)?;
    Some(run(text, &table, op))
}

fn run(text: &str, table: &Table, op: Op) -> Result<Edit, &'static str> {
    let (row, col) = (table.row, table.col);
    let last = table.rows.len() - 1;
    match op {
        Op::RowBelow => return Ok(add_row(text, table, row.max(1), col)),
        Op::RowAbove if row < 2 => return Err("見出しの行の上には足せません"),
        Op::RowAbove => return Ok(add_row(text, table, row - 1, col)),
        Op::RowDelete | Op::RowUp | Op::RowDown if row < 2 => {
            return Err("見出しの行は、動かしたり消したりできません");
        }
        Op::RowDelete => {
            // 前の行の改行ごと消す（前には必ず区切り行がある）
            let end = table.rows[row].line.end;
            let from = table.rows[row - 1].line.end;
            let to = if row < last {
                let cells = &table.rows[row + 1].cells;
                caret(text, &cells[col.min(cells.len() - 1)]) - (end - from)
            } else {
                let near = if row == 2 { 0 } else { row - 1 };
                let cells = &table.rows[near].cells;
                caret(text, &cells[col.min(cells.len() - 1)])
            };
            return Ok(Edit {
                range: from..end,
                insert: String::new(),
                select: to..to,
            });
        }
        Op::RowUp if row == 2 => return Err("これより上には動かせません"),
        Op::RowDown if row == last => return Err("これより下には動かせません"),
        Op::RowUp | Op::RowDown => {
            let up = op == Op::RowUp;
            let (a, b) = if up { (row - 1, row) } else { (row, row + 1) };
            let (a, b) = (&table.rows[a].line, &table.rows[b].line);
            let between = &text[a.end..b.start];
            let here = &table.rows[row];
            let offset = caret(text, &here.cells[col]) - here.line.start;
            let start = if up {
                a.start
            } else {
                a.start + b.len() + between.len()
            };
            return Ok(Edit {
                range: a.start..b.end,
                insert: format!("{}{between}{}", &text[b.clone()], &text[a.clone()]),
                select: start + offset..start + offset,
            });
        }
        _ => {}
    }

    let mut grid = Grid::read(text, table);
    let columns = grid.aligns.len();
    let swap = |grid: &mut Grid, a: usize, b: usize| {
        grid.aligns.swap(a, b);
        grid.rows.iter_mut().for_each(|r| r.swap(a, b));
    };
    let mut to = col;
    match op {
        Op::ColumnBefore | Op::ColumnAfter => {
            to = if op == Op::ColumnAfter { col + 1 } else { col };
            grid.aligns.insert(to, Align::None);
            for r in &mut grid.rows {
                r.insert(to, String::new());
            }
        }
        Op::ColumnLeft if col == 0 => return Err("これより左には動かせません"),
        Op::ColumnRight if col + 1 == columns => return Err("これより右には動かせません"),
        Op::ColumnLeft => {
            to = col - 1;
            swap(&mut grid, col, to);
        }
        Op::ColumnRight => {
            to = col + 1;
            swap(&mut grid, col, to);
        }
        Op::ColumnDelete if columns == 1 => return Err("最後の列は消せません"),
        Op::ColumnDelete => {
            grid.aligns.remove(col);
            for r in &mut grid.rows {
                r.remove(col);
            }
            to = col.min(columns - 2);
        }
        Op::AlignLeft | Op::AlignCenter | Op::AlignRight => {
            let want = match op {
                Op::AlignLeft => Align::Left,
                Op::AlignCenter => Align::Center,
                _ => Align::Right,
            };
            // もう一度選んだら、指定を外す
            let old = grid.aligns[col];
            grid.aligns[col] = if old == want { Align::None } else { want };
        }
        _ => {}
    }
    let range = table.rows[0].line.start..table.rows[last].line.end;
    let (insert, caret) = grid.render(&table.prefix, (row.saturating_sub(1), to));
    let caret = range.start + caret;
    // 行末の改行の形（CRLF）は、もとの表に合わせる
    let crlf = text[range.clone()].contains("\r\n");
    let (insert, caret) = if crlf {
        let before = insert[..caret - range.start].matches('\n').count();
        (insert.replace('\n', "\r\n"), caret + before)
    } else {
        (insert, caret)
    };
    Ok(Edit {
        range,
        insert,
        select: caret..caret,
    })
}

/// 表をひとまとまりのブロックとして `sel` に入れる（前後の文とは空行で分ける）。
/// `caret` は表の中でのカーソルの位置
fn place(text: &str, sel: Range<usize>, table: &str, caret: Option<usize>) -> Edit {
    let (before, after) = (&text[..sel.start], &text[sel.end..]);
    let lead = if before.trim_end_matches([' ', '\t']).is_empty() || before.ends_with("\n\n") {
        ""
    } else if before.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    let tail = if after.starts_with("\n\n") {
        ""
    } else if after.starts_with('\n') || after.is_empty() {
        "\n"
    } else {
        "\n\n"
    };
    let caret = sel.start + lead.len() + caret.unwrap_or(table.len());
    Edit {
        range: sel,
        insert: format!("{lead}{table}{tail}"),
        select: caret..caret,
    }
}

/// `rows` 行（見出しを除く）`columns` 列の空の表を入れる
pub fn insert(text: &str, sel: Range<usize>, rows: usize, columns: usize) -> Edit {
    let columns = columns.max(1);
    let grid = Grid {
        rows: vec![vec![String::new(); columns]; rows + 1],
        aligns: vec![Align::None; columns],
    };
    let (table, caret) = grid.render("", (0, 0));
    place(text, sel, &table, Some(caret))
}

/// 表計算ソフトからの貼り付け（タブ区切り）を、行と列に分ける。`"…"` の中の改行とタブは中身
fn read_tsv(tsv: &str) -> Vec<Vec<String>> {
    let mut rows = vec![vec![String::new()]];
    let mut chars = tsv.trim_end_matches(['\n', '\r']).chars().peekable();
    let mut quoted = false;
    let mut start = true;
    while let Some(c) = chars.next() {
        let cell = rows.last_mut().and_then(|r| r.last_mut()).expect("set");
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if start => quoted = true,
            '\r' => {}
            '\t' if !quoted => rows.last_mut().expect("set").push(String::new()),
            '\n' if !quoted => rows.push(vec![String::new()]),
            c => cell.push(c),
        }
        start = !quoted && matches!(c, '\t' | '\n');
    }
    if quoted {
        // 引用符が閉じていない: 引用符はただの文字だった
        return tsv
            .trim_end_matches(['\n', '\r'])
            .lines()
            .map(|l| l.split('\t').map(str::to_string).collect())
            .collect();
    }
    rows
}

/// タブ区切りの文を貼り付けたら、表にする。2行以上あり、どの行も同じ数の列のときだけ
/// （字下げしたコードなどを表にしないように）
pub fn paste_tsv(text: &str, sel: Range<usize>, pasted: &str) -> Option<Edit> {
    if !pasted.contains('\t') || !pasted.contains('\n') {
        return None;
    }
    let rows = read_tsv(pasted);
    let columns = rows[0].len();
    let blank = |r: &Vec<String>| r[0].trim().is_empty();
    if rows.len() < 2
        || columns < 2
        || rows.iter().any(|r| r.len() != columns)
        || rows.iter().all(blank)
        || !plain_at(text, sel.start)
    {
        return None;
    }
    let cell = |c: &String| c.trim().replace('|', "\\|").replace('\n', "<br>");
    let grid = Grid {
        rows: rows.iter().map(|r| r.iter().map(cell).collect()).collect(),
        aligns: vec![Align::None; columns],
    };
    let (table, _) = grid.render("", (0, 0));
    Some(place(text, sel, &table, None))
}

/// 行と列（長さをそろえたもの）から表を作る。最初の行が見出し
pub fn from_rows(rows: Vec<Vec<String>>) -> String {
    let columns = rows.first().map_or(0, Vec::len);
    let grid = Grid {
        rows,
        aligns: vec![Align::None; columns],
    };
    let (table, _) = grid.render("", (0, 0));
    table.trim_end().to_string()
}

/// `pos` が、表を置ける所か（コードブロック・数式・プロパティ・ほかの表・引用の中ではない）
fn plain_at(text: &str, pos: usize) -> bool {
    let line = line_at(text, pos);
    !is_row(line) && !line.trim_start().starts_with('>') && !verbatim_at(text, pos)
}

fn line_at(text: &str, pos: usize) -> &str {
    let start = text[..pos].rfind('\n').map_or(0, |i| i + 1);
    text[start..].lines().next().unwrap_or("")
}

/// `pos` が表の行の中か
pub fn row_at(text: &str, pos: usize) -> bool {
    is_row(line_at(text, pos))
}

/// `pos` が、Markdown として読まれない所（コードブロック・数式・プロパティ）の中か
pub fn verbatim_at(text: &str, pos: usize) -> bool {
    let lines: Vec<&str> = text
        .split_inclusive('\n')
        .map(|l| l.trim_end_matches(['\n', '\r']))
        .collect();
    let here = text[..pos].matches('\n').count();
    let mut n = body_line(text);
    while n < here {
        n = verbatim_end(&lines, n).map_or(n + 1, |end| end + 1);
    }
    n != here
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `‸` をカーソルとして書いた文で試す
    fn at(marked: &str) -> (String, usize) {
        (marked.replace('‸', ""), marked.find('‸').expect("cursor"))
    }

    fn show(text: &str, edit: &Edit) -> String {
        let mut out = text.to_string();
        edit.apply(&mut out);
        out.insert(edit.select.end, '‸');
        out
    }

    fn go(marked: &str, to: Move) -> Option<String> {
        let (text, pos) = at(marked);
        navigate(&text, pos..pos, to).map(|e| show(&text, &e))
    }

    fn op(marked: &str, op: Op) -> String {
        let (text, pos) = at(marked);
        match apply(&text, pos, op).expect("in a table") {
            Ok(e) => show(&text, &e),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn tab_moves_between_cells() {
        let t = "文\n\n| a‸ | b |\n|---|---|\n| 1 | 2 |\n";
        let t = go(t, Move::Next).unwrap();
        assert_eq!(t, "文\n\n| a | b‸ |\n|---|---|\n| 1 | 2 |\n");
        let t = go(&t, Move::Next).unwrap();
        assert_eq!(t, "文\n\n| a | b |\n|---|---|\n| 1‸ | 2 |\n");
        assert_eq!(
            go(&t, Move::Prev).unwrap(),
            "文\n\n| a | b‸ |\n|---|---|\n| 1 | 2 |\n"
        );
        let t = go(&t, Move::Next).unwrap();
        let t = go(&t, Move::Next).unwrap();
        assert_eq!(t, "文\n\n| a | b |\n|---|---|\n| 1 | 2 |\n| ‸  |   |\n");
        // 先頭のセルでの Shift+Tab は動かない
        let t = "| a‸ |\n|---|";
        assert_eq!(go(t, Move::Prev).as_deref(), Some(t));
    }

    #[test]
    fn enter_goes_down_and_leaves_the_table() {
        let t = go("| a | b‸ |\n|---|---|\n| 1 | 2 |\n後", Move::Down).unwrap();
        assert_eq!(t, "| a | b |\n|---|---|\n| 1 | 2‸ |\n後");
        let t = go(&t, Move::Down).unwrap();
        assert_eq!(t, "| a | b |\n|---|---|\n| 1 | 2 |\n|   | ‸  |\n後");
        let t = go(&t, Move::Down).unwrap();
        assert_eq!(t, "| a | b |\n|---|---|\n| 1 | 2 |\n\n‸\n後");
        // 区切り行を打ち終えたら、最初の行ができる
        assert_eq!(
            go("| 名前 | b |\n|---|---|‸", Move::Down).unwrap(),
            "| 名前 | b |\n|---|---|\n| ‸     |   |"
        );
        assert_eq!(go("‸| a |\n|---|\n", Move::Down), None);
    }

    #[test]
    fn typed_cells_do_not_push_the_table_wider() {
        // 空のセル（空白3つ）に打つと、後ろに空白が余る
        let t = "| name | n |\n|---|---|\n| apple‸     |   |";
        let t = go(t, Move::Next).unwrap();
        assert_eq!(t, "| name | n |\n|---|---|\n| apple | ‸  |");
        let t = go(&t.replace('‸', "10‸"), Move::Next).unwrap();
        assert_eq!(
            t,
            "| name | n |\n|---|---|\n| apple | 10 |\n| ‸      |    |"
        );
        // そろえてある表の余白は、そのまま
        let t = "| a‸        | b |\n|----------|---|\n| 1        | 2 |";
        assert_eq!(
            go(t, Move::Down).unwrap(),
            t.replace('‸', "").replace("| 1 ", "| 1‸ ")
        );
    }

    #[test]
    fn only_tables_are_touched() {
        for t in [
            "```\n| a‸ |\n|---|\n```\n",
            "$$\n| a‸ |\n|---|\n$$\n",
            "| a‸ |\n",
            "文‸\n",
            "---\nx: 1\n---\n| a‸ |\n文",
        ] {
            assert_eq!(go(t, Move::Next), None, "{t}");
        }
        assert!(go("---\nx: 1\n---\n| a‸ |\n|---|\n", Move::Next).is_some());
        // 前にあるコードブロックは関係ない
        assert!(go("```\n| x |\n```\n| a‸ |\n|---|", Move::Next).is_some());
        // 区切り行のない `|` の行は、表の続きではない
        assert!(go("| x‸ |\n| a |\n|---|", Move::Next).is_none());
    }

    #[test]
    fn escaped_bars_and_missing_ends() {
        let t = go("| [[a\\|b]]‸ | c\n|---|---|\n", Move::Next).unwrap();
        assert_eq!(t, "| [[a\\|b]] | c‸\n|---|---|\n");
        let t = go("> | a‸ | b |\n> |---|---|\n", Move::Down).unwrap();
        assert_eq!(t, "> | a | b |\n> |---|---|\n> | ‸  |   |\n");
        assert_eq!(
            go(&t, Move::Down).unwrap(),
            "> | a | b |\n> |---|---|\n>\n> ‸\n"
        );
    }

    #[test]
    fn rows_change_without_touching_others() {
        let t = "|a|b|\n|-|-|\n|1|2‸|\n|3|4|\n";
        assert_eq!(
            op(t, Op::RowBelow),
            "|a|b|\n|-|-|\n|1|2|\n|   | ‸  |\n|3|4|\n"
        );
        assert_eq!(
            op(t, Op::RowAbove),
            "|a|b|\n|-|-|\n|   | ‸  |\n|1|2|\n|3|4|\n"
        );
        assert_eq!(op(t, Op::RowDown), "|a|b|\n|-|-|\n|3|4|\n|1|2‸|\n");
        assert_eq!(op(t, Op::RowDelete), "|a|b|\n|-|-|\n|3|4‸|\n");
        let last = "|a|b|\n|-|-|\n|1|2|\n|3‸|4|";
        assert_eq!(op(last, Op::RowUp), "|a|b|\n|-|-|\n|3‸|4|\n|1|2|");
        assert_eq!(op(last, Op::RowDelete), "|a|b|\n|-|-|\n|1‸|2|");
        assert_eq!(op("|a|\n|-|\n|1‸|", Op::RowDelete), "|a‸|\n|-|");
        assert!(op("|a‸|\n|-|\n|1|", Op::RowDelete).contains("見出し"));
        assert!(op(t, Op::RowUp).contains("上には"));
    }

    #[test]
    fn columns_are_aligned_with_wide_characters() {
        let t = "|名前|b|\n|:-|-:|\n|x‸|10|\n|りんご|2|";
        assert_eq!(
            op(t, Op::Format),
            "| 名前   |   b |\n| :----- | --: |\n| x‸      |  10 |\n| りんご |   2 |"
        );
        assert_eq!(
            op(t, Op::ColumnAfter),
            "| 名前   |     |   b |\n| :----- | --- | --: |\n| x      | ‸    |  10 |\n| りんご |     |   2 |"
        );
        assert_eq!(
            op(t, Op::ColumnRight),
            "|   b | 名前   |\n| --: | :----- |\n|  10 | x‸      |\n|   2 | りんご |"
        );
        assert_eq!(
            op(t, Op::ColumnDelete),
            "|   b |\n| --: |\n|  10‸ |\n|   2 |"
        );
        assert_eq!(
            op(t, Op::AlignCenter),
            "|  名前  |   b |\n| :----: | --: |\n|   x‸    |  10 |\n| りんご |   2 |"
        );
        // 同じ寄せをもう一度選ぶと、外れる
        assert!(op(t, Op::AlignLeft).contains("| ------ |"));
        assert!(op(t, Op::ColumnLeft).contains("左には"));
        // 列の足りない行は、空のセルで埋まる
        assert_eq!(
            op("| a | b |\r\n|---|---|\r\n| 1‸ |\r\n", Op::Format),
            "| a   | b   |\r\n| --- | --- |\r\n| 1‸   |     |\r\n"
        );
    }

    #[test]
    fn a_new_table_is_a_block_of_its_own() {
        let (text, pos) = at("前‸\n後");
        assert_eq!(
            show(&text, &insert(&text, pos..pos, 1, 2)),
            "前\n\n| ‸    |     |\n| --- | --- |\n|     |     |\n\n後"
        );
        assert_eq!(show("", &insert("", 0..0, 0, 1)), "| ‸    |\n| --- |\n");
    }

    #[test]
    fn spreadsheet_cells_become_a_table() {
        let paste = |marked: &str, tsv: &str| {
            let (text, pos) = at(marked);
            paste_tsv(&text, pos..pos, tsv).map(|e| show(&text, &e))
        };
        assert_eq!(
            paste("‸", "名前\t数\nりんご\t3\n").unwrap(),
            "| 名前   | 数  |\n| ------ | --- |\n| りんご | 3   |‸\n"
        );
        assert_eq!(
            paste("‸", "a\t\"1\n2\"\nb|c\t\"say \"\"x\"\"\"").unwrap(),
            "| a    | 1<br>2  |\n| ---- | ------- |\n| b\\|c | say \"x\" |‸\n"
        );
        // 引用符が閉じていないなら、ただの文字として読む
        assert!(paste("‸", "5\"\tb\n\"c\td").unwrap().contains("| \"c"));
        for (text, tsv) in [
            ("‸", "一行\tだけ"),
            ("‸", "fn main() {\n\tprintln!();\n}"),
            ("‸", "\ta\n\tb"),
            ("```\n‸\n```", "a\tb\nc\td"),
            ("| a‸ |\n|---|", "a\tb\nc\td"),
        ] {
            assert_eq!(paste(text, tsv), None, "{text} {tsv}");
        }
    }
}
