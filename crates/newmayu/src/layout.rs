//! キーボードの絵のデータ（doc/backlog.md feature-22）。
//!
//! 物理キーボード 1 種類ごとに、キーの位置・大きさ・刻印を持つ。`.mayu` には絵の情報が無いので
//! newmayu の側で持つ。長さの単位は、普通の文字キー 1 つの幅の 1/4。OS には触れない。

use crate::model::{Key, ScanCode, ScanPrefix};

/// 普通の文字キー 1 つの幅・高さ。
pub const UNIT: i32 = 4;

/// 四角。単位は文字キーの幅の 1/4。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect { x, y, w, h }
    }
}

/// キーの置かれている区画。`Main` 以外は出す・出さないを選べる。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    /// 文字キーとファンクションキー。
    Main,
    /// 真ん中の区画。矢印、その上の 6 つ（Ins Home PgUp Del End PgDn）、一番上の 3 つ（PrtSc ScrLk Pause）。
    Nav,
    /// テンキー。
    Numpad,
}

/// 出す区画。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Show {
    pub nav: bool,
    pub numpad: bool,
}

impl Show {
    fn shows(self, block: Block) -> bool {
        match block {
            Block::Main => true,
            Block::Nav => self.nav,
            Block::Numpad => self.numpad,
        }
    }
}

/// 絵の上のキー 1 つ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cap {
    pub key: Key,
    /// キーに印字されている文字。
    pub legend: &'static str,
    pub rect: Rect,
    /// 四角 1 つで描けない形（日本語配列の Enter）の、2 つ目の四角。
    pub extra: Option<Rect>,
    pub block: Block,
}

/// 物理キーボード 1 種類の絵。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// 設定に書く名前（`yamy.ini` の `keyboardLayout`）。
    pub id: &'static str,
    pub name: &'static str,
    caps: Vec<Cap>,
}

impl Layout {
    /// 絵に出すキー。出さない区画を除き、その右にある区画を左に詰める。
    pub fn caps(&self, show: Show) -> Vec<Cap> {
        let shifts: Vec<(i32, i32)> = [Block::Nav, Block::Numpad]
            .into_iter()
            .filter(|b| !show.shows(*b))
            .filter_map(|b| self.shift_for(b))
            .collect();
        self.caps
            .iter()
            .filter(|c| show.shows(c.block))
            .map(|c| {
                let dx: i32 = shifts
                    .iter()
                    .filter(|(from, _)| c.rect.x >= *from)
                    .map(|(_, by)| by)
                    .sum();
                let mut c = c.clone();
                c.rect.x -= dx;
                if let Some(e) = &mut c.extra {
                    e.x -= dx;
                }
                c
            })
            .collect()
    }

    /// `block` を出さないときに詰める量。（この x 以降のキーを, これだけ左へ）。右に何も無ければ `None`。
    fn shift_for(&self, block: Block) -> Option<(i32, i32)> {
        let own = || self.caps.iter().filter(|c| c.block == block);
        let left = own().map(|c| c.rect.x).min()?;
        let right = own().map(|c| c.rect.x + c.rect.w).max()?;
        let next = self
            .caps
            .iter()
            .filter(|c| c.block != block && c.rect.x >= right)
            .map(|c| c.rect.x)
            .min()?;
        Some((right, next - left))
    }

    /// 絵の幅と高さ。
    pub fn size(&self, show: Show) -> (i32, i32) {
        let caps = self.caps(show);
        let rects = || {
            caps.iter()
                .flat_map(|c| std::iter::once(c.rect).chain(c.extra))
        };
        (
            rects().map(|r| r.x + r.w).max().unwrap_or(0),
            rects().map(|r| r.y + r.h).max().unwrap_or(0),
        )
    }
}

/// 絵を持っているキーボードの全部。画面の選択欄の並び。
pub fn all() -> Vec<Layout> {
    vec![jis109(), us104()]
}

/// 窓を開いたときに選んでおく種類（[`all`] の添字）。前に選んで覚えた種類（`saved`）があればそれ、
/// 無ければ、`.mayu` を英語配列用（`USE104`）で読んでいるなら英語 104、そうでなければ日本語 109。
pub fn initial(saved: Option<&str>, use104: bool) -> usize {
    let layouts = all();
    let by_id = |id: &str| layouts.iter().position(|l| l.id == id);
    saved
        .and_then(by_id)
        .or_else(|| by_id(if use104 { "us104" } else { "jis109" }))
        .unwrap_or(0)
}

/// 最上段（Esc とファンクションキー、PrtSc ScrLk Pause）。どの種類でも同じ。
fn function_row(caps: &mut Vec<Cap>) {
    use Block::{Main, Nav};
    // 最上段（ファンクションキー）
    row(caps, Main, 0, 0, &[("Esc", p(0x01), 4)]);
    row(
        caps,
        Main,
        8,
        0,
        &[
            ("F1", p(0x3b), 4),
            ("F2", p(0x3c), 4),
            ("F3", p(0x3d), 4),
            ("F4", p(0x3e), 4),
        ],
    );
    row(
        caps,
        Main,
        26,
        0,
        &[
            ("F5", p(0x3f), 4),
            ("F6", p(0x40), 4),
            ("F7", p(0x41), 4),
            ("F8", p(0x42), 4),
        ],
    );
    row(
        caps,
        Main,
        44,
        0,
        &[
            ("F9", p(0x43), 4),
            ("F10", p(0x44), 4),
            ("F11", p(0x57), 4),
            ("F12", p(0x58), 4),
        ],
    );
    row(
        caps,
        Nav,
        61,
        0,
        &[
            ("PrtSc", e0(0x37), 4),
            ("ScrLk", p(0x46), 4),
            ("Pause", pause(), 4),
        ],
    );
}

/// 真ん中の区画（編集キーと矢印）とテンキー。どの種類でも同じ。
fn nav_and_numpad(caps: &mut Vec<Cap>) {
    use Block::{Nav, Numpad};
    // 編集キーと矢印
    row(
        caps,
        Nav,
        61,
        6,
        &[
            ("Ins", e0(0x52), 4),
            ("Home", e0(0x47), 4),
            ("PgUp", e0(0x49), 4),
        ],
    );
    row(
        caps,
        Nav,
        61,
        10,
        &[
            ("Del", e0(0x53), 4),
            ("End", e0(0x4f), 4),
            ("PgDn", e0(0x51), 4),
        ],
    );
    row(caps, Nav, 65, 18, &[("↑", e0(0x48), 4)]);
    row(
        caps,
        Nav,
        61,
        22,
        &[("←", e0(0x4b), 4), ("↓", e0(0x50), 4), ("→", e0(0x4d), 4)],
    );

    // テンキー。+ と Enter は縦に 2 段
    row(
        caps,
        Numpad,
        74,
        6,
        &[
            ("NumLk", p(0x45), 4),
            ("/", e0(0x35), 4),
            ("*", p(0x37), 4),
            ("-", p(0x4a), 4),
        ],
    );
    row(
        caps,
        Numpad,
        74,
        10,
        &[("7", p(0x47), 4), ("8", p(0x48), 4), ("9", p(0x49), 4)],
    );
    row(
        caps,
        Numpad,
        74,
        14,
        &[("4", p(0x4b), 4), ("5", p(0x4c), 4), ("6", p(0x4d), 4)],
    );
    row(
        caps,
        Numpad,
        74,
        18,
        &[("1", p(0x4f), 4), ("2", p(0x50), 4), ("3", p(0x51), 4)],
    );
    row(
        caps,
        Numpad,
        74,
        22,
        &[("0", p(0x52), 8), (".", p(0x53), 4)],
    );
    caps.push(Cap {
        key: p(0x4e),
        legend: "+",
        rect: Rect::new(86, 10, 4, 8),
        extra: None,
        block: Numpad,
    });
    caps.push(Cap {
        key: e0(0x1c),
        legend: "Enter",
        rect: Rect::new(86, 18, 4, 8),
        extra: None,
        block: Numpad,
    });
}

/// 英語 104 キーボード。
pub fn us104() -> Layout {
    use Block::Main;
    let mut caps = Vec::new();

    function_row(&mut caps);

    // 文字キーの 1 段目
    row(
        &mut caps,
        Main,
        0,
        6,
        &[
            ("`", p(0x29), 4),
            ("1", p(0x02), 4),
            ("2", p(0x03), 4),
            ("3", p(0x04), 4),
            ("4", p(0x05), 4),
            ("5", p(0x06), 4),
            ("6", p(0x07), 4),
            ("7", p(0x08), 4),
            ("8", p(0x09), 4),
            ("9", p(0x0a), 4),
            ("0", p(0x0b), 4),
            ("-", p(0x0c), 4),
            ("=", p(0x0d), 4),
            ("BS", p(0x0e), 8),
        ],
    );
    // 2 段目
    row(
        &mut caps,
        Main,
        0,
        10,
        &[
            ("Tab", p(0x0f), 6),
            ("Q", p(0x10), 4),
            ("W", p(0x11), 4),
            ("E", p(0x12), 4),
            ("R", p(0x13), 4),
            ("T", p(0x14), 4),
            ("Y", p(0x15), 4),
            ("U", p(0x16), 4),
            ("I", p(0x17), 4),
            ("O", p(0x18), 4),
            ("P", p(0x19), 4),
            ("[", p(0x1a), 4),
            ("]", p(0x1b), 4),
            ("＼", p(0x2b), 6),
        ],
    );
    // 3 段目
    row(
        &mut caps,
        Main,
        0,
        14,
        &[
            ("Caps", p(0x3a), 7),
            ("A", p(0x1e), 4),
            ("S", p(0x1f), 4),
            ("D", p(0x20), 4),
            ("F", p(0x21), 4),
            ("G", p(0x22), 4),
            ("H", p(0x23), 4),
            ("J", p(0x24), 4),
            ("K", p(0x25), 4),
            ("L", p(0x26), 4),
            (";", p(0x27), 4),
            ("'", p(0x28), 4),
            ("Enter", p(0x1c), 9),
        ],
    );
    // 4 段目
    row(
        &mut caps,
        Main,
        0,
        18,
        &[
            ("Shift", p(0x2a), 9),
            ("Z", p(0x2c), 4),
            ("X", p(0x2d), 4),
            ("C", p(0x2e), 4),
            ("V", p(0x2f), 4),
            ("B", p(0x30), 4),
            ("N", p(0x31), 4),
            ("M", p(0x32), 4),
            (",", p(0x33), 4),
            (".", p(0x34), 4),
            ("/", p(0x35), 4),
            ("Shift", p(0x36), 11),
        ],
    );
    // 最下段
    row(
        &mut caps,
        Main,
        0,
        22,
        &[
            ("Ctrl", p(0x1d), 5),
            ("Win", e0(0x5b), 5),
            ("Alt", p(0x38), 5),
            ("Space", p(0x39), 25),
            ("Alt", e0(0x38), 5),
            ("Win", e0(0x5c), 5),
            ("Apps", e0(0x5d), 5),
            ("Ctrl", e0(0x1d), 5),
        ],
    );

    nav_and_numpad(&mut caps);

    Layout {
        id: "us104",
        name: "英語 104 キーボード",
        caps,
    }
}

/// 日本語 109 キーボード。
pub fn jis109() -> Layout {
    use Block::Main;
    let mut caps = Vec::new();

    function_row(&mut caps);

    // 文字キーの 1 段目
    row(
        &mut caps,
        Main,
        0,
        6,
        &[
            ("半/全", p(0x29), 4),
            ("1", p(0x02), 4),
            ("2", p(0x03), 4),
            ("3", p(0x04), 4),
            ("4", p(0x05), 4),
            ("5", p(0x06), 4),
            ("6", p(0x07), 4),
            ("7", p(0x08), 4),
            ("8", p(0x09), 4),
            ("9", p(0x0a), 4),
            ("0", p(0x0b), 4),
            ("-", p(0x0c), 4),
            ("^", p(0x0d), 4),
            ("¥", p(0x7d), 4),
            ("BS", p(0x0e), 4),
        ],
    );
    // 2 段目。Enter は下の段にもまたがる
    row(
        &mut caps,
        Main,
        0,
        10,
        &[
            ("Tab", p(0x0f), 6),
            ("Q", p(0x10), 4),
            ("W", p(0x11), 4),
            ("E", p(0x12), 4),
            ("R", p(0x13), 4),
            ("T", p(0x14), 4),
            ("Y", p(0x15), 4),
            ("U", p(0x16), 4),
            ("I", p(0x17), 4),
            ("O", p(0x18), 4),
            ("P", p(0x19), 4),
            ("@", p(0x1a), 4),
            ("[", p(0x1b), 4),
        ],
    );
    caps.push(Cap {
        key: p(0x1c),
        legend: "Enter",
        rect: Rect::new(54, 10, 6, 4),
        extra: Some(Rect::new(55, 14, 5, 4)),
        block: Main,
    });
    // 3 段目
    row(
        &mut caps,
        Main,
        0,
        14,
        &[
            ("英数", p(0x3a), 7),
            ("A", p(0x1e), 4),
            ("S", p(0x1f), 4),
            ("D", p(0x20), 4),
            ("F", p(0x21), 4),
            ("G", p(0x22), 4),
            ("H", p(0x23), 4),
            ("J", p(0x24), 4),
            ("K", p(0x25), 4),
            ("L", p(0x26), 4),
            (";", p(0x27), 4),
            (":", p(0x28), 4),
            ("]", p(0x2b), 4),
        ],
    );
    // 4 段目
    row(
        &mut caps,
        Main,
        0,
        18,
        &[
            ("Shift", p(0x2a), 9),
            ("Z", p(0x2c), 4),
            ("X", p(0x2d), 4),
            ("C", p(0x2e), 4),
            ("V", p(0x2f), 4),
            ("B", p(0x30), 4),
            ("N", p(0x31), 4),
            ("M", p(0x32), 4),
            (",", p(0x33), 4),
            (".", p(0x34), 4),
            ("/", p(0x35), 4),
            ("\\", p(0x73), 4),
            ("Shift", p(0x36), 7),
        ],
    );
    // 最下段
    row(
        &mut caps,
        Main,
        0,
        22,
        &[
            ("Ctrl", p(0x1d), 5),
            ("Win", e0(0x5b), 5),
            ("Alt", p(0x38), 5),
            ("無変換", p(0x7b), 5),
            ("Space", p(0x39), 10),
            ("変換", p(0x79), 5),
            ("かな", p(0x70), 5),
            ("Alt", e0(0x38), 5),
            ("Win", e0(0x5c), 5),
            ("Apps", e0(0x5d), 5),
            ("Ctrl", e0(0x1d), 5),
        ],
    );

    nav_and_numpad(&mut caps);

    Layout {
        id: "jis109",
        name: "日本語 109 キーボード",
        caps,
    }
}

/// 高さ 1 段のキーを、`x` から右へ隙間なく並べる。各項は（刻印, キー, 幅）。
fn row(caps: &mut Vec<Cap>, block: Block, x: i32, y: i32, keys: &[(&'static str, Key, i32)]) {
    let mut x = x;
    for &(legend, key, w) in keys {
        caps.push(Cap {
            key,
            legend,
            rect: Rect::new(x, y, w, UNIT),
            extra: None,
            block,
        });
        x += w;
    }
}

const fn p(code: u8) -> Key {
    Key::plain(code)
}

const fn e0(code: u8) -> Key {
    Key::e0(code)
}

/// Pause（`E1-0x1d 0x45`）。
fn pause() -> Key {
    Key::from_codes(&[
        ScanCode::new(ScanPrefix::E1, 0x1d),
        ScanCode::new(ScanPrefix::None, 0x45),
    ])
    .expect("スキャンコード 2 個のキー")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::config::parser::load;

    const ALL: Show = Show {
        nav: true,
        numpad: true,
    };
    const NO_NUMPAD: Show = Show {
        nav: true,
        numpad: false,
    };
    const NO_NAV: Show = Show {
        nav: false,
        numpad: true,
    };
    const MAIN_ONLY: Show = Show {
        nav: false,
        numpad: false,
    };

    fn overlaps(a: &Rect, b: &Rect) -> bool {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    }

    /// 重なっている最初の 2 つのキーの刻印。
    fn first_overlap(caps: &[Cap]) -> Option<(&'static str, &'static str)> {
        let rects = |c: &Cap| std::iter::once(c.rect).chain(c.extra).collect::<Vec<_>>();
        for (i, a) in caps.iter().enumerate() {
            for b in &caps[i + 1..] {
                if rects(a)
                    .iter()
                    .any(|ra| rects(b).iter().any(|rb| overlaps(ra, rb)))
                {
                    return Some((a.legend, b.legend));
                }
            }
        }
        None
    }

    /// 同じスキャンコードを持つ最初の 2 つのキーの刻印。
    fn first_same_key(caps: &[Cap]) -> Option<(&'static str, &'static str)> {
        for (i, a) in caps.iter().enumerate() {
            for b in &caps[i + 1..] {
                if a.key == b.key {
                    return Some((a.legend, b.legend));
                }
            }
        }
        None
    }

    fn cap(l: &Layout, show: Show, key: Key) -> Cap {
        l.caps(show).into_iter().find(|c| c.key == key).unwrap()
    }

    #[test]
    fn jis109_has_109_keys() {
        let l = jis109();

        assert_eq!(l.caps(ALL).len(), 109);
    }

    #[test]
    fn jis109_without_numpad_has_92_keys() {
        let l = jis109();

        assert_eq!(l.caps(NO_NUMPAD).len(), 92);
    }

    #[test]
    fn jis109_without_nav_has_96_keys() {
        let l = jis109();

        assert_eq!(l.caps(NO_NAV).len(), 96);
    }

    #[test]
    fn jis109_main_block_alone_has_79_keys() {
        let l = jis109();

        assert_eq!(l.caps(MAIN_ONLY).len(), 79);
    }

    #[test]
    fn jis109_size_depends_on_shown_blocks() {
        let l = jis109();

        assert_eq!(l.size(ALL), (90, 26));
        assert_eq!(l.size(NO_NUMPAD), (73, 26));
        assert_eq!(l.size(NO_NAV), (77, 26));
        assert_eq!(l.size(MAIN_ONLY), (60, 26));
    }

    #[test]
    fn jis109_numpad_moves_left_when_nav_is_hidden() {
        // def key Num7 = 0x47
        let l = jis109();

        let num7 = cap(&l, NO_NAV, Key::plain(0x47));

        assert_eq!(num7.rect, Rect::new(61, 10, 4, 4));
    }

    #[test]
    fn jis109_up_arrow_is_in_the_nav_block() {
        // def key ↑ Up = E0-0x48
        let l = jis109();

        let up = cap(&l, ALL, Key::e0(0x48));

        assert_eq!(up.block, Block::Nav);
    }

    #[test]
    fn jis109_print_screen_is_in_the_nav_block() {
        // def key PrintScreen Snapshot = E0-0x37
        let l = jis109();

        let prtsc = cap(&l, ALL, Key::e0(0x37));

        assert_eq!(prtsc.block, Block::Nav);
    }

    #[test]
    fn jis109_keys_do_not_overlap_without_nav() {
        let l = jis109();

        assert_eq!(first_overlap(&l.caps(NO_NAV)), None);
    }

    #[test]
    fn jis109_keys_do_not_overlap() {
        let l = jis109();

        assert_eq!(first_overlap(&l.caps(ALL)), None);
    }

    #[test]
    fn jis109_keys_have_distinct_scan_codes() {
        let l = jis109();

        assert_eq!(first_same_key(&l.caps(ALL)), None);
    }

    #[test]
    fn jis109_a_is_right_of_eisuu() {
        // def key A = 0x1e
        let l = jis109();

        let a = cap(&l, ALL, Key::plain(0x1e));

        assert_eq!(a.legend, "A");
        assert_eq!(a.rect, Rect::new(7, 14, 4, 4));
        assert_eq!(a.block, Block::Main);
    }

    #[test]
    fn jis109_enter_spans_two_rows() {
        // def key Enter Return = 0x1c
        let l = jis109();

        let enter = cap(&l, ALL, Key::plain(0x1c));

        assert_eq!(enter.rect, Rect::new(54, 10, 6, 4));
        assert_eq!(enter.extra, Some(Rect::new(55, 14, 5, 4)));
    }

    #[test]
    fn jis109_num7_is_in_the_numpad() {
        // def key Num7 = 0x47
        let l = jis109();

        let num7 = cap(&l, ALL, Key::plain(0x47));

        assert_eq!(num7.legend, "7");
        assert_eq!(num7.block, Block::Numpad);
    }

    #[test]
    fn us104_has_104_keys() {
        let l = us104();

        assert_eq!(l.caps(ALL).len(), 104);
        assert_eq!(l.caps(MAIN_ONLY).len(), 74);
    }

    #[test]
    fn us104_is_as_large_as_jis109() {
        let l = us104();

        assert_eq!(l.size(ALL), jis109().size(ALL));
        assert_eq!(l.size(MAIN_ONLY), jis109().size(MAIN_ONLY));
    }

    #[test]
    fn us104_keys_do_not_overlap() {
        let l = us104();

        assert_eq!(first_overlap(&l.caps(ALL)), None);
    }

    #[test]
    fn us104_keys_have_distinct_scan_codes() {
        let l = us104();

        assert_eq!(first_same_key(&l.caps(ALL)), None);
    }

    #[test]
    fn us104_enter_is_one_row_right_of_the_quote() {
        // def key Enter Return = 0x1c
        let l = us104();

        let enter = cap(&l, ALL, Key::plain(0x1c));

        assert_eq!(enter.rect, Rect::new(51, 14, 9, 4));
        assert_eq!(enter.extra, None);
    }

    /// 同梱の 104.mayu を読む（Medium）。
    #[test]
    fn us104_keys_are_all_defined_in_104_mayu() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../installer/files/104.mayu");
        let config = load(&path, true, &[]).unwrap();
        let l = us104();

        let undefined: Vec<&str> = l
            .caps(ALL)
            .into_iter()
            .filter(|c| !config.keys.contains(&c.key))
            .map(|c| c.legend)
            .collect();

        assert_eq!(undefined, Vec::<&str>::new());
    }

    #[test]
    fn initial_is_the_saved_layout() {
        assert_eq!(initial(Some("us104"), false), 1);
        assert_eq!(initial(Some("jis109"), true), 0);
    }

    #[test]
    fn initial_without_a_saved_layout_follows_use104() {
        assert_eq!(initial(None, false), 0);
        assert_eq!(initial(None, true), 1);
    }

    #[test]
    fn initial_ignores_a_saved_name_that_is_not_a_layout() {
        assert_eq!(initial(Some("dvorak"), true), 1);
    }

    #[test]
    fn all_lists_jis109_first() {
        let names: Vec<&str> = all().iter().map(|l| l.name).collect();

        assert_eq!(names, ["日本語 109 キーボード", "英語 104 キーボード"]);
    }

    /// 同梱の 109.mayu を読む（Medium）。
    #[test]
    fn jis109_keys_are_all_defined_in_109_mayu() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../installer/files/109.mayu");
        let config = load(&path, true, &[]).unwrap();
        let l = jis109();

        let undefined: Vec<&str> = l
            .caps(ALL)
            .into_iter()
            .filter(|c| !config.keys.contains(&c.key))
            .map(|c| c.legend)
            .collect();

        assert_eq!(undefined, Vec::<&str>::new());
    }
}
