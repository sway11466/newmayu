//! キー入替とショートカットの表の中身と、編集の書き出し（doc/backlog.md feature-23。yamy に無い）。
//!
//! 読み込んだ設定（[`Config`]）と読んだ文の記録（[`Trace`]）とファイルの文字列から、画面の表の行を作る。
//! 編集は、書き換えた後のファイルの文字列として返す。書き込むのは呼び手。OS には触れない。
//!
//! - キー入替: 修飾キーを押さないキー 1 つを、別のキー 1 つにする割り当て。`def subst *A = *B` と、
//!   キーマップの中の `key *A = *B`（修飾キーにするなら `mod 修飾 += A` も）
//! - ショートカット: それ以外の `key`。`&Prefix(キーマップ)` だけの割り当ては、その先の割り当てを
//!   2 ストローク（`C-x k`）の行として出す
//!
//! 対象（`scope`）は `Global` か `window` のキーマップ。行は、対象とその親をたどって集める。
//! 「自分の行」は、対象と、対象だけが使っている親（子が 1 つだけの `keymap`）に書かれた行。
//! それ以外の親に書かれた行は「引き継いだ行」で、編集すると対象の側に上書きの行を足す。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::lexer::{Token, tokenize};
use crate::config::parser::{Lhs, ModAssign, StmtKind, Trace};
use crate::model::{Action, BasicMod, Config, EdgeSpec, Key, KeymapId, ModMode};
use crate::srcedit;

/// 表を作る元。
#[derive(Clone, Copy)]
pub struct Doc<'a> {
    pub config: &'a Config,
    pub trace: &'a Trace,
    /// 読んだファイルの文字列。
    pub files: &'a HashMap<PathBuf, String>,
    /// 最初に読んだ `.mayu`。
    pub root: &'a Path,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Swap,
    Shortcut,
}

/// キー入替の方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `def subst`。キーマップを引く前に置き換える。全体だけ。
    Subst,
    /// キーマップの中の `key`。
    Keymap,
}

/// 表の 1 行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// 左辺。ショートカットは `C-x k` の形。キー入替はキー名だけ。
    pub lhs: String,
    /// 右辺。`.mayu` に書かれたまま。キー入替はキー名だけ。
    pub rhs: String,
    /// 行末のコメント。
    pub comment: String,
    /// 書かれている場所。キーマップ名か `def subst`。
    pub place: String,
    /// 自分の行か（そうでなければ引き継いだ行）。
    pub own: bool,
    /// 画面で編集できるか。
    pub editable: bool,
    pub method: Method,
    /// 書かれている文（[`Trace`] の添字）。
    pub stmt: usize,
}

/// 書き換えた後のファイル（パス, 全文）。
pub type Edits = Vec<(PathBuf, String)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    Message(String),
    /// 2 ストロークの 1 打目に、単独の割り当てが既にある。入口に変えると消える。
    Occupied {
        stroke: String,
        rhs: String,
    },
}

fn msg<T>(s: impl Into<String>) -> Result<T, EditError> {
    Err(EditError::Message(s.into()))
}

// ---- ストローク ----

/// 修飾キーを押しながらのキー 1 打。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stroke {
    /// 押している修飾。[`MOD_ORDER`] の順。
    pub mods: Vec<BasicMod>,
    pub key: Key,
}

/// 修飾を書く順（`C-A-S-W-`、その後に `M0-`〜`M9-`）。
pub const MOD_ORDER: [BasicMod; 14] = [
    BasicMod::Control,
    BasicMod::Alt,
    BasicMod::Shift,
    BasicMod::Windows,
    BasicMod::Mod0,
    BasicMod::Mod1,
    BasicMod::Mod2,
    BasicMod::Mod3,
    BasicMod::Mod4,
    BasicMod::Mod5,
    BasicMod::Mod6,
    BasicMod::Mod7,
    BasicMod::Mod8,
    BasicMod::Mod9,
];

fn mod_prefix(m: BasicMod) -> &'static str {
    match m {
        BasicMod::Control => "C-",
        BasicMod::Alt => "A-",
        BasicMod::Shift => "S-",
        BasicMod::Windows => "W-",
        BasicMod::Mod0 => "M0-",
        BasicMod::Mod1 => "M1-",
        BasicMod::Mod2 => "M2-",
        BasicMod::Mod3 => "M3-",
        BasicMod::Mod4 => "M4-",
        BasicMod::Mod5 => "M5-",
        BasicMod::Mod6 => "M6-",
        BasicMod::Mod7 => "M7-",
        BasicMod::Mod8 => "M8-",
        BasicMod::Mod9 => "M9-",
    }
}

fn mod_by_prefix(sym: &str) -> Option<BasicMod> {
    if sym == "M-" {
        return Some(BasicMod::Alt);
    }
    MOD_ORDER.into_iter().find(|m| mod_prefix(*m) == sym)
}

impl Stroke {
    pub fn new(mods: &[BasicMod], key: Key) -> Stroke {
        Stroke {
            mods: MOD_ORDER.into_iter().filter(|m| mods.contains(m)).collect(),
            key,
        }
    }

    fn of(lhs: &Lhs) -> Stroke {
        Stroke {
            mods: MOD_ORDER
                .into_iter()
                .filter(|m| lhs.mods.is_pressed(*m))
                .collect(),
            key: lhs.key,
        }
    }
}

/// `.mayu` の書き方（`C-S-A`）。
pub fn stroke_text(config: &Config, s: &Stroke) -> String {
    let mods: String = s.mods.iter().map(|m| mod_prefix(*m)).collect();
    format!("{mods}{}", config.key_name(s.key))
}

/// ストロークの並びの書き方（`C-x k`）。
pub fn strokes_text(config: &Config, strokes: &[Stroke]) -> String {
    strokes
        .iter()
        .map(|s| stroke_text(config, s))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 欄の文字列 `field` の後ろに、一覧で選んだ 1 打 `stroke` を足したもの。
/// `single`（キー入替の欄）なら、足さずに入れ替える。
pub fn append_stroke(field: &str, stroke: &str, single: bool) -> String {
    match field.trim() {
        f if single || f.is_empty() => stroke.to_string(),
        f => format!("{f} {stroke}"),
    }
}

/// 打った文字列（`C-x k`、`LAlt f p`）をストロークの並びにする。
pub fn parse_strokes(config: &Config, text: &str) -> Result<Vec<Stroke>, String> {
    let lines = tokenize(text).map_err(|e| e.message)?;
    let mut out = Vec::new();
    let mut mods = Vec::new();
    for t in lines.iter().flat_map(|l| &l.tokens) {
        let name = match t {
            Token::Sym(s) => match mod_by_prefix(s) {
                Some(m) => {
                    mods.push(m);
                    continue;
                }
                None => return Err(format!("`{s}` は画面では使えない")),
            },
            Token::Name(n) => n,
            Token::Number(_, n) => n,
            t => return Err(format!("`{t}` は画面では使えない")),
        };
        let Some(key) = config.key_by_name(name) else {
            return Err(format!("キー `{name}` は定義されていない"));
        };
        out.push(Stroke::new(&mods, key));
        mods.clear();
    }
    if !mods.is_empty() {
        return Err("修飾の後にキー名が無い".to_string());
    }
    Ok(out)
}

// ---- 文の見分け ----

/// 文の左辺・右辺の字句。
fn tokens_of(text: &str) -> Vec<Token> {
    tokenize(text)
        .map(|l| l.into_iter().flat_map(|l| l.tokens).collect())
        .unwrap_or_default()
}

fn is_key_name(t: &Token) -> bool {
    matches!(t, Token::Name(_) | Token::Number(..))
}

/// `[*]キー名` だけか（キー入替の片側）。
fn is_bare_key(tokens: &[Token]) -> bool {
    match tokens {
        [k] => is_key_name(k),
        [Token::Sym("*"), k] => is_key_name(k),
        _ => false,
    }
}

/// 修飾付きのキーの並びだけか（`C-x`、`LAlt f p`）。`max` は打数の上限。
fn is_strokes(tokens: &[Token], max: usize) -> bool {
    let mut count = 0;
    let mut pending_mod = false;
    for t in tokens {
        match t {
            Token::Sym(s) if mod_by_prefix(s).is_some() => pending_mod = true,
            t if is_key_name(t) => {
                count += 1;
                pending_mod = false;
            }
            _ => return false,
        }
    }
    !pending_mod && (1..=max).contains(&count)
}

/// 文の見分けに使う、文の書かれ方。
struct Shape {
    lhs: String,
    rhs: String,
    comment: String,
    /// 先頭の語が `key`（か `def`）で、左辺が 1 つ。`if ( X ) key A = B` や左辺が複数の文は違う。
    plain: bool,
    lhs_tokens: Vec<Token>,
    rhs_tokens: Vec<Token>,
}

impl Doc<'_> {
    fn text(&self, file: &Path) -> &str {
        self.files.get(file).map_or("", |s| s.as_str())
    }

    fn shape(&self, stmt: usize) -> Shape {
        let s = &self.trace[stmt];
        let text = self.text(&s.file);
        let lhs = srcedit::lhs(text, s.line);
        let rhs = srcedit::rhs(text, s.line).unwrap_or_default();
        let single = match &s.kind {
            StmtKind::Key { lhs, .. } | StmtKind::Subst { lhs, .. } => lhs.len() == 1,
            _ => false,
        };
        let lhs_text = lhs.clone().unwrap_or_default();
        Shape {
            lhs_tokens: tokens_of(&lhs_text),
            rhs_tokens: tokens_of(&rhs),
            plain: lhs.is_some() && single,
            comment: srcedit::comment(text, s.line),
            lhs: lhs_text,
            rhs,
        }
    }

    fn name(&self, id: KeymapId) -> &str {
        &self.config.keymap(id).name
    }

    /// `id` から親をたどった並び。
    fn chain(&self, id: KeymapId) -> Vec<KeymapId> {
        let mut out = vec![id];
        let mut cur = id;
        while let Some(p) = self.config.keymap(cur).parent {
            if out.contains(&p) {
                break;
            }
            out.push(p);
            cur = p;
        }
        out
    }

    /// 対象の「自分のキーマップ」。対象と、対象だけが使っている親。
    fn own_keymaps(&self, scope: KeymapId) -> Vec<KeymapId> {
        let mut out = vec![scope];
        for p in self.chain(scope).into_iter().skip(1) {
            let km = self.config.keymap(p);
            let children = self
                .config
                .keymaps
                .iter()
                .filter(|k| k.parent == Some(p))
                .count();
            if p == KeymapId(0) || km.window.is_some() || children != 1 {
                break;
            }
            out.push(p);
        }
        out
    }

    /// 定義を足す先のキーマップ（自分のキーマップのうち一番親）。
    fn target(&self, scope: KeymapId) -> KeymapId {
        *self.own_keymaps(scope).last().unwrap_or(&scope)
    }

    /// キーマップごとの、効いている `key`（左辺, 文）。同じ左辺は後に書いたものが残る。
    fn entries(&self) -> HashMap<KeymapId, Vec<(Lhs, usize)>> {
        let mut out: HashMap<KeymapId, Vec<(Lhs, usize)>> = HashMap::new();
        for (i, s) in self.trace.iter().enumerate() {
            if let StmtKind::Key { keymap, lhs, .. } = &s.kind {
                let list = out.entry(*keymap).or_default();
                for l in lhs {
                    list.retain(|(x, _)| x != l);
                    list.push((*l, i));
                }
            }
        }
        out
    }

    /// キーマップを最初に書いたファイル。書いていなければ最初に読んだ `.mayu`。
    fn file_of(&self, id: KeymapId) -> PathBuf {
        self.trace
            .iter()
            .find(|s| s.kind == StmtKind::Keymap { id })
            .map_or_else(|| self.root.to_path_buf(), |s| s.file.clone())
    }

    fn actions(&self, stmt: usize) -> &[Action] {
        match &self.trace[stmt].kind {
            StmtKind::Key { actions, .. } => actions,
            _ => &[],
        }
    }

    /// キー入替の形の `key` か（修飾なしのキー 1 つ → キー 1 つ）。
    fn is_swap(&self, shape: &Shape) -> bool {
        is_bare_key(&shape.lhs_tokens) && is_bare_key(&shape.rhs_tokens)
    }
}

fn bare(s: &str) -> String {
    s.trim().trim_start_matches('*').trim().to_string()
}

/// 表の行。自分の行が先、引き継いだ行が後。
pub fn rows(doc: Doc, scope: KeymapId, tab: Tab) -> Vec<Row> {
    rows_with(doc, scope, tab, false)
}

/// 表の行。`swaps` なら、ショートカットの表に、キーマップの中のキー入替の形の行
/// （修飾キーなしのキー 1 つ → キー 1 つ）も出す。
pub fn rows_with(doc: Doc, scope: KeymapId, tab: Tab, swaps: bool) -> Vec<Row> {
    let entries = doc.entries();
    let own = doc.own_keymaps(scope);
    let mut out = Vec::new();
    match tab {
        Tab::Shortcut => walk(
            doc,
            &entries,
            scope,
            &own,
            "",
            0,
            swaps,
            &mut vec![scope],
            &mut out,
        ),
        Tab::Swap => {
            let mut seen: Vec<Lhs> = Vec::new();
            for km in doc.chain(scope) {
                for (lhs, stmt) in entries.get(&km).map_or(&[][..], |v| v) {
                    if seen.contains(lhs) {
                        continue;
                    }
                    seen.push(*lhs);
                    let shape = doc.shape(*stmt);
                    if !doc.is_swap(&shape) {
                        continue;
                    }
                    out.push(Row {
                        lhs: bare(&shape.lhs),
                        rhs: bare(&shape.rhs),
                        comment: shape.comment,
                        place: doc.name(km).to_string(),
                        own: own.contains(&km),
                        editable: shape.plain,
                        method: Method::Keymap,
                        stmt: *stmt,
                    });
                }
            }
            // def subst。同じ左辺は後に書いたものが効く
            let mut substs: Vec<(Lhs, usize)> = Vec::new();
            for (i, s) in doc.trace.iter().enumerate() {
                if let StmtKind::Subst { lhs, .. } = &s.kind {
                    for l in lhs {
                        substs.retain(|(x, _)| x != l);
                        substs.push((*l, i));
                    }
                }
            }
            for (_, stmt) in substs {
                let shape = doc.shape(stmt);
                let simple = shape.plain && doc.is_swap(&shape);
                out.push(Row {
                    lhs: if simple { bare(&shape.lhs) } else { shape.lhs },
                    rhs: if simple { bare(&shape.rhs) } else { shape.rhs },
                    comment: shape.comment,
                    place: "def subst".to_string(),
                    own: scope == KeymapId(0),
                    editable: simple && scope == KeymapId(0),
                    method: Method::Subst,
                    stmt,
                });
            }
        }
    }
    out.sort_by_key(|r| !r.own);
    out
}

/// `&Prefix` をたどる深さの上限（2 ストロークまで行にする）。
const MAX_PREFIX_DEPTH: usize = 1;

#[allow(clippy::too_many_arguments)]
fn walk(
    doc: Doc,
    entries: &HashMap<KeymapId, Vec<(Lhs, usize)>>,
    start: KeymapId,
    own: &[KeymapId],
    prefix: &str,
    depth: usize,
    swaps: bool,
    visiting: &mut Vec<KeymapId>,
    out: &mut Vec<Row>,
) {
    let mut seen: Vec<Lhs> = Vec::new();
    // 2 打目のキーマップの親が 1 打目の側のキーマップに行き着いたら、そこから先は
    // 1 打で押したときと同じ割り当てなので、2 ストロークの行にはしない
    let top = doc.chain(visiting[0]);
    for km in doc.chain(start) {
        if depth > 0 && top.contains(&km) {
            break;
        }
        for (lhs, stmt) in entries.get(&km).map_or(&[][..], |v| v) {
            if seen.contains(lhs) {
                continue;
            }
            seen.push(*lhs);
            let shape = doc.shape(*stmt);
            if depth == 0 && !swaps && doc.is_swap(&shape) {
                continue;
            }
            let is_own = own.contains(&km);
            let simple_lhs = is_strokes(&shape.lhs_tokens, 1) && lhs.edge == EdgeSpec::Both;
            let lhs_text = if simple_lhs {
                stroke_text(doc.config, &Stroke::of(lhs))
            } else {
                shape.lhs.clone()
            };
            if let [Action::Prefix(p, _)] = doc.actions(*stmt)
                && simple_lhs
                && depth < MAX_PREFIX_DEPTH
                && !visiting.contains(p)
            {
                // 入口が自分の行なら、その先のキーマップに書かれた行も自分の行
                let inner_own: &[KeymapId] = if is_own { std::slice::from_ref(p) } else { &[] };
                visiting.push(*p);
                walk(
                    doc,
                    entries,
                    *p,
                    inner_own,
                    &format!("{prefix}{lhs_text} "),
                    depth + 1,
                    swaps,
                    visiting,
                    out,
                );
                visiting.pop();
                continue;
            }
            let keys_only = doc
                .actions(*stmt)
                .iter()
                .all(|a| matches!(a, Action::Key { .. }));
            out.push(Row {
                lhs: format!("{prefix}{lhs_text}"),
                rhs: shape.rhs.clone(),
                comment: shape.comment,
                place: doc.name(km).to_string(),
                own: is_own,
                editable: shape.plain
                    && simple_lhs
                    && keys_only
                    && is_strokes(&shape.rhs_tokens, usize::MAX),
                method: Method::Keymap,
                stmt: *stmt,
            });
        }
    }
}

// ---- 編集 ----

/// 書き換え中のファイル。
struct Work<'a> {
    doc: Doc<'a>,
    texts: HashMap<PathBuf, String>,
    /// この編集で、もう最後に行を足したファイル。
    appended: Vec<PathBuf>,
}

impl<'a> Work<'a> {
    fn new(doc: Doc<'a>) -> Work<'a> {
        Work {
            doc,
            texts: HashMap::new(),
            appended: Vec::new(),
        }
    }

    fn text(&self, file: &Path) -> String {
        self.texts
            .get(file)
            .cloned()
            .unwrap_or_else(|| self.doc.text(file).to_string())
    }

    fn put(&mut self, file: &Path, text: Option<String>) -> Result<(), EditError> {
        match text {
            Some(t) => {
                self.texts.insert(file.to_path_buf(), t);
                Ok(())
            }
            None => msg(format!("{}: この行は書き換えられない", file.display())),
        }
    }

    /// ファイルの最後に行を足す。`keymap` はその行が属するキーマップで、開き直しの行を先に置く。
    /// 画面で足した塊の最後が同じキーマップなら、開き直しの行は省く。
    fn append(&mut self, file: &Path, keymap: Option<KeymapId>, lines: Vec<String>) {
        let text = self.text(file);
        let mut all = Vec::new();
        if let Some(id) = keymap {
            let reuse =
                !self.appended.iter().any(|f| f == file) && self.tail_keymap(file) == Some(id);
            if !reuse {
                all.push(format!("keymap {}", self.doc.name(id)));
            }
        }
        all.extend(lines);
        self.texts
            .insert(file.to_path_buf(), srcedit::append(&text, &all));
        self.appended.push(file.to_path_buf());
    }

    /// 画面で足した塊（専用のコメント行の下）の、最後に開いたキーマップ。
    fn tail_keymap(&self, file: &Path) -> Option<KeymapId> {
        let text = self.doc.text(file);
        let marker = text.lines().position(|l| l.trim() == srcedit::MARKER)? + 1;
        self.doc
            .trace
            .iter()
            .filter(|s| s.file == file && s.line > marker)
            .filter_map(|s| match s.kind {
                StmtKind::Keymap { id } => Some((s.line, id)),
                _ => None,
            })
            .max_by_key(|(line, _)| *line)
            .map(|(_, id)| id)
    }

    fn finish(self) -> Edits {
        let mut out: Edits = self.texts.into_iter().collect();
        out.sort();
        out
    }
}

fn comment_suffix(comment: &str) -> String {
    match comment.trim() {
        "" => String::new(),
        c => format!("  # {c}"),
    }
}

/// 打った文字列の、空白の並びを空白 1 つにしたもの。キーの名前は打ったまま書く
/// （`LAlt` を、最初に定義された名前の `LeftAlt` に書き換えない）。
fn typed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// キー入替の片側（修飾なしのキー 1 つ）。キーと、打った名前。
fn one_key(config: &Config, text: &str) -> Result<(Key, String), EditError> {
    match parse_strokes(config, text)
        .map_err(EditError::Message)?
        .as_slice()
    {
        [s] if s.mods.is_empty() => Ok((s.key, typed(text))),
        _ => msg("キー入替は、修飾キーなしのキー 1 つを書く"),
    }
}

/// キーが、出力で押す修飾キー（`def mod`）ならその修飾。
fn modifier_of(config: &Config, key: Key) -> Option<BasicMod> {
    BasicMod::ALL
        .into_iter()
        .find(|m| config.def_mods[m.index()].contains(&key))
}

fn mod_name(m: BasicMod) -> &'static str {
    match m {
        BasicMod::Shift => "shift",
        BasicMod::Alt => "alt",
        BasicMod::Control => "control",
        BasicMod::Windows => "windows",
        _ => "",
    }
}

/// キー入替の行に付いている `mod 修飾 += キー` の文（行を消すとき一緒に消す）。
fn paired_mod(doc: Doc, row: &Row) -> Option<usize> {
    let StmtKind::Key {
        keymap,
        lhs,
        actions,
    } = &doc.trace[row.stmt].kind
    else {
        return None;
    };
    let [Action::Key { key: to, .. }] = actions.as_slice() else {
        return None;
    };
    let m = modifier_of(doc.config, *to)?;
    let from = lhs.first()?.key;
    doc.trace.iter().position(|s| {
        s.kind
            == StmtKind::Mod {
                keymap: *keymap,
                modifier: m,
                op: ModAssign::Add,
                keys: vec![(from, ModMode::Normal)],
            }
    })
}

/// 行を消す。自分の行だけ消せる。
pub fn remove(doc: Doc, row: &Row) -> Result<Edits, EditError> {
    let mut work = Work::new(doc);
    remove_into(&mut work, row)?;
    Ok(work.finish())
}

fn remove_into(work: &mut Work, row: &Row) -> Result<(), EditError> {
    if !row.own || !row.editable {
        return msg("この行は画面では消せない");
    }
    let doc = work.doc;
    let mut stmts = vec![row.stmt];
    if row.method == Method::Keymap {
        stmts.extend(paired_mod(doc, row));
    }
    // 行番号がずれないよう、下の行から消す
    stmts.sort_by_key(|i| std::cmp::Reverse(doc.trace[*i].line));
    for i in stmts {
        let s = &doc.trace[i];
        let text = work.text(&s.file);
        work.put(&s.file, srcedit::delete(&text, s.line))?;
    }
    Ok(())
}

/// 行の右辺とコメントを替える。自分の行はその行を書き換え、引き継いだ行は対象に上書きの行を足す。
pub fn update(
    doc: Doc,
    scope: KeymapId,
    tab: Tab,
    row: &Row,
    rhs: &str,
    comment: &str,
) -> Result<Edits, EditError> {
    if !row.editable {
        return msg("この行は画面では編集できない");
    }
    let mut work = Work::new(doc);
    if !row.own {
        add_into(
            &mut work,
            scope,
            tab,
            &row.lhs,
            rhs,
            comment,
            Method::Keymap,
            true,
        )?;
        return Ok(work.finish());
    }
    let s = &doc.trace[row.stmt];
    let new_rhs = match tab {
        Tab::Shortcut => {
            let strokes = parse_strokes(doc.config, rhs).map_err(EditError::Message)?;
            if strokes.is_empty() {
                return msg("割り当てが空");
            }
            typed(rhs)
        }
        Tab::Swap => {
            let to = one_key(doc.config, rhs)?;
            // 修飾キーが絡むと `mod` の行も変わるので、消して足し直す
            let old_is_mod = paired_mod(doc, row).is_some();
            if row.method == Method::Keymap
                && (old_is_mod || modifier_of(doc.config, to.0).is_some())
            {
                let keymap = match &s.kind {
                    StmtKind::Key { keymap, .. } => *keymap,
                    _ => scope,
                };
                remove_into(&mut work, row)?;
                let from = one_key(doc.config, &row.lhs)?;
                swap_lines(&mut work, keymap, &from, &to, comment);
                return Ok(work.finish());
            }
            format!("*{}", to.1)
        }
    };
    let text = work.text(&s.file);
    let text = srcedit::set_rhs(&text, s.line, &new_rhs);
    work.put(&s.file, text)?;
    let text = work.text(&s.file);
    work.put(&s.file, srcedit::set_comment(&text, s.line, comment))?;
    Ok(work.finish())
}

/// そのキーが、対象の自分の行（ショートカットの行と、キーマップに書いたキー入替の行）に割り当て済みか。
fn key_taken(doc: Doc, scope: KeymapId, strokes: &[Stroke]) -> bool {
    [Tab::Swap, Tab::Shortcut].into_iter().any(|t| {
        rows(doc, scope, t).iter().any(|r| {
            r.own
                && (t == Tab::Shortcut || r.method == Method::Keymap)
                && parse_strokes(doc.config, &r.lhs).is_ok_and(|s| s == strokes)
        })
    })
}

/// そのキーマップ名が使われているか。大文字と小文字は区別しない。
fn keymap_name_taken(config: &Config, name: &str) -> bool {
    config
        .keymaps
        .iter()
        .any(|k| k.name.eq_ignore_ascii_case(name))
}

/// 行のキー（左辺）・右辺・コメントを替える。キーが同じなら [`update`] と同じ。
///
/// キーを変えられるのは、ショートカットの自分の行だけ。最後の 1 打だけが違うならその行を書き換え、
/// 1 打目が違う・打数が違うなら、行を消して足し直す。
pub fn rekey(
    doc: Doc,
    scope: KeymapId,
    tab: Tab,
    row: &Row,
    lhs: &str,
    rhs: &str,
    comment: &str,
) -> Result<Edits, EditError> {
    let old = parse_strokes(doc.config, &row.lhs).map_err(EditError::Message)?;
    let new = parse_strokes(doc.config, lhs).map_err(EditError::Message)?;
    if old == new {
        return update(doc, scope, tab, row, rhs, comment);
    }
    if tab != Tab::Shortcut || !row.own || !row.editable {
        return msg("この行のキーは画面では変えられない");
    }
    if new.is_empty() {
        return msg("キーが空");
    }
    if key_taken(doc, scope, &new) {
        return msg(format!(
            "`{}` には既に割り当てがある。その行を編集する",
            lhs.trim()
        ));
    }
    let rhs_strokes = parse_strokes(doc.config, rhs).map_err(EditError::Message)?;
    if rhs_strokes.is_empty() {
        return msg("割り当てが空");
    }
    let mut work = Work::new(doc);
    let n = new.len();
    if old.len() == n && old[..n - 1] == new[..n - 1] {
        // 最後の 1 打だけが違う。その行を書き換える。キーの名前は打ったまま書く
        let words: Vec<&str> = lhs.split_whitespace().collect();
        let written = match words.last() {
            Some(w) if words.len() == n => w.to_string(),
            _ => stroke_text(doc.config, &new[n - 1]),
        };
        let s = &doc.trace[row.stmt];
        let text = work.text(&s.file);
        work.put(&s.file, srcedit::set_lhs(&text, s.line, &written))?;
        let text = work.text(&s.file);
        work.put(&s.file, srcedit::set_rhs(&text, s.line, &typed(rhs)))?;
        let text = work.text(&s.file);
        work.put(&s.file, srcedit::set_comment(&text, s.line, comment))?;
    } else {
        remove_into(&mut work, row)?;
        add_into(
            &mut work,
            scope,
            tab,
            lhs,
            rhs,
            comment,
            Method::Keymap,
            false,
        )?;
    }
    Ok(work.finish())
}

/// 行を足す。`replace_first` は、2 ストロークの 1 打目にある単独の割り当てを入口に替えてよいか。
#[allow(clippy::too_many_arguments)]
pub fn add(
    doc: Doc,
    scope: KeymapId,
    tab: Tab,
    lhs: &str,
    rhs: &str,
    comment: &str,
    method: Method,
    replace_first: bool,
) -> Result<Edits, EditError> {
    let strokes = parse_strokes(doc.config, lhs).map_err(EditError::Message)?;
    let taken = match (tab, method) {
        (Tab::Swap, Method::Subst) => rows(doc, scope, Tab::Swap).iter().any(|r| {
            r.method == Method::Subst
                && parse_strokes(doc.config, &r.lhs).is_ok_and(|s| s == strokes)
        }),
        _ => key_taken(doc, scope, &strokes),
    };
    if taken {
        return msg(format!(
            "`{}` には既に割り当てがある。その行を編集する",
            lhs.trim()
        ));
    }
    let mut work = Work::new(doc);
    add_into(
        &mut work,
        scope,
        tab,
        lhs,
        rhs,
        comment,
        method,
        replace_first,
    )?;
    Ok(work.finish())
}

#[allow(clippy::too_many_arguments)]
fn add_into(
    work: &mut Work,
    scope: KeymapId,
    tab: Tab,
    lhs: &str,
    rhs: &str,
    comment: &str,
    method: Method,
    replace_first: bool,
) -> Result<(), EditError> {
    let doc = work.doc;
    let config = doc.config;
    let target = doc.target(scope);
    if tab == Tab::Swap {
        let from = one_key(config, lhs)?;
        let to = one_key(config, rhs)?;
        if method == Method::Subst {
            if scope != KeymapId(0) {
                return msg("def subst は全体だけ");
            }
            let file = doc
                .trace
                .iter()
                .rev()
                .find(|s| matches!(s.kind, StmtKind::Subst { .. }))
                .map_or_else(|| doc.root.to_path_buf(), |s| s.file.clone());
            let line = format!(
                "def subst *{} = *{}{}",
                from.1,
                to.1,
                comment_suffix(comment)
            );
            work.append(&file, None, vec![line]);
        } else {
            swap_lines(work, target, &from, &to, comment);
        }
        return Ok(());
    }

    let strokes = parse_strokes(config, lhs).map_err(EditError::Message)?;
    let rhs_strokes = parse_strokes(config, rhs).map_err(EditError::Message)?;
    if rhs_strokes.is_empty() {
        return msg("割り当てが空");
    }
    let rhs_text = typed(rhs);
    // 1 打ごとの書き方。打ったまま（1 打の中に空白を入れて打っていたら、決まった書き方にする）
    let words: Vec<&str> = lhs.split_whitespace().collect();
    let written = |i: usize| match words.get(i) {
        Some(w) if words.len() == strokes.len() => w.to_string(),
        _ => stroke_text(config, &strokes[i]),
    };
    let key_line = |i: usize| {
        format!(
            " key {} = {rhs_text}{}",
            written(i),
            comment_suffix(comment)
        )
    };
    match strokes.as_slice() {
        [] => msg("キーが空"),
        [_] => {
            work.append(&doc.file_of(target), Some(target), vec![key_line(0)]);
            Ok(())
        }
        [first, _] => {
            // 1 打目が、対象でいま何に割り当たっているか
            let entries = doc.entries();
            let own = doc.own_keymaps(scope);
            let found = doc.chain(scope).into_iter().find_map(|km| {
                entries.get(&km)?.iter().find_map(|(l, stmt)| {
                    (l.edge == EdgeSpec::Both
                        && Stroke::of(l) == *first
                        && is_strokes(&doc.shape(*stmt).lhs_tokens, 1))
                    .then_some((km, *stmt))
                })
            });
            let mut parent = KeymapId(0);
            if let Some((km, stmt)) = found {
                match doc.actions(stmt) {
                    [Action::Prefix(p, _)] if own.contains(&km) => {
                        work.append(&doc.file_of(*p), Some(*p), vec![key_line(1)]);
                        return Ok(());
                    }
                    [Action::Prefix(p, _)] => parent = *p,
                    _ if !replace_first => {
                        return Err(EditError::Occupied {
                            stroke: stroke_text(config, first),
                            rhs: doc.shape(stmt).rhs,
                        });
                    }
                    _ => {}
                }
            }
            // 2 ストローク用のキーマップを作り、入口を足す
            let base = format!("{}{}", doc.name(scope), stroke_text(config, first));
            let name = std::iter::once(base.clone())
                .chain((2..).map(|i| format!("{base}_{i}")))
                .find(|n| !keymap_name_taken(config, n))
                .unwrap_or(base);
            let file = doc.file_of(target);
            work.append(
                &file,
                None,
                vec![
                    format!("keymap2 {name} : {}", doc.name(parent)),
                    key_line(1),
                    format!("keymap {}", doc.name(target)),
                    format!(" key {} = &Prefix({name})", written(0)),
                ],
            );
            Ok(())
        }
        _ => msg("画面で作れるのは 2 ストロークまで"),
    }
}

/// キーマップの中のキー入替の行を足す。修飾キーにするなら `mod` の行も足す。
/// `from` `to` は（キー, 書く名前）。
fn swap_lines(
    work: &mut Work,
    keymap: KeymapId,
    from: &(Key, String),
    to: &(Key, String),
    comment: &str,
) {
    let config = work.doc.config;
    let from_name = &from.1;
    let mut lines = Vec::new();
    if let Some(m) = modifier_of(config, to.0) {
        lines.push(format!(" mod {} += {from_name}", mod_name(m)));
    }
    lines.push(format!(
        " key *{from_name} = *{}{}",
        to.1,
        comment_suffix(comment)
    ));
    let file = work.doc.file_of(keymap);
    work.append(&file, Some(keymap), lines);
}

/// キーマップ名に使える形にする（英数字と `_`。それ以外は `_`。数字で始まるなら前に `App`）。
pub fn ident(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let s = s.trim_matches('_').to_string();
    match s.chars().next() {
        None => "App".to_string(),
        Some(c) if c.is_ascii_digit() => format!("App{s}"),
        _ => s,
    }
}

/// 新しいアプリを足す。アプリごとに 1 ファイルを作り、最初に読む `.mayu` に `include` を足す。
/// `name` は表示名（exe 名から拡張子を除いたものなど）、`exe` は exe のファイル名。
pub fn add_app(doc: Doc, name: &str, exe: &str) -> Result<Edits, EditError> {
    let id = ident(name);
    let keymap = format!("Keymap{id}");
    if keymap_name_taken(doc.config, &id) || keymap_name_taken(doc.config, &keymap) {
        return msg(format!("キーマップ `{id}` は既にある"));
    }
    let file_name = format!("{id}.mayu");
    let path = doc.root.parent().unwrap_or(Path::new("")).join(&file_name);
    if doc.files.contains_key(&path) {
        return msg(format!("{} は既にある", path.display()));
    }
    let pattern = regex::escape(exe).replace('/', "\\/");
    let body = [
        "# ----------------------------------------------------------------".to_string(),
        format!("#  Keymap for {name}"),
        String::new(),
        format!("keymap {keymap} : Global"),
        String::new(),
        format!("window {id} /{pattern}/ : {keymap}  # {name}"),
        String::new(),
    ]
    .join("\r\n");
    let mut work = Work::new(doc);
    let include = format!("include \"{file_name}\"  # {name}");
    let last_include = doc
        .trace
        .iter()
        .filter(|s| s.file == doc.root && matches!(s.kind, StmtKind::Include { .. }))
        .map(|s| s.line)
        .max();
    let root_text = work.text(doc.root);
    match last_include {
        Some(line) => work.put(doc.root, srcedit::insert_after(&root_text, line, &include))?,
        None => work.append(doc.root, None, vec![include]),
    }
    work.texts.insert(path, body);
    Ok(work.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rekey_rewrites_the_key_of_the_line_in_place() {
        let l = load(APP);
        let row = l.row("App", Tab::Shortcut, "C-K");
        let edits = rekey(l.doc(), l.id("App"), Tab::Shortcut, &row, "C-x", "F4", "次").unwrap();
        assert_eq!(
            body_after(edits),
            "keymap Global
 key C-s = C-f  # 検索
 key C-k = Esc
keymap KeymapApp : Global
 key C-x = F4   # 次
window App /app\\.exe/ : KeymapApp
"
        );
    }

    #[test]
    fn rekey_with_the_same_key_only_updates_the_assignment() {
        let l = load(APP);
        let row = l.row("App", Tab::Shortcut, "C-K");
        let edits = rekey(l.doc(), l.id("App"), Tab::Shortcut, &row, "C-k", "F4", "次").unwrap();
        assert!(body_after(edits).contains(" key C-k = F4   # 次\n"));
    }

    #[test]
    fn rekey_refuses_a_key_that_already_has_an_assignment() {
        let l = load("keymap Global\n key C-s = C-f\n key C-k = Esc\n");
        let row = l.row("Global", Tab::Shortcut, "C-K");
        let r = rekey(
            l.doc(),
            l.id("Global"),
            Tab::Shortcut,
            &row,
            "C-s",
            "Esc",
            "",
        );
        assert!(matches!(r, Err(EditError::Message(_))));
    }

    #[test]
    fn rekey_refuses_an_inherited_line() {
        let l = load(APP);
        let row = l.row("App", Tab::Shortcut, "C-S");
        let r = rekey(l.doc(), l.id("App"), Tab::Shortcut, &row, "C-x", "C-f", "");
        assert!(matches!(r, Err(EditError::Message(_))));
    }

    #[test]
    fn rekey_to_two_strokes_removes_the_line_and_adds_it_again() {
        let l = load("keymap Global\n key C-s = C-f\n");
        let row = l.row("Global", Tab::Shortcut, "C-S");
        let edits = rekey(
            l.doc(),
            l.id("Global"),
            Tab::Shortcut,
            &row,
            "C-x k",
            "C-f",
            "",
        )
        .unwrap();
        let body = body_after(edits);
        assert!(!body.contains("key C-s"));
        assert!(body.contains("&Prefix("));
        assert!(body.contains(" key k = C-f\n"));
    }

    #[test]
    fn rows_with_swaps_lists_a_key_to_key_line_in_the_shortcut_tab() {
        let l = load("keymap Global\n key A = B  # 入替\n key C-s = C-f\n");
        let rows: Vec<(String, String)> = rows_with(l.doc(), l.id("Global"), Tab::Shortcut, true)
            .into_iter()
            .map(|r| (r.lhs, r.rhs))
            .collect();
        assert_eq!(
            rows,
            [
                ("A".to_string(), "B".to_string()),
                ("C-S".to_string(), "C-f".to_string())
            ]
        );
    }

    #[test]
    fn rows_with_swaps_does_not_list_def_subst_in_the_shortcut_tab() {
        let l = load("def subst *A = *B\nkeymap Global\n key C-s = C-f\n");
        let rows = rows_with(l.doc(), l.id("Global"), Tab::Shortcut, true);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].lhs, "C-S");
    }

    #[test]
    fn append_stroke_fills_an_empty_field() {
        assert_eq!(append_stroke("  ", "C-x", false), "C-x");
    }

    #[test]
    fn append_stroke_adds_the_next_stroke_after_a_space() {
        assert_eq!(append_stroke("C-x ", "k", false), "C-x k");
    }

    #[test]
    fn append_stroke_replaces_the_key_of_a_single_key_field() {
        assert_eq!(append_stroke("A", "B", true), "B");
    }
    use crate::config::parser::load_str_traced;
    use crate::srcedit::MARKER;

    const KEYS: &str = "def key A = 0x1e
def key B = 0x30
def key F = 0x21
def key K = 0x25
def key S = 0x1f
def key X = 0x2d
def key F3 = 0x3d
def key F4 = 0x3e
def key Esc Escape = 0x01
def key 無変換 = 0x7b
def key LShift = 0x2a
def key LControl = 0x1d
def key LAlt = 0x38
def mod shift = LShift
def mod control = LControl
def mod alt = LAlt
";

    /// 読み込んだ設定一式。
    struct Loaded {
        config: Config,
        trace: Trace,
        files: HashMap<PathBuf, String>,
        root: PathBuf,
    }

    impl Loaded {
        fn doc(&self) -> Doc<'_> {
            Doc {
                config: &self.config,
                trace: &self.trace,
                files: &self.files,
                root: &self.root,
            }
        }

        fn id(&self, name: &str) -> KeymapId {
            KeymapId(
                self.config
                    .keymaps
                    .iter()
                    .position(|k| k.name == name)
                    .unwrap(),
            )
        }

        /// 行を（左辺, 右辺, 場所, 自分の行か）で見る。
        fn rows(&self, scope: &str, tab: Tab) -> Vec<(String, String, String, bool)> {
            rows(self.doc(), self.id(scope), tab)
                .into_iter()
                .map(|r| (r.lhs, r.rhs, r.place, r.own))
                .collect()
        }

        fn row(&self, scope: &str, tab: Tab, lhs: &str) -> Row {
            rows(self.doc(), self.id(scope), tab)
                .into_iter()
                .find(|r| r.lhs == lhs)
                .unwrap_or_else(|| panic!("行が無い: {lhs}"))
        }
    }

    fn load(body: &str) -> Loaded {
        let src = format!("{KEYS}{body}");
        let (config, trace) = load_str_traced(&src, "t.mayu", Path::new(".")).unwrap();
        Loaded {
            config,
            trace,
            files: HashMap::from([(PathBuf::from("t.mayu"), src)]),
            root: PathBuf::from("t.mayu"),
        }
    }

    /// 編集の結果（`t.mayu` の、キーの定義より後ろ）。読み込めることも確かめる。
    fn body_after(edits: Edits) -> String {
        let [(path, text)] = edits.as_slice() else {
            panic!("{edits:?}");
        };
        assert_eq!(path, &PathBuf::from("t.mayu"));
        load_str_traced(text, "t.mayu", Path::new(".")).unwrap();
        text.strip_prefix(KEYS).unwrap().to_string()
    }

    fn t(a: &str, b: &str, c: &str, own: bool) -> (String, String, String, bool) {
        (a.to_string(), b.to_string(), c.to_string(), own)
    }

    const APP: &str = "keymap Global
 key C-s = C-f  # 検索
 key C-k = Esc
keymap KeymapApp : Global
 key C-k = F3   # 次
window App /app\\.exe/ : KeymapApp
";

    #[test]
    fn shortcut_rows_of_global() {
        let l = load(APP);
        assert_eq!(
            l.rows("Global", Tab::Shortcut),
            vec![
                t("C-S", "C-f", "Global", true),
                t("C-K", "Esc", "Global", true)
            ]
        );
    }

    #[test]
    fn app_rows_list_own_rows_first_and_hide_shadowed_ones() {
        let l = load(APP);
        assert_eq!(
            l.rows("App", Tab::Shortcut),
            vec![
                t("C-K", "F3", "KeymapApp", true),
                t("C-S", "C-f", "Global", false)
            ]
        );
    }

    #[test]
    fn a_parent_shared_by_two_keymaps_is_inherited() {
        let l = load(
            "keymap Shared : Global
 key C-k = F3
window One /one/ : Shared
window Two /two/ : Shared
",
        );
        assert_eq!(
            l.rows("One", Tab::Shortcut),
            vec![t("C-K", "F3", "Shared", false)]
        );
    }

    const TWO: &str = "keymap2 GlobalC-X : Global
 key C-s = C-s  # 保存
keymap Global
 key C-x = &Prefix(GlobalC-X)
keymap2 AppC-X : GlobalC-X
 key k = C-F4   # 閉じる
keymap KeymapApp : Global
 key C-x = &Prefix(AppC-X)
window App /app/ : KeymapApp
window Other /other/ : Global
";

    #[test]
    fn prefix_is_shown_as_two_stroke_rows() {
        let l = load(TWO);
        assert_eq!(
            l.rows("App", Tab::Shortcut),
            vec![
                t("C-X K", "C-F4", "AppC-X", true),
                t("C-X C-S", "C-s", "GlobalC-X", false)
            ]
        );
    }

    #[test]
    fn rows_that_are_not_plain_keys_are_read_only() {
        let l = load("keymap Global\n key C-s = &WindowMaximize\n key C-k = Esc\n");
        let editable: Vec<bool> = rows(l.doc(), KeymapId(0), Tab::Shortcut)
            .iter()
            .map(|r| r.editable)
            .collect();
        assert_eq!(editable, vec![false, true]);
    }

    const SWAP: &str = "def subst *A = *B  # 入替
keymap Global
 mod alt += 無変換
 key *無変換 = *LAlt
 key F3 = Esc
 key C-s = C-f
window App /app/ : Global
";

    #[test]
    fn swap_rows_of_global() {
        let l = load(SWAP);
        assert_eq!(
            l.rows("Global", Tab::Swap),
            vec![
                t("無変換", "LAlt", "Global", true),
                t("F3", "Esc", "Global", true),
                t("A", "B", "def subst", true)
            ]
        );
    }

    #[test]
    fn def_subst_is_read_only_in_an_app() {
        let l = load(SWAP);
        let r = l.row("App", Tab::Swap, "A");
        assert_eq!((r.own, r.editable, r.method), (false, false, Method::Subst));
    }

    #[test]
    fn swap_rows_do_not_appear_in_the_shortcut_tab() {
        let l = load(SWAP);
        assert_eq!(
            l.rows("Global", Tab::Shortcut),
            vec![t("C-S", "C-f", "Global", true)]
        );
    }

    // ---- 編集 ----

    #[test]
    fn updating_an_own_row_rewrites_that_line() {
        let l = load(APP);
        let row = l.row("App", Tab::Shortcut, "C-K");
        let out = update(l.doc(), l.id("App"), Tab::Shortcut, &row, "LAlt f", "次へ").unwrap();
        assert_eq!(
            body_after(out),
            "keymap Global
 key C-s = C-f  # 検索
 key C-k = Esc
keymap KeymapApp : Global
 key C-k = LAlt f  # 次へ
window App /app\\.exe/ : KeymapApp
"
        );
    }

    #[test]
    fn updating_an_inherited_row_adds_an_override_to_the_app() {
        let l = load(APP);
        let row = l.row("App", Tab::Shortcut, "C-S");
        let out = update(l.doc(), l.id("App"), Tab::Shortcut, &row, "F3", "").unwrap();
        assert_eq!(
            body_after(out),
            format!("{APP}\n{MARKER}\nkeymap KeymapApp\n key C-S = F3\n")
        );
    }

    #[test]
    fn adding_twice_reuses_the_reopened_keymap() {
        let src = format!("{APP}\n{MARKER}\nkeymap KeymapApp\n key C-S = F3\n");
        let l = load(&src);
        let out = add(
            l.doc(),
            l.id("App"),
            Tab::Shortcut,
            "C-f",
            "F4",
            "四",
            Method::Keymap,
            false,
        );
        assert_eq!(
            body_after(out.unwrap()),
            format!("{src} key C-f = F4  # 四\n")
        );
    }

    #[test]
    fn adding_a_key_that_is_already_own_is_refused() {
        let l = load(APP);
        let out = add(
            l.doc(),
            l.id("App"),
            Tab::Shortcut,
            "C-k",
            "F4",
            "",
            Method::Keymap,
            false,
        );
        assert!(matches!(out, Err(EditError::Message(_))));
    }

    #[test]
    fn adding_a_second_stroke_goes_into_the_own_prefix_keymap() {
        let l = load(TWO);
        let out = add(
            l.doc(),
            l.id("App"),
            Tab::Shortcut,
            "C-x f",
            "F3",
            "",
            Method::Keymap,
            false,
        );
        assert_eq!(
            body_after(out.unwrap()),
            format!("{TWO}\n{MARKER}\nkeymap AppC-X\n key f = F3\n")
        );
    }

    #[test]
    fn adding_a_second_stroke_under_an_inherited_prefix_makes_a_keymap() {
        let l = load(TWO);
        let out = add(
            l.doc(),
            l.id("Other"),
            Tab::Shortcut,
            "C-x f",
            "F3",
            "",
            Method::Keymap,
            false,
        );
        assert_eq!(
            body_after(out.unwrap()),
            format!(
                "{TWO}\n{MARKER}\nkeymap2 OtherC-X : GlobalC-X\n key f = F3\nkeymap Other\n key C-x = &Prefix(OtherC-X)\n"
            )
        );
    }

    #[test]
    fn the_new_two_stroke_row_is_own_and_the_inherited_one_stays() {
        let l = load(TWO);
        let out = add(
            l.doc(),
            l.id("Other"),
            Tab::Shortcut,
            "C-x f",
            "F3",
            "",
            Method::Keymap,
            false,
        );
        let l = load(&body_after(out.unwrap()));
        assert_eq!(
            l.rows("Other", Tab::Shortcut),
            vec![
                t("C-X F", "F3", "OtherC-X", true),
                t("C-X C-S", "C-s", "GlobalC-X", false)
            ]
        );
    }

    #[test]
    fn a_first_stroke_with_its_own_assignment_needs_confirmation() {
        let l = load(APP);
        let out = add(
            l.doc(),
            l.id("Global"),
            Tab::Shortcut,
            "C-k f",
            "F3",
            "",
            Method::Keymap,
            false,
        );
        assert_eq!(
            out,
            Err(EditError::Occupied {
                stroke: "C-K".to_string(),
                rhs: "Esc".to_string()
            })
        );
    }

    #[test]
    fn a_confirmed_first_stroke_becomes_a_prefix() {
        let l = load("keymap Global\n key C-k = Esc\n");
        let out = add(
            l.doc(),
            KeymapId(0),
            Tab::Shortcut,
            "C-k f",
            "F3",
            "",
            Method::Keymap,
            true,
        );
        assert_eq!(
            body_after(out.unwrap()),
            format!(
                "keymap Global\n key C-k = Esc\n\n{MARKER}\nkeymap2 GlobalC-K : Global\n key f = F3\nkeymap Global\n key C-k = &Prefix(GlobalC-K)\n"
            )
        );
    }

    #[test]
    fn removing_an_own_row_deletes_its_line() {
        let l = load(APP);
        let row = l.row("App", Tab::Shortcut, "C-K");
        assert_eq!(
            body_after(remove(l.doc(), &row).unwrap()),
            "keymap Global
 key C-s = C-f  # 検索
 key C-k = Esc
keymap KeymapApp : Global
window App /app\\.exe/ : KeymapApp
"
        );
    }

    #[test]
    fn an_inherited_row_cannot_be_removed() {
        let l = load(APP);
        let row = l.row("App", Tab::Shortcut, "C-S");
        assert!(remove(l.doc(), &row).is_err());
    }

    #[test]
    fn adding_a_def_subst_goes_below_the_last_one() {
        let l = load("def subst *A = *B\n");
        let out = add(
            l.doc(),
            KeymapId(0),
            Tab::Swap,
            "F",
            "K",
            "",
            Method::Subst,
            false,
        );
        assert_eq!(
            body_after(out.unwrap()),
            format!("def subst *A = *B\n\n{MARKER}\ndef subst *F = *K\n")
        );
    }

    #[test]
    fn swapping_to_a_modifier_key_also_writes_mod() {
        let l = load("keymap Global\n");
        let out = add(
            l.doc(),
            KeymapId(0),
            Tab::Swap,
            "無変換",
            "LAlt",
            "Alt に",
            Method::Keymap,
            false,
        );
        assert_eq!(
            body_after(out.unwrap()),
            format!(
                "keymap Global\n\n{MARKER}\nkeymap Global\n mod alt += 無変換\n key *無変換 = *LAlt  # Alt に\n"
            )
        );
    }

    #[test]
    fn removing_a_modifier_swap_also_removes_mod() {
        let l = load(SWAP);
        let row = l.row("Global", Tab::Swap, "無変換");
        assert_eq!(
            body_after(remove(l.doc(), &row).unwrap()),
            "def subst *A = *B  # 入替
keymap Global
 key F3 = Esc
 key C-s = C-f
window App /app/ : Global
"
        );
    }

    #[test]
    fn updating_a_plain_swap_rewrites_that_line() {
        let l = load(SWAP);
        let row = l.row("Global", Tab::Swap, "A");
        let out = update(l.doc(), KeymapId(0), Tab::Swap, &row, "F", "入替").unwrap();
        assert!(body_after(out).starts_with("def subst *A = *F  # 入替\n"));
    }

    #[test]
    fn updating_a_swap_to_a_modifier_key_rewrites_mod_too() {
        let l = load(SWAP);
        let row = l.row("Global", Tab::Swap, "F3");
        let out = update(l.doc(), KeymapId(0), Tab::Swap, &row, "LAlt", "").unwrap();
        assert_eq!(
            body_after(out),
            format!(
                "def subst *A = *B  # 入替
keymap Global
 mod alt += 無変換
 key *無変換 = *LAlt
 key C-s = C-f
window App /app/ : Global

{MARKER}
keymap Global
 mod alt += F3
 key *F3 = *LAlt
"
            )
        );
    }

    #[test]
    fn def_subst_cannot_be_added_in_an_app() {
        let l = load(SWAP);
        let out = add(
            l.doc(),
            l.id("App"),
            Tab::Swap,
            "F",
            "K",
            "",
            Method::Subst,
            false,
        );
        assert_eq!(
            out,
            Err(EditError::Message("def subst は全体だけ".to_string()))
        );
    }

    #[test]
    fn three_strokes_are_refused() {
        let l = load("keymap Global\n");
        let out = add(
            l.doc(),
            KeymapId(0),
            Tab::Shortcut,
            "C-x k f",
            "F3",
            "",
            Method::Keymap,
            false,
        );
        assert_eq!(
            out,
            Err(EditError::Message(
                "画面で作れるのは 2 ストロークまで".to_string()
            ))
        );
    }

    #[test]
    fn a_swap_needs_one_key_without_modifiers() {
        let l = load("keymap Global\n");
        let out = add(
            l.doc(),
            KeymapId(0),
            Tab::Swap,
            "C-a",
            "B",
            "",
            Method::Keymap,
            false,
        );
        assert!(matches!(out, Err(EditError::Message(_))));
    }

    #[test]
    fn an_unknown_key_name_is_refused() {
        let l = load("keymap Global\n");
        let out = add(
            l.doc(),
            KeymapId(0),
            Tab::Shortcut,
            "C-a",
            "NoSuchKey",
            "",
            Method::Keymap,
            false,
        );
        assert!(matches!(out, Err(EditError::Message(_))));
    }

    #[test]
    fn strokes_are_read_with_aliases_and_any_modifier_order() {
        let l = load("");
        let s = parse_strokes(&l.config, "S-C-escape a").unwrap();
        assert_eq!(strokes_text(&l.config, &s), "C-S-Esc A");
    }

    #[test]
    fn adding_an_app_makes_a_file_and_an_include() {
        let l = load(APP);
        let out = add_app(l.doc(), "My App", "my.app.exe").unwrap();
        assert_eq!(
            out,
            vec![
                (
                    PathBuf::from("My_App.mayu"),
                    "# ----------------------------------------------------------------\r\n#  Keymap for My App\r\n\r\nkeymap KeymapMy_App : Global\r\n\r\nwindow My_App /my\\.app\\.exe/ : KeymapMy_App  # My App\r\n".to_string()
                ),
                (
                    PathBuf::from("t.mayu"),
                    format!("{KEYS}{APP}\n{MARKER}\ninclude \"My_App.mayu\"  # My App\n")
                ),
            ]
        );
    }

    #[test]
    fn an_app_whose_keymap_exists_is_refused() {
        let l = load(APP);
        assert!(add_app(l.doc(), "app", "app.exe").is_err());
    }
}
