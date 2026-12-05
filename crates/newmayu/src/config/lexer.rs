//! `.mayu` の字句解析。yamy の `Parser::getLine` を写している。
//!
//! - 1 行 = 1 文。`#` 以降はコメント
//! - コメントの外で行の最後の文字が `\` なら次の行に続く（コメントの中の `\` と、
//!   前の `\` に名前の中へ取り込まれた `\`（行末の `\\`）では続かない）
//! - 記号・接頭辞（`=` `+=` `C-` `E0-` `*` `~` など）は最長一致で 1 トークン
//! - 文の先頭か `(` `,` の直後に `,` `)` が来たら、間に空の名前を入れる（空の引数）
//! - `"..."` `'...'` は文字列、`/.../` は正規表現
//! - それ以外は名前。名前に使える文字は英数字・非 ASCII・`-+/?_\`
//! - 名前が数値として読めれば数値（`0x3a` `45`）。読めた所までで区切る
//! - 大文字小文字は区別しない（比較は呼び元が `eq_ignore_ascii_case` で行う）

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    /// 名前（キー名・キーマップ名・キーワード）。引用符なし。
    Name(String),
    /// `"..."` `'...'`。
    Str(String),
    /// `/.../`。
    Regex(String),
    /// 数値。元の表記も残す（エラー表示用）。
    Number(i64, String),
    /// `=` `+=` `C-` `*` `(` `)` `,` など。表記そのまま（大文字に正規化）。
    Sym(&'static str),
    /// 関数の引数の `$名前`（`$Clipboard` など）。字句解析では作らず、引数を読むときに
    /// `$` と次の語をまとめて作る。
    Builtin(String),
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Token::Name(s) => write!(f, "{s}"),
            Token::Str(s) => write!(f, "\"{s}\""),
            Token::Regex(s) => write!(f, "/{s}/"),
            Token::Number(_, s) => write!(f, "{s}"),
            Token::Sym(s) => write!(f, "{s}"),
            Token::Builtin(s) => write!(f, "${s}"),
        }
    }
}

/// 1 文（継続行を結合したもの）。`line` は先頭行の行番号（1 始まり）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub line: usize,
    pub tokens: Vec<Token>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LexError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for LexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.line, self.message)
    }
}

/// 記号と接頭辞。長いものから試す（`=>` より先に `=` を取らないため）。
/// yamy の `prefixes[]` と同じ集合。
const SYMBOLS: &[&str] = &[
    "!!!", "MMAX-", "MMIN-", "MAX-", "MIN-", "=>", "&&", "||", "-=", "+=", "!!", "E0-", "E1-",
    "S-", "A-", "M-", "C-", "W-", "U-", "D-", "R-", "IL-", "IC-", "I-", "NL-", "CL-", "SL-", "KL-",
    "T-", "TS-", "M0-", "M1-", "M2-", "M3-", "M4-", "M5-", "M6-", "M7-", "M8-", "M9-", "L0-",
    "L1-", "L2-", "L3-", "L4-", "L5-", "L6-", "L7-", "L8-", "L9-", "=", ":", "$", "&", "!", "*",
    "~",
];

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || !c.is_ascii() || "-+/?_\\".contains(c)
}

/// ファイル全体を文の列にする。
pub fn tokenize(src: &str) -> Result<Vec<Line>, LexError> {
    let mut out = Vec::new();
    let mut lines = src.lines().enumerate();
    while let Some((idx, first)) = lines.next() {
        let start = idx + 1;
        let mut tokens = Vec::new();
        // yamy の `isTokenExist`。`(` か `,` の後に語が来たか。継続行をまたいで引き継ぐ
        let mut token_exist = false;
        let mut text = first;
        while tokenize_line(text, start, &mut tokens, &mut token_exist)? {
            match lines.next() {
                Some((_, next)) => text = next,
                None => break,
            }
        }
        if !tokens.is_empty() {
            out.push(Line {
                line: start,
                tokens,
            });
        }
    }
    Ok(out)
}

/// 1 行のうち、コメントと行末の継続の `\` を除いた部分の長さ（バイト）と、次の行に続くか。
/// 画面からの編集（[`crate::srcedit`]）が、行の中のコメントの位置を知るのに使う。
/// 字句として読めない行は、行の全部を返す。
pub fn code_span(text: &str) -> (usize, bool) {
    match scan_line(text, 0, &mut Vec::new(), &mut false) {
        Ok((more, end)) => (text[..end].trim_end().len(), more),
        Err(_) => (text.trim_end().len(), false),
    }
}

/// 1 行の字句を `tokens` に足す。次の行に続くなら `true`。
fn tokenize_line(
    text: &str,
    line: usize,
    tokens: &mut Vec<Token>,
    token_exist: &mut bool,
) -> Result<bool, LexError> {
    scan_line(text, line, tokens, token_exist).map(|(more, _)| more)
}

/// [`tokenize_line`] の本体。読み終えた位置（コメントか継続の `\` の手前。バイト）も返す。
fn scan_line(
    text: &str,
    line: usize,
    tokens: &mut Vec<Token>,
    token_exist: &mut bool,
) -> Result<(bool, usize), LexError> {
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        let Some(c) = rest.chars().next() else { break };
        if c == '#' {
            break;
        }
        if rest == "\\" {
            return Ok((true, text.len() - rest.len()));
        }

        // 空の引数：`(` か `,` の直後の `,` `)` の前に空の名前を入れる（`()` も空の引数 1 個）
        if c == ',' || c == '(' || c == ')' {
            if c != '(' && !*token_exist {
                tokens.push(Token::Name(String::new()));
            }
            *token_exist = c == ')';
            tokens.push(Token::Sym(match c {
                ',' => ",",
                '(' => "(",
                _ => ")",
            }));
            rest = &rest[1..];
            continue;
        }
        *token_exist = true;

        // 記号・接頭辞（大文字小文字を問わない）
        if let Some(sym) = SYMBOLS.iter().find(|s| starts_with_ignore_case(rest, s)) {
            // `-` を含む接頭辞は、直後に何が来ても接頭辞として扱う。
            // `C-` の後は必ずキー名か別の接頭辞が来るので区別は要らない。
            tokens.push(Token::Sym(sym));
            rest = &rest[sym.len()..];
            continue;
        }

        // 文字列・正規表現。正規表現は `/…/` か `\m@…@`（`\m` の次の 1 文字が囲む文字）
        let m_quote = rest
            .strip_prefix("\\m")
            .and_then(|after| after.chars().next());
        if c == '"' || c == '\'' || c == '/' || m_quote.is_some() {
            let is_regex = c == '/' || m_quote.is_some();
            let (c, body) = match m_quote {
                Some(q) => (q, &rest[2 + q.len_utf8()..]),
                None => (c, &rest[1..]),
            };
            let mut end = None;
            let mut chars = body.char_indices();
            while let Some((i, ch)) = chars.next() {
                if ch == '\\' {
                    chars.next();
                    continue;
                }
                if ch == c {
                    end = Some(i);
                    break;
                }
            }
            let Some(end) = end else {
                return Err(LexError {
                    line,
                    message: format!("閉じる {c} が無い"),
                });
            };
            let s = &body[..end];
            tokens.push(if is_regex {
                Token::Regex(unescape(s, Some(c), true))
            } else {
                Token::Str(unescape(s, Some(c), false))
            });
            rest = &body[end + c.len_utf8()..];
            continue;
        }

        // 名前または数値。`\` はその次の文字ごと名前に含める。行の最後の `\` は含めない（継続）
        let mut len = 0;
        let mut chars = rest.char_indices().peekable();
        while let Some((_, ch)) = chars.next() {
            if !is_name_char(ch) {
                break;
            }
            if ch == '\\' {
                if chars.peek().is_none() {
                    break;
                }
                chars.next();
            }
            len = chars.peek().map_or(rest.len(), |(j, _)| *j);
        }
        if len == 0 {
            return Err(LexError {
                line,
                message: format!("使えない文字 {c:?}"),
            });
        }
        let word = &rest[..len];
        if let Some((value, used)) = parse_number_prefix(word) {
            tokens.push(Token::Number(value, word[..used].to_string()));
            rest = &rest[used..];
        } else {
            tokens.push(Token::Name(unescape(word, None, false)));
            rest = &rest[len..];
        }
    }
    Ok((false, text.len() - rest.len()))
}

fn starts_with_ignore_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// C の `strtol(s, &end, 0)` と同じ読み方。先頭が数値なら (値, 消費した長さ)。
fn parse_number_prefix(s: &str) -> Option<(i64, usize)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut neg = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        neg = bytes[i] == b'-';
        i += 1;
    }
    let (radix, digits_start) = if bytes.len() > i + 1
        && bytes[i] == b'0'
        && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X')
        && bytes.get(i + 2).is_some_and(|b| b.is_ascii_hexdigit())
    {
        (16, i + 2)
    } else if bytes.len() > i && bytes[i] == b'0' {
        (8, i)
    } else {
        (10, i)
    };
    let mut end = digits_start;
    while end < bytes.len() && (bytes[end] as char).is_digit(radix) {
        end += 1;
    }
    if end == digits_start {
        return None;
    }
    let value = i64::from_str_radix(&s[digits_start..end], radix).ok()?;
    Some((if neg { -value } else { value }, end))
}

/// 文字列 `"…"` `'…'`、正規表現 `/…/` `\m@…@` の中身と、囲まない名前の `\` を読み替える
/// （yamy の `interpretMetaCharacters`）。`quote` は囲んだ文字（名前なら無い）。
/// yamy と同じく UTF-16 の単位で扱う。
/// `regex` は正規表現か。正規表現では `\1`…`\7` を 8 進にせず、そのまま残す
/// （前に一致した部分を指す書き方）。
///
/// - `\a \e \f \n \r \t \v` は制御文字、`\' \" \\` と `\囲んだ文字` はその文字
/// - `\cX` はコントロール文字（`\c[` は ESC）。X が当てはまらなければ何も出さず、X は普通に読む
/// - `\xXXXX` `\x{XXXX}` は 16 進、`\0XXX` `\1XXX`…`\7XXX` は 8 進の文字。0 なら何も出さない
/// - それ以外の `\X` は `\X` のまま（正規表現の `\.` `\(` `\d` はここ）
/// - 文字コード 0 ができたら、そこで文字列が終わる（yamy は C の文字列として返す）
fn unescape(s: &str, quote: Option<char>, regex: bool) -> String {
    const BACKSLASH: u16 = b'\\' as u16;
    let src: Vec<u16> = s.encode_utf16().collect();
    let mut out: Vec<u16> = Vec::with_capacity(src.len());
    // i 文字目が ASCII の文字ならその文字
    let ascii = |i: usize| -> Option<char> {
        src.get(i)
            .and_then(|u| u8::try_from(*u).ok())
            .map(char::from)
    };
    // i 文字目から基数 radix の数を読む。戻り値は (値, 読み終えた位置)。桁あふれは C の int と同じく回る
    let number = |mut i: usize, radix: u32| -> (i32, usize) {
        let mut n: i32 = 0;
        while let Some(d) = ascii(i).and_then(|c| c.to_digit(radix)) {
            n = n.wrapping_mul(radix as i32).wrapping_add(d as i32);
            i += 1;
        }
        (n, i)
    };
    let mut i = 0;
    while i < src.len() {
        if src[i] != BACKSLASH || i + 1 == src.len() {
            out.push(src[i]);
            i += 1;
            continue;
        }
        i += 1;
        let u = src[i];
        if quote.is_some_and(|q| u == q as u16) {
            out.push(u);
            i += 1;
            continue;
        }
        let simple = match ascii(i) {
            Some('a') => Some(0x07),
            Some('e') => Some(0x1b),
            Some('f') => Some(0x0c),
            Some('n') => Some(0x0a),
            Some('r') => Some(0x0d),
            Some('t') => Some(0x09),
            Some('v') => Some(0x0b),
            Some(c @ ('\'' | '"' | '\\')) => Some(c as u16),
            _ => None,
        };
        if let Some(code) = simple {
            out.push(code);
            i += 1;
            continue;
        }
        match ascii(i) {
            Some('c') => {
                i += 1;
                if let Some(code) = ascii(i).and_then(control_code) {
                    out.push(code);
                    i += 1;
                }
            }
            Some('x' | 'X') => {
                i += 1;
                let brace = ascii(i) == Some('{');
                if brace {
                    i += 1;
                }
                let (n, end) = number(i, 16);
                i = end;
                if brace && ascii(i) == Some('}') {
                    i += 1;
                }
                if n > 0 {
                    out.push(n as u16);
                }
            }
            Some(d @ '0'..='7') if !regex || d == '0' => {
                let (n, end) = number(i, 8);
                i = end;
                if n > 0 {
                    out.push(n as u16);
                }
            }
            _ => {
                out.push(BACKSLASH);
                out.push(u);
                i += 1;
            }
        }
    }
    if let Some(end) = out.iter().position(|u| *u == 0) {
        out.truncate(end);
    }
    String::from_utf16_lossy(&out)
}

/// `\cX` の X が表すコントロール文字（yamy の `ctrlchar` / `ctrlcode` の表）。
fn control_code(c: char) -> Option<u16> {
    match c {
        '@' => Some(0),
        'A'..='Z' => Some(c as u16 - 'A' as u16 + 1),
        'a'..='z' => Some(c as u16 - 'a' as u16 + 1),
        '[' => Some(27),
        '\\' => Some(28),
        ']' => Some(29),
        '^' => Some(30),
        '_' => Some(31),
        '?' => Some(127),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<Token> {
        let lines = tokenize(s).unwrap();
        assert_eq!(lines.len(), 1, "{lines:?}");
        lines.into_iter().next().unwrap().tokens
    }

    fn string(src: &str) -> String {
        match toks(src).as_slice() {
            [Token::Str(s)] => s.clone(),
            t => panic!("{t:?}"),
        }
    }

    #[test]
    fn string_escapes_make_control_characters() {
        assert_eq!(string(r#""\a\e\f\n\r\t\v""#), "\x07\x1b\x0c\n\r\t\x0b");
        assert_eq!(string(r#""\'\"\\""#), "'\"\\");
        // 囲んだ文字は `\` を付ければ書ける
        assert_eq!(string(r#"'a\'b\"c'"#), "a'b\"c");
    }

    #[test]
    fn string_escape_c_makes_a_control_character() {
        assert_eq!(string(r#""\cA\c[\c?\cz\c_""#), "\x01\x1b\x7f\x1a\x1f");
        // 当てはまらない文字なら何も出さず、その文字は普通に読む
        assert_eq!(string(r#""\c1""#), "1");
    }

    #[test]
    fn string_escape_x_is_a_hexadecimal_character() {
        assert_eq!(string(r#""\x41 \x{3042}\X3042z""#), "A ああz");
        // 桁が無ければ何も出さない
        assert_eq!(string(r#""\xZ""#), "Z");
        // UTF-16 の単位を 2 つ並べれば 1 文字になる
        assert_eq!(string(r#""\xD83D\xDE00""#), "😀");
    }

    #[test]
    fn string_escape_digit_is_an_octal_character() {
        assert_eq!(string(r#""\101\0102\0!""#), "AB!");
    }

    #[test]
    fn other_string_escapes_keep_the_backslash() {
        assert_eq!(string(r#""\q\.\P""#), "\\q\\.\\P");
    }

    #[test]
    fn a_string_ends_at_a_zero_character() {
        assert_eq!(string(r#""ab\c@cd""#), "ab");
    }

    #[test]
    fn code_span_stops_before_the_comment() {
        // ` key C-s = C-f   # 検索`
        assert_eq!(code_span(" key C-s = C-f   # 検索"), (14, false));
    }

    #[test]
    fn code_span_ignores_a_hash_inside_a_string() {
        assert_eq!(code_span("key A = &HelpMessage(\"#\", \"a\")"), (30, false));
    }

    #[test]
    fn code_span_reports_a_continued_line() {
        assert_eq!(code_span("key A = B \\"), (9, true));
    }

    #[test]
    fn code_span_of_a_comment_line_is_empty() {
        assert_eq!(code_span("  # コメント \\"), (0, false));
    }

    #[test]
    fn def_key_with_scan_code_and_comment() {
        assert_eq!(
            toks("def key HyphenMinus Hyphen Minus\t=    0x0c # -="),
            vec![
                Token::Name("def".into()),
                Token::Name("key".into()),
                Token::Name("HyphenMinus".into()),
                Token::Name("Hyphen".into()),
                Token::Name("Minus".into()),
                Token::Sym("="),
                Token::Number(0x0c, "0x0c".into()),
            ]
        );
    }

    #[test]
    fn prefixes_and_japanese_names() {
        assert_eq!(
            toks(" key *IC-C-Yen = $ToggleIME"),
            vec![
                Token::Name("key".into()),
                Token::Sym("*"),
                Token::Sym("IC-"),
                Token::Sym("C-"),
                Token::Name("Yen".into()),
                Token::Sym("="),
                Token::Sym("$"),
                Token::Name("ToggleIME".into()),
            ]
        );
        assert_eq!(
            toks("key *E0半角/全角 = *Esc"),
            vec![
                Token::Name("key".into()),
                Token::Sym("*"),
                // `E0半角/全角` は `E0-` 接頭辞ではなく、そういう名前のキー
                Token::Name("E0半角/全角".into()),
                Token::Sym("="),
                Token::Sym("*"),
                Token::Name("Esc".into()),
            ]
        );
    }

    #[test]
    fn function_with_arguments() {
        assert_eq!(
            toks("key C-S-Left = &WindowMove(-16, 0)"),
            vec![
                Token::Name("key".into()),
                Token::Sym("C-"),
                Token::Sym("S-"),
                Token::Name("Left".into()),
                Token::Sym("="),
                Token::Sym("&"),
                Token::Name("WindowMove".into()),
                Token::Sym("("),
                Token::Number(-16, "-16".into()),
                Token::Sym(","),
                Token::Number(0, "0".into()),
                Token::Sym(")"),
            ]
        );
    }

    #[test]
    fn empty_argument_becomes_empty_name() {
        let f = |args: Vec<Token>| {
            let mut v = vec![Token::Sym("&"), Token::Name("F".into()), Token::Sym("(")];
            v.extend(args);
            v.push(Token::Sym(")"));
            v
        };
        let empty = || Token::Name(String::new());
        assert_eq!(
            toks("&F(\"a\", )"),
            f(vec![Token::Str("a".into()), Token::Sym(","), empty()])
        );
        assert_eq!(toks("&F()"), f(vec![empty()]));
        assert_eq!(
            toks("&F(1,, 2)"),
            f(vec![
                Token::Number(1, "1".into()),
                Token::Sym(","),
                empty(),
                Token::Sym(","),
                Token::Number(2, "2".into()),
            ])
        );
        // 行継続をまたいでも同じ
        assert_eq!(
            toks("&F(\"a\", \\\n )"),
            f(vec![Token::Str("a".into()), Token::Sym(","), empty()])
        );
    }

    #[test]
    fn continuation_and_strings() {
        let lines = tokenize("def key Foo \\\n\t= E0-0x10 # c\n\ninclude \"109.mayu\"\n").unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].line, 1);
        assert_eq!(
            lines[0].tokens,
            vec![
                Token::Name("def".into()),
                Token::Name("key".into()),
                Token::Name("Foo".into()),
                Token::Sym("="),
                Token::Sym("E0-"),
                Token::Number(0x10, "0x10".into()),
            ]
        );
        assert_eq!(lines[1].line, 4);
        assert_eq!(
            lines[1].tokens,
            vec![Token::Name("include".into()), Token::Str("109.mayu".into())]
        );
    }

    #[test]
    fn backslash_in_comment_does_not_continue() {
        // 109.mayu の `keyseq $REVERSE_SOLIDUS … # \`。次の行は別の文
        let lines = tokenize("keyseq $A = B # \\\nkeyseq $C = D\n").unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].line, 2);
        assert_eq!(lines[1].tokens[0], Token::Name("keyseq".into()));
    }

    #[test]
    fn name_reads_the_same_escapes_as_a_string() {
        // def key \\ = 0x2b のキー名は \ 1 つ
        assert_eq!(
            toks(r"key \\ A\x42+C \q"),
            vec![
                Token::Name("key".into()),
                Token::Name(r"\".into()),
                Token::Name("AB+C".into()),
                Token::Name(r"\q".into()),
            ]
        );
        // 数字で始まれば数値で、読み替えない
        assert_eq!(
            toks(r"0x10\x41"),
            vec![Token::Number(0x10, "0x10".into()), Token::Name("A".into())]
        );
    }

    #[test]
    fn backslash_after_name_continues() {
        assert_eq!(
            toks("def key Foo\\\n= 0x10"),
            vec![
                Token::Name("def".into()),
                Token::Name("key".into()),
                Token::Name("Foo".into()),
                Token::Sym("="),
                Token::Number(0x10, "0x10".into()),
            ]
        );
        // `\\` は 1 つ目が 2 つ目を名前に取り込むので続かない。名前の中では `\` 1 つになる
        let lines = tokenize("key A = B\\\\\nkey C = D").unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].tokens[3], Token::Name("B\\".into()));
        // 後ろに空白があれば行の最後ではないので続かない
        let lines = tokenize("key A = B \\ \nkey C = D").unwrap();
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn regex_token_with_a_chosen_quote() {
        // \m の次の 1 文字で囲む。中の / はそのまま書ける
        assert_eq!(
            toks(r"window Web \m@^https?://@ : Global"),
            vec![
                Token::Name("window".into()),
                Token::Name("Web".into()),
                Token::Regex("^https?://".into()),
                Token::Sym(":"),
                Token::Name("Global".into()),
            ]
        );
        // 囲む文字は何でもよい。`\囲む文字` でその文字を書ける
        assert_eq!(toks(r"\m!a/b\!c!"), vec![Token::Regex("a/b!c".into())]);
        assert_eq!(toks(r"\m「a」b「"), vec![Token::Regex("a」b".into())]);
        assert!(tokenize(r"\m@abc").is_err());
    }

    fn regex(src: &str) -> String {
        match toks(src).as_slice() {
            [Token::Regex(s)] => s.clone(),
            t => panic!("{t:?}"),
        }
    }

    #[test]
    fn regex_keeps_the_backslash_of_its_own_escapes() {
        // default.mayu の書き方。`\.` `\(` は正規表現にそのまま渡す
        assert_eq!(regex(r"/mayu\.exe:#32770$/"), r"mayu\.exe:#32770$");
        assert_eq!(regex(r"/Java\(TM\) \d+ \w/"), r"Java\(TM\) \d+ \w");
        // \1…\7 は前に一致した部分を指す書き方なので残す。\0 は 8 進
        assert_eq!(regex(r"/(a)\1\7\0101/"), r"(a)\1\7A");
    }

    #[test]
    fn regex_reads_the_same_escapes_as_a_string() {
        assert_eq!(regex(r"/a\tb\x41\cA\e/"), "a\tbA\x01\x1b");
        // 囲んだ文字と ' " \ は \ を外す
        assert_eq!(regex(r#"/a\/b\'c\"d\\e/"#), r#"a/b'c"d\e"#);
        assert_eq!(regex(r"\m@a\@b\/c@"), r"a@b\/c");
    }

    #[test]
    fn regex_token() {
        assert_eq!(
            toks("window EditControl /:(Edit|TEdit)$/ : EmacsEdit"),
            vec![
                Token::Name("window".into()),
                Token::Name("EditControl".into()),
                Token::Regex(":(Edit|TEdit)$".into()),
                Token::Sym(":"),
                Token::Name("EmacsEdit".into()),
            ]
        );
    }
}
