//! フック DLL から本体へ届く通知の形。DLL と本体の両方がこのクレートを使う。
//!
//! DLL は他プロセスの中で動くので、本体とはメールスロットで話す。
//! 1 通知 = 固定長の見出し（24 バイト）＋ 種類ごとの本文。構造体を直接書かず、
//! フィールドごとにリトルエンディアンで並べる（DLL と本体のビット数が違っても同じ形になる）。
//! DLL 側はヒープを使わずに書けるよう、書き込みはスタックの配列に対して行う。

/// 本体が開き、DLL が書くメールスロット。
pub const MAILSLOT_NAME: &str = r"\\.\mailslot\newmayu\notify";

/// 通知の種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 鍵の状態（IME のオン・変換中、NumLock 等）。`flags` は `IME_OPEN` 等のビット。本文なし。
    Lock,
    /// フォーカスが移った。本文はクラス名の列とタイトルの列（UTF-8）。
    Focus,
    /// 本体が `&Sync` で出した同期キー（`def sync`）の離しが、そのスレッドのメッセージループに届いた。本文なし。
    Sync,
    /// `&WindowIdentify` の命令を受けた窓の名前（yamy の `Notify::Type_name`）。本文は Focus と同じ。
    Name,
    /// `&InvestigateCommand` の間、窓に届いた `WM_COMMAND` / `WM_SYSCOMMAND`（yamy の `Notify::Type_command`）。
    /// `flags` はメッセージ。本文は `[u64 wParam][u64 lParam]`（LE）。
    Command,
    /// 窓の表示状態が変わった（yamy の `Notify::Type_show`）。`flags` は `SHOW_MAXIMIZED` /
    /// `SHOW_MINIMIZED`（どちらも無ければ通常）と、MDI 子窓の分なら `SHOW_MDI`。本文なし。
    Show,
}

/// 本体から DLL へ命令を送る登録メッセージ（`RegisterWindowMessageW`）の名前。`wParam` が命令の番号、`lParam` が命令ごとの値。
pub const COMMAND_MESSAGE_NAME: &str = "newmayu-command";
/// 命令: `&Recenter`。
pub const COMMAND_RECENTER: usize = 1;
/// 命令: `&WindowIdentify`。受けた窓の名前を `Kind::Name` で返す。
pub const COMMAND_NOTIFY_NAME: usize = 2;
/// 命令: `&SetImeStatus`。`lParam` が 1 ならオン、0 ならオフ、負なら今と逆（yamy と同じ）。
pub const COMMAND_SET_IME_STATUS: usize = 3;
/// 命令: `&SetImeString`。`lParam` が文字列のバイト数（UTF-16）。文字列そのものは
/// [`IME_STRING_PIPE_NAME`] の名前付きパイプから読む（yamy と同じ）。
pub const COMMAND_SET_IME_STRING: usize = 4;

/// `&SetImeString` の文字列を渡す名前付きパイプの名前。本体が作って書き、DLL が開いて読む。
pub const IME_STRING_PIPE_NAME: &str = r"\\.\pipe\newmayu-ime-string";

/// 同期キー・`&InvestigateCommand` の状態・`def option KL-` を DLL に知らせる共有メモリの名前。本体が作り、DLL が読む。
pub const SYNC_SHARE_NAME: &str = r"Local\newmayu-sync";
/// 共有メモリの中身: `[u32 スキャンコード][u32 拡張(E0/E1)なら 1][u32 WM_COMMAND を知らせるなら 1]
/// [u32 def option KL- がオンなら 1]`（LE）。スキャンコード 0 = 同期キー無し。
pub const SYNC_SHARE_SIZE: usize = 16;

pub fn write_sync_share(buf: &mut [u8; SYNC_SHARE_SIZE], scan: u32, extended: bool) {
    buf[0..4].copy_from_slice(&scan.to_le_bytes());
    buf[4..8].copy_from_slice(&u32::from(extended).to_le_bytes());
}

/// 共有メモリの中の、`WM_COMMAND` を知らせるか（`&InvestigateCommand`）の位置。
pub const NOTIFY_COMMAND_OFFSET: usize = 8;

/// `WM_COMMAND` を知らせるか。
pub fn read_notify_command(b: &[u8; SYNC_SHARE_SIZE]) -> bool {
    u32::from_le_bytes(b[8..12].try_into().unwrap()) != 0
}

/// 共有メモリの中の、`def option KL-` がオンかの位置。
pub const CORRECT_KANA_LOCK_OFFSET: usize = 12;

/// `def option KL-` がオンか。
pub fn read_correct_kana_lock(b: &[u8; SYNC_SHARE_SIZE]) -> bool {
    u32::from_le_bytes(b[12..16].try_into().unwrap()) != 0
}

/// `(スキャンコード, 拡張)`。
pub fn read_sync_share(b: &[u8; SYNC_SHARE_SIZE]) -> (u32, bool) {
    let scan = u32::from_le_bytes(b[0..4].try_into().unwrap());
    let ext = u32::from_le_bytes(b[4..8].try_into().unwrap());
    (scan, ext != 0)
}

impl Kind {
    const fn code(self) -> u32 {
        match self {
            Kind::Lock => 1,
            Kind::Focus => 2,
            Kind::Sync => 3,
            Kind::Name => 4,
            Kind::Command => 5,
            Kind::Show => 6,
        }
    }
    const fn from_code(c: u32) -> Option<Kind> {
        match c {
            1 => Some(Kind::Lock),
            2 => Some(Kind::Focus),
            3 => Some(Kind::Sync),
            4 => Some(Kind::Name),
            5 => Some(Kind::Command),
            6 => Some(Kind::Show),
            _ => None,
        }
    }
}

pub const IME_OPEN: u32 = 1 << 0;
pub const IME_COMPOSING: u32 = 1 << 1;
pub const NUM_LOCK: u32 = 1 << 2;
pub const CAPS_LOCK: u32 = 1 << 3;
pub const SCROLL_LOCK: u32 = 1 << 4;
pub const KANA_LOCK: u32 = 1 << 5;

/// `Kind::Show` の `flags`。
pub const SHOW_MAXIMIZED: u32 = 1 << 0;
pub const SHOW_MINIMIZED: u32 = 1 << 1;
/// MDI 子窓の表示状態（`MMAX-` `MMIN-`）。無ければ窓の表示状態（`MAX-` `MIN-`）。
pub const SHOW_MDI: u32 = 1 << 2;

/// 通知の見出し。全種類に共通。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: Kind,
    /// どこで気付いたか（デバッグ用。DLL 側の分岐番号）。
    pub cause: u32,
    /// 通知元のスレッド。
    pub thread_id: u32,
    /// 通知元の窓（Focus ではフォーカスを持つ窓）。
    pub hwnd: u64,
    pub flags: u32,
}

impl Header {
    pub const SIZE: usize = 24;

    fn write(&self, b: &mut [u8]) {
        b[0..4].copy_from_slice(&self.kind.code().to_le_bytes());
        b[4..8].copy_from_slice(&self.cause.to_le_bytes());
        b[8..12].copy_from_slice(&self.thread_id.to_le_bytes());
        b[12..16].copy_from_slice(&self.flags.to_le_bytes());
        b[16..24].copy_from_slice(&self.hwnd.to_le_bytes());
    }

    fn read(b: &[u8]) -> Option<Header> {
        if b.len() < Self::SIZE {
            return None;
        }
        let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        Some(Header {
            kind: Kind::from_code(u32_at(0))?,
            cause: u32_at(4),
            thread_id: u32_at(8),
            flags: u32_at(12),
            hwnd: u64::from_le_bytes(b[16..24].try_into().unwrap()),
        })
    }

    pub const fn lock(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }
    pub const fn ime_open(&self) -> bool {
        self.lock(IME_OPEN)
    }
    pub const fn ime_composing(&self) -> bool {
        self.lock(IME_COMPOSING)
    }
}

/// クラス名の列・タイトルの列それぞれの上限（UTF-8 のバイト数）。超えた分は切る。
pub const MAX_NAME: usize = 1024;
/// 1 通知の最大長。メールスロットの読み取りバッファはこれで足りる。
pub const MAX_SIZE: usize = Header::SIZE + 4 + 2 * MAX_NAME;

/// 鍵の状態の通知（と、本文の無いほかの通知）を書く。戻り値は書いた長さ。
pub fn write_lock(buf: &mut [u8; MAX_SIZE], h: &Header) -> usize {
    h.write(buf);
    Header::SIZE
}

/// Focus 通知を書く。`class` `title` は UTF-8 のバイト列で、`MAX_NAME` を超えた分は切る。
/// 戻り値は書いた長さ。
pub fn write_focus(buf: &mut [u8; MAX_SIZE], h: &Header, class: &[u8], title: &[u8]) -> usize {
    h.write(buf);
    let class = &class[..class.len().min(MAX_NAME)];
    let title = &title[..title.len().min(MAX_NAME)];
    let mut i = Header::SIZE;
    buf[i..i + 2].copy_from_slice(&(class.len() as u16).to_le_bytes());
    buf[i + 2..i + 4].copy_from_slice(&(title.len() as u16).to_le_bytes());
    i += 4;
    buf[i..i + class.len()].copy_from_slice(class);
    i += class.len();
    buf[i..i + title.len()].copy_from_slice(title);
    i + title.len()
}

/// Command 通知を書く。メッセージは `h.flags`。戻り値は書いた長さ。
pub fn write_command(buf: &mut [u8; MAX_SIZE], h: &Header, wparam: u64, lparam: u64) -> usize {
    h.write(buf);
    let i = Header::SIZE;
    buf[i..i + 8].copy_from_slice(&wparam.to_le_bytes());
    buf[i + 8..i + 16].copy_from_slice(&lparam.to_le_bytes());
    i + 16
}

/// 本体側で読んだ 1 通知。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notify {
    pub header: Header,
    /// Focus・Name のとき: `exeのフルパス:クラス:…:クラス`（親から順、最後が通知元の窓）。
    pub class: String,
    /// Focus・Name のとき: タイトルの列（同じ順）。
    pub title: String,
    /// Command のとき: `(wParam, lParam)`。
    pub params: (u64, u64),
}

impl Notify {
    /// 形が違う・種類が知らない値なら `None`。
    pub fn from_bytes(b: &[u8]) -> Option<Notify> {
        let header = Header::read(b)?;
        let mut params = (0, 0);
        let (class, title) = match header.kind {
            Kind::Lock | Kind::Sync | Kind::Show => {
                if b.len() != Header::SIZE {
                    return None;
                }
                (String::new(), String::new())
            }
            Kind::Command => {
                let i = Header::SIZE;
                if b.len() != i + 16 {
                    return None;
                }
                let u64_at = |j: usize| u64::from_le_bytes(b[j..j + 8].try_into().unwrap());
                params = (u64_at(i), u64_at(i + 8));
                (String::new(), String::new())
            }
            Kind::Focus | Kind::Name => {
                let i = Header::SIZE;
                if b.len() < i + 4 {
                    return None;
                }
                let cl = u16::from_le_bytes([b[i], b[i + 1]]) as usize;
                let tl = u16::from_le_bytes([b[i + 2], b[i + 3]]) as usize;
                if b.len() != i + 4 + cl + tl {
                    return None;
                }
                let class = String::from_utf8_lossy(&b[i + 4..i + 4 + cl]).into_owned();
                let title = String::from_utf8_lossy(&b[i + 4 + cl..]).into_owned();
                (class, title)
            }
        };
        Some(Notify {
            header,
            class,
            title,
            params,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_roundtrip() {
        let h = Header {
            kind: Kind::Lock,
            cause: 3,
            thread_id: 0x1234,
            hwnd: 0x0000_0001_0002_0003,
            flags: IME_OPEN | IME_COMPOSING,
        };
        let mut buf = [0u8; MAX_SIZE];
        let n = write_lock(&mut buf, &h);
        assert_eq!(n, Header::SIZE);
        let got = Notify::from_bytes(&buf[..n]).unwrap();
        assert_eq!(got.header, h);
        assert!(got.header.ime_open() && got.header.ime_composing());
        assert!(!got.header.lock(NUM_LOCK));
        assert_eq!(Notify::from_bytes(&buf[..10]), None);
        let mut bad = buf;
        bad[0] = 99;
        assert_eq!(Notify::from_bytes(&bad[..n]), None);
    }

    #[test]
    fn show_roundtrip() {
        let h = Header {
            kind: Kind::Show,
            cause: 25,
            thread_id: 7,
            hwnd: 0x10,
            flags: SHOW_MAXIMIZED,
        };
        let mut buf = [0u8; MAX_SIZE];
        let n = write_lock(&mut buf, &h);
        let got = Notify::from_bytes(&buf[..n]).unwrap();
        assert_eq!(got.header, h);
        assert!(got.header.lock(SHOW_MAXIMIZED) && !got.header.lock(SHOW_MINIMIZED));
    }

    #[test]
    fn sync_roundtrip() {
        let h = Header {
            kind: Kind::Sync,
            cause: 12,
            thread_id: 7,
            hwnd: 8,
            flags: 0,
        };
        let mut buf = [0u8; MAX_SIZE];
        let n = write_lock(&mut buf, &h);
        let got = Notify::from_bytes(&buf[..n]).unwrap();
        assert_eq!(got.header, h);
        assert_eq!(got.class, "");

        let mut s = [0u8; SYNC_SHARE_SIZE];
        write_sync_share(&mut s, 0x7e, true);
        assert_eq!(read_sync_share(&s), (0x7e, true));
        write_sync_share(&mut s, 0, false);
        assert_eq!(read_sync_share(&s), (0, false));
        assert!(!read_notify_command(&s));
        s[NOTIFY_COMMAND_OFFSET] = 1;
        assert!(read_notify_command(&s));
        assert!(!read_correct_kana_lock(&s));
        s[CORRECT_KANA_LOCK_OFFSET] = 1;
        assert!(read_correct_kana_lock(&s));
        // 同期キーを書いても、ほかの 2 つは変わらない
        write_sync_share(&mut s, 0x7e, false);
        assert!(read_notify_command(&s));
        assert!(read_correct_kana_lock(&s));
    }

    #[test]
    fn command_and_name_roundtrip() {
        let h = Header {
            kind: Kind::Command,
            cause: 0,
            thread_id: 7,
            hwnd: 0x10,
            flags: 0x111,
        };
        let mut buf = [0u8; MAX_SIZE];
        let n = write_command(&mut buf, &h, 0x0001_0002, u64::MAX);
        let got = Notify::from_bytes(&buf[..n]).unwrap();
        assert_eq!(got.header, h);
        assert_eq!(got.params, (0x0001_0002, u64::MAX));
        assert_eq!(Notify::from_bytes(&buf[..n - 1]), None);

        let h = Header {
            kind: Kind::Name,
            ..h
        };
        let n = write_focus(&mut buf, &h, b"a.exe:Edit", b"a.exe:x");
        let got = Notify::from_bytes(&buf[..n]).unwrap();
        assert_eq!(got.header.kind, Kind::Name);
        assert_eq!(got.class, "a.exe:Edit");
        assert_eq!(got.title, "a.exe:x");
    }

    #[test]
    fn focus_roundtrip_and_truncation() {
        let h = Header {
            kind: Kind::Focus,
            cause: 20,
            thread_id: 7,
            hwnd: 0x10,
            flags: 0,
        };
        let mut buf = [0u8; MAX_SIZE];
        let n = write_focus(
            &mut buf,
            &h,
            "notepad.exe:Notepad:Edit".as_bytes(),
            "無題 - メモ帳".as_bytes(),
        );
        let got = Notify::from_bytes(&buf[..n]).unwrap();
        assert_eq!(got.header, h);
        assert_eq!(got.class, "notepad.exe:Notepad:Edit");
        assert_eq!(got.title, "無題 - メモ帳");
        // 長すぎる名前は切る
        let long = vec![b'x'; MAX_NAME + 50];
        let n = write_focus(&mut buf, &h, &long, &long);
        assert_eq!(n, MAX_SIZE);
        let got = Notify::from_bytes(&buf[..n]).unwrap();
        assert_eq!(got.class.len(), MAX_NAME);
        // 長さが合わなければ読まない
        assert_eq!(Notify::from_bytes(&buf[..n - 1]), None);
    }
}
