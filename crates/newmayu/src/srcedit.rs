//! `.mayu` の文字列を行単位で書き換える（doc/backlog.md feature-23。yamy に無い）。
//!
//! 画面からの編集は、手で書いた `.mayu` を壊さないよう、触る文の行だけを書き換える。
//! それ以外の行（コメント・空行・並び・改行コード）は 1 文字も変えない。OS には触れない。
//!
//! 行番号は 1 始まりで、文の先頭の行（[`crate::config::parser::Stmt::line`]）。
//! 文は、行末の `\` で次の行に続く。コメントは文の最後の行にだけ書ける（字句解析の決まり）。

use crate::config::lexer::code_span;

/// 画面から足した定義の塊の先頭に置くコメント行。この行より下に足していく。
pub const MARKER: &str = "# ---- newmayu: ここから下は画面で追加した定義 ----";

/// 行（改行を含む）に分ける。
fn split(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// 行から改行を除いたもの。
fn body(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

/// 行の改行（無ければ空）。
fn ending(line: &str) -> &str {
    &line[body(line).len()..]
}

/// ファイルの改行コード。最初の行のもの。改行が 1 つも無ければ CRLF。
fn eol(text: &str) -> &'static str {
    match text.find('\n') {
        Some(i) if i == 0 || text.as_bytes()[i - 1] != b'\r' => "\n",
        _ => "\r\n",
    }
}

/// 文の行の範囲（0 始まり。両端を含む）。
fn range(lines: &[&str], line: usize) -> Option<(usize, usize)> {
    let first = line.checked_sub(1)?;
    let mut last = first;
    while code_span(body(lines.get(last)?)).1 && last + 1 < lines.len() {
        last += 1;
    }
    Some((first, last))
}

/// 文の `=`（か `=>`）の位置。（行の添字, `=` の始まり, 終わり）。左辺に文字列は無いので最初の `=`。
fn equal_sign(lines: &[&str], (first, last): (usize, usize)) -> Option<(usize, usize, usize)> {
    for (i, line) in lines.iter().enumerate().take(last + 1).skip(first) {
        let code = &body(line)[..code_span(body(line)).0];
        if let Some(p) = code.find('=') {
            let end = if code[p + 1..].starts_with('>') {
                p + 2
            } else {
                p + 1
            };
            return Some((i, p, end));
        }
    }
    None
}

/// 文の先頭の語（小文字）。`key`・`def`・`if` など。
pub fn head(text: &str, line: usize) -> Option<String> {
    let lines = split(text);
    let first = body(lines.get(line.checked_sub(1)?)?);
    first
        .split_whitespace()
        .next()
        .map(|w| w.to_ascii_lowercase())
}

/// 文の左辺（`key` / `def` とその次の 1 語（`def subst` など）と、`=` の間）。
pub fn lhs(text: &str, line: usize) -> Option<String> {
    let lines = split(text);
    let r = range(&lines, line)?;
    let (at, start, _) = equal_sign(&lines, r)?;
    let mut parts = Vec::new();
    for (i, l) in lines.iter().enumerate().take(at + 1).skip(r.0) {
        let b = body(l);
        let code = &b[..code_span(b).0];
        parts.push(if i == at { &code[..start] } else { code });
    }
    let joined = parts.join(" ");
    let mut words = joined.split_whitespace();
    match words.next()?.to_ascii_lowercase().as_str() {
        "key" => {}
        "def" => {
            words.next()?;
        }
        _ => return None,
    }
    Some(words.collect::<Vec<_>>().join(" "))
}

/// 文の右辺（`=` の後。続きの行はつないで 1 行にする）。
pub fn rhs(text: &str, line: usize) -> Option<String> {
    let lines = split(text);
    let r = range(&lines, line)?;
    let (at, _, end) = equal_sign(&lines, r)?;
    let mut parts = Vec::new();
    for (i, l) in lines.iter().enumerate().take(r.1 + 1).skip(at) {
        let b = body(l);
        let code = &b[..code_span(b).0];
        parts.push(if i == at { &code[end..] } else { code }.trim());
    }
    Some(parts.join(" ").trim().to_string())
}

/// 文のコメント（`#` の後。前後の空白は除く）。無ければ空。
pub fn comment(text: &str, line: usize) -> String {
    let lines = split(text);
    let Some((_, last)) = range(&lines, line) else {
        return String::new();
    };
    let b = body(lines[last]);
    match b[code_span(b).0..].trim_start().strip_prefix('#') {
        Some(c) => c.trim().to_string(),
        None => String::new(),
    }
}

/// `key` 文の左辺を替える。`=` が文の最初の行に無い文と、`key` 以外の文は `None`。
pub fn set_lhs(text: &str, line: usize, new_lhs: &str) -> Option<String> {
    let lines = split(text);
    let r = range(&lines, line)?;
    let (at, start, _) = equal_sign(&lines, r)?;
    if at != r.0 {
        return None;
    }
    let whole = lines[r.0];
    let first = body(whole);
    let before = &first[..start];
    let indent = &before[..before.len() - before.trim_start().len()];
    let word = before.split_whitespace().next()?;
    if !word.eq_ignore_ascii_case("key") {
        return None;
    }
    let new_line = format!(
        "{indent}{word} {} {}{}",
        new_lhs.trim(),
        &first[start..],
        ending(whole)
    );
    Some(replace(&lines, (r.0, r.0), &new_line))
}

/// 文の右辺を `new_rhs` に替える。左辺・字下げ・コメントはそのまま。コメントの桁もなるべく保つ。
/// 続きの行のある文は 1 行にまとまる。`=` が先頭の行に無い文は扱わない（`None`）。
pub fn set_rhs(text: &str, line: usize, new_rhs: &str) -> Option<String> {
    let lines = split(text);
    let r = range(&lines, line)?;
    let (at, _, end) = equal_sign(&lines, r)?;
    if at != r.0 {
        return None;
    }
    let first = body(lines[r.0]);
    let last = body(lines[r.1]);
    let last_code = code_span(last).0;
    // コメント（`#` から後ろ）と、元のコメントの桁
    let tail = last[last_code..].trim_start();
    let mut new_line = format!("{} {}", &first[..end], new_rhs.trim());
    if !tail.is_empty() {
        let col = last[..last.len() - tail.len()].chars().count();
        let width = new_line.chars().count();
        let pad = if r.0 == r.1 && width < col {
            col - width
        } else {
            2
        };
        new_line.push_str(&" ".repeat(pad));
        new_line.push_str(tail);
    }
    new_line.push_str(ending(lines[r.1]));
    Some(replace(&lines, r, &new_line))
}

/// 文のコメントを `new_comment` に替える。空ならコメントを消す。
pub fn set_comment(text: &str, line: usize, new_comment: &str) -> Option<String> {
    let lines = split(text);
    let r = range(&lines, line)?;
    let last = body(lines[r.1]);
    let code = code_span(last).0;
    let tail = &last[code..];
    let new_comment = new_comment.trim();
    let mut new_line = match (tail.find('#'), new_comment.is_empty()) {
        (_, true) => last[..code].to_string(),
        (Some(p), false) => format!("{}{}# {new_comment}", &last[..code], &tail[..p]),
        (None, false) => format!("{}  # {new_comment}", &last[..code]),
    };
    new_line.push_str(ending(lines[r.1]));
    Some(replace(&lines, (r.1, r.1), &new_line))
}

/// 文を消す。
pub fn delete(text: &str, line: usize) -> Option<String> {
    let lines = split(text);
    let r = range(&lines, line)?;
    Some(replace(&lines, r, ""))
}

/// 文の後ろに 1 行足す。
pub fn insert_after(text: &str, line: usize, new_line: &str) -> Option<String> {
    let lines = split(text);
    let (_, last) = range(&lines, line)?;
    let mut out: String = lines[..=last].concat();
    if !out.ends_with('\n') {
        out.push_str(eol(text));
    }
    out.push_str(new_line);
    out.push_str(eol(text));
    out.push_str(&lines[last + 1..].concat());
    Some(out)
}

fn replace(lines: &[&str], (first, last): (usize, usize), with: &str) -> String {
    let mut out: String = lines[..first].concat();
    out.push_str(with);
    out.push_str(&lines[last + 1..].concat());
    out
}

/// [`MARKER`] の行があるか。
pub fn has_marker(text: &str) -> bool {
    text.lines().any(|l| l.trim() == MARKER)
}

/// ファイルの最後に行を足す。[`MARKER`] の行が無ければ、空行を 1 つ空けて先に置く。
pub fn append(text: &str, new_lines: &[String]) -> String {
    let nl = eol(text);
    let mut out = text.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(nl);
    }
    if !has_marker(text) {
        if out.lines().last().is_some_and(|l| !l.trim().is_empty()) {
            out.push_str(nl);
        }
        out.push_str(MARKER);
        out.push_str(nl);
    }
    for l in new_lines {
        out.push_str(l);
        out.push_str(nl);
    }
    out
}

// ---- 文字コード ----

/// ファイルの文字コード。書き戻すときに同じものを使う。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enc {
    Utf8,
    Utf8Bom,
    /// CP932。
    Sjis,
}

/// ファイルのバイト列を文字列にする。読み込み（`config::parser`）と同じ決まり:
/// UTF-8 として正しければ UTF-8、そうでなければ CP932。どちらでもなければ `None`。
pub fn decode(bytes: &[u8]) -> Option<(String, Enc)> {
    let (body, enc) = match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(b) => (b, Enc::Utf8Bom),
        None => (bytes, Enc::Utf8),
    };
    if let Ok(s) = std::str::from_utf8(body) {
        return Some((s.to_string(), enc));
    }
    let (s, had_errors) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(body);
    (!had_errors).then(|| (s.into_owned(), Enc::Sjis))
}

/// 文字列をファイルのバイト列にする。その文字コードで書けない文字があれば `None`。
pub fn encode(text: &str, enc: Enc) -> Option<Vec<u8>> {
    match enc {
        Enc::Utf8 => Some(text.as_bytes().to_vec()),
        Enc::Utf8Bom => Some([&[0xEF, 0xBB, 0xBF], text.as_bytes()].concat()),
        Enc::Sjis => {
            let (bytes, _, had_errors) = encoding_rs::SHIFT_JIS.encode(text);
            (!had_errors).then(|| bytes.into_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "keymap Sub\r\n key C-s   = C-f      # 検索\r\n key C-t = \\\r\n   A \\\r\n   B  # 二つ\r\nkey C-x => C-c\r\n";

    #[test]
    fn rhs_is_the_text_after_the_equal_sign() {
        assert_eq!(rhs(SRC, 2).as_deref(), Some("C-f"));
    }

    #[test]
    fn rhs_joins_continued_lines() {
        assert_eq!(rhs(SRC, 3).as_deref(), Some("A B"));
    }

    #[test]
    fn rhs_after_an_arrow() {
        assert_eq!(rhs(SRC, 6).as_deref(), Some("C-c"));
    }

    #[test]
    fn lhs_is_the_text_between_key_and_the_equal_sign() {
        assert_eq!(lhs(SRC, 2).as_deref(), Some("C-s"));
    }

    #[test]
    fn lhs_of_def_subst() {
        assert_eq!(lhs("def subst *A = *B", 1).as_deref(), Some("*A"));
    }

    #[test]
    fn lhs_of_a_one_line_if_is_not_read() {
        assert_eq!(lhs("if ( X ) key A = B", 1), None);
    }

    #[test]
    fn head_is_the_first_word_in_lower_case() {
        assert_eq!(head(" Key C-d = S-Delete", 1).as_deref(), Some("key"));
    }

    #[test]
    fn comment_is_the_text_after_the_hash() {
        assert_eq!(comment(SRC, 2), "検索");
        assert_eq!(comment(SRC, 3), "二つ");
        assert_eq!(comment(SRC, 6), "");
    }

    #[test]
    fn set_rhs_keeps_the_comment_column() {
        let out = set_rhs(SRC, 2, "F3").unwrap();
        assert_eq!(
            out,
            "keymap Sub\r\n key C-s   = F3       # 検索\r\n key C-t = \\\r\n   A \\\r\n   B  # 二つ\r\nkey C-x => C-c\r\n"
        );
    }

    #[test]
    fn set_lhs_replaces_only_the_keys_before_the_equal_sign() {
        let out = set_lhs(" key C-s = F3  # 検索\r\n", 1, "C-A-s").unwrap();
        assert_eq!(out, " key C-A-s = F3  # 検索\r\n");
    }

    #[test]
    fn set_lhs_keeps_the_following_lines_of_the_statement() {
        let out = set_lhs(" key C-t = \\\n   A B\n key C-x = C\n", 1, "C-k").unwrap();
        assert_eq!(out, " key C-k = \\\n   A B\n key C-x = C\n");
    }

    #[test]
    fn set_lhs_refuses_a_statement_that_is_not_key() {
        assert_eq!(set_lhs("def subst *A = *B\n", 1, "C"), None);
    }

    #[test]
    fn set_rhs_longer_than_the_comment_column_leaves_two_spaces() {
        let out = set_rhs(" key A = B # c\n", 1, "LAlt f p").unwrap();
        assert_eq!(out, " key A = LAlt f p  # c\n");
    }

    #[test]
    fn set_rhs_makes_a_continued_statement_one_line() {
        let out = set_rhs(SRC, 3, "C").unwrap();
        assert_eq!(
            out,
            "keymap Sub\r\n key C-s   = C-f      # 検索\r\n key C-t = C  # 二つ\r\nkey C-x => C-c\r\n"
        );
    }

    #[test]
    fn set_rhs_on_the_last_line_without_a_newline() {
        assert_eq!(set_rhs("key A = B", 1, "C").as_deref(), Some("key A = C"));
    }

    #[test]
    fn set_comment_replaces_the_comment() {
        let out = set_comment(" key A = B   # 古い\n", 1, "新しい").unwrap();
        assert_eq!(out, " key A = B   # 新しい\n");
    }

    #[test]
    fn set_comment_adds_a_comment() {
        let out = set_comment(" key A = B\n", 1, "説明").unwrap();
        assert_eq!(out, " key A = B  # 説明\n");
    }

    #[test]
    fn set_comment_with_an_empty_text_removes_the_comment() {
        let out = set_comment(" key A = B   # 古い\n", 1, "").unwrap();
        assert_eq!(out, " key A = B\n");
    }

    #[test]
    fn delete_removes_every_line_of_the_statement() {
        let out = delete(SRC, 3).unwrap();
        assert_eq!(
            out,
            "keymap Sub\r\n key C-s   = C-f      # 検索\r\nkey C-x => C-c\r\n"
        );
    }

    #[test]
    fn insert_after_puts_a_line_below_the_statement() {
        let out = insert_after(
            "include \"a.mayu\"\ninclude \"b.mayu\"\nkey A = B\n",
            2,
            "X",
        )
        .unwrap();
        assert_eq!(
            out,
            "include \"a.mayu\"\ninclude \"b.mayu\"\nX\nkey A = B\n"
        );
    }

    #[test]
    fn append_puts_the_marker_first() {
        let out = append(
            "key A = B\r\n",
            &["keymap Sub".to_string(), " key B = A".to_string()],
        );
        assert_eq!(
            out,
            format!("key A = B\r\n\r\n{MARKER}\r\nkeymap Sub\r\n key B = A\r\n")
        );
    }

    #[test]
    fn append_below_an_existing_marker_adds_only_the_lines() {
        let src = format!("key A = B\n\n{MARKER}\nkeymap Sub\n key B = A\n");
        let out = append(&src, &[" key H = A".to_string()]);
        assert_eq!(out, format!("{src} key H = A\n"));
    }

    #[test]
    fn append_to_a_file_without_a_last_newline() {
        let out = append("key A = B", &["x".to_string()]);
        assert_eq!(out, format!("key A = B\r\n\r\n{MARKER}\r\nx\r\n"));
    }

    #[test]
    fn sjis_survives_decode_and_encode() {
        // 「検索」の CP932
        let bytes = [b'#', 0x8C, 0x9F, 0x8D, 0xF5];
        let (text, enc) = decode(&bytes).unwrap();
        assert_eq!((text.as_str(), enc), ("#検索", Enc::Sjis));
        assert_eq!(encode(&text, enc).as_deref(), Some(&bytes[..]));
    }

    #[test]
    fn utf8_with_bom_keeps_the_bom() {
        let bytes = [0xEF, 0xBB, 0xBF, b'a'];
        let (text, enc) = decode(&bytes).unwrap();
        assert_eq!((text.as_str(), enc), ("a", Enc::Utf8Bom));
        assert_eq!(encode(&text, enc).as_deref(), Some(&bytes[..]));
    }

    #[test]
    fn a_character_outside_cp932_cannot_be_encoded() {
        assert_eq!(encode("😀", Enc::Sjis), None);
    }
}
