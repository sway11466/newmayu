//! レジストリの Scancode Map の中身（doc/backlog.md feature-23。yamy に無い）。
//!
//! Windows は、レジストリの `HKLM\SYSTEM\CurrentControlSet\Control\Keyboard Layout` の
//! `Scancode Map` に書かれた対応表どおりに、キーのスキャンコードを入れ替える（起動時に読むので、
//! 書き換えは再起動で効く）。ここは、その値のバイト列と入替の並びを行き来させるだけで、
//! OS には触れない（読み書きは [`crate::keyedit`]）。
//!
//! バイト列（数は下位バイトが先）:
//!
//! ```text
//! 版 (4 バイト, 0)  フラグ (4 バイト, 0)  個数 (4 バイト。終わりの印も数える)
//! 入替 × n: 入替先 (2 バイト)  押すキー (2 バイト)
//! 終わりの印 (4 バイト, 0)
//! ```
//!
//! スキャンコードの 2 バイトは、下位がコード、上位が接頭辞（`E0`・`E1`。無ければ 0）。
//! 入替先が 0 なら、そのキーを無効にする。

use crate::model::{Key, ScanPrefix};

/// 入替 1 つ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// 押すキー。
    pub from: Key,
    /// 入替先。`None` はキーを無効にする。
    pub to: Option<Key>,
}

const HEADER: usize = 12;

fn word(key: Key) -> Option<u16> {
    let [c] = key.codes() else {
        return None;
    };
    let prefix: u16 = match c.prefix {
        ScanPrefix::None => 0,
        ScanPrefix::E0 => 0xe0,
        ScanPrefix::E1 => 0xe1,
    };
    Some(prefix << 8 | c.code as u16)
}

fn key(word: u16) -> Option<Key> {
    let prefix = match word >> 8 {
        0 => ScanPrefix::None,
        0xe0 => ScanPrefix::E0,
        0xe1 => ScanPrefix::E1,
        _ => return None,
    };
    Some(Key::new(prefix, (word & 0xff) as u8))
}

/// このキーを Scancode Map に書けるか（スキャンコードが 1 つのキー）。
pub fn writable(key: Key) -> bool {
    word(key).is_some_and(|w| w != 0)
}

/// 値のバイト列を入替の並びにする。形が違えば `None`。
pub fn parse(bytes: &[u8]) -> Option<Vec<Entry>> {
    if bytes.len() < HEADER + 4 {
        return None;
    }
    let count = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize;
    let body = &bytes[HEADER..];
    if count == 0 || body.len() < count * 4 {
        return None;
    }
    let mut out = Vec::new();
    for [to0, to1, from0, from1] in body.as_chunks::<4>().0.iter().take(count - 1) {
        let to = u16::from_le_bytes([*to0, *to1]);
        let from = u16::from_le_bytes([*from0, *from1]);
        out.push(Entry {
            from: key(from)?,
            to: if to == 0 { None } else { Some(key(to)?) },
        });
    }
    Some(out)
}

/// 入替の並びを値のバイト列にする。書けないキーがあれば `None`。
pub fn build(entries: &[Entry]) -> Option<Vec<u8>> {
    let mut out = vec![0u8; 8];
    out.extend((entries.len() as u32 + 1).to_le_bytes());
    for e in entries {
        let to = match e.to {
            Some(k) => word(k).filter(|w| *w != 0)?,
            None => 0,
        };
        out.extend(to.to_le_bytes());
        out.extend(word(e.from).filter(|w| *w != 0)?.to_le_bytes());
    }
    out.extend([0u8; 4]);
    Some(out)
}

/// `from` の入替先。入替が無ければ `None`。
pub fn find(entries: &[Entry], from: Key) -> Option<&Entry> {
    entries.iter().find(|e| e.from == from)
}

/// `from` の入替を `to` にする。無ければ最後に足す。
pub fn set(entries: &mut Vec<Entry>, from: Key, to: Option<Key>) {
    match entries.iter_mut().find(|e| e.from == from) {
        Some(e) => e.to = to,
        None => entries.push(Entry { from, to }),
    }
}

/// `from` の入替を消す。
pub fn remove(entries: &mut Vec<Entry>, from: Key) {
    entries.retain(|e| e.from != from);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 英数 → 左 Ctrl、テンキーの 0 → 右 Ctrl。
    const SAMPLE: [u8; 24] = [
        0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0x1d, 0, 0x3a, 0, 0x1d, 0xe0, 0x52, 0, 0, 0, 0, 0,
    ];

    fn sample() -> Vec<Entry> {
        vec![
            Entry {
                from: Key::plain(0x3a),
                to: Some(Key::plain(0x1d)),
            },
            Entry {
                from: Key::plain(0x52),
                to: Some(Key::e0(0x1d)),
            },
        ]
    }

    #[test]
    fn parse_reads_each_swap() {
        assert_eq!(parse(&SAMPLE), Some(sample()));
    }

    #[test]
    fn build_writes_the_same_bytes_as_it_read() {
        assert_eq!(build(&sample()), Some(SAMPLE.to_vec()));
    }

    #[test]
    fn a_swap_to_zero_disables_the_key() {
        let bytes = [
            0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0x3a, 0, 0, 0, 0, 0,
        ];
        let entries = vec![Entry {
            from: Key::plain(0x3a),
            to: None,
        }];
        assert_eq!(parse(&bytes), Some(entries.clone()));
        assert_eq!(build(&entries), Some(bytes.to_vec()));
    }

    #[test]
    fn no_swaps_is_only_the_terminator() {
        let bytes = build(&[]).unwrap();
        assert_eq!(bytes, [0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(parse(&bytes), Some(Vec::new()));
    }

    #[test]
    fn parse_refuses_bytes_shorter_than_the_count_says() {
        assert_eq!(parse(&SAMPLE[..20]), None);
        assert_eq!(parse(&[]), None);
    }

    #[test]
    fn a_key_of_two_scan_codes_cannot_be_written() {
        let pause = Key::plain(0x1d).concat(Key::plain(0x45)).unwrap();
        assert!(!writable(pause));
        assert_eq!(
            build(&[Entry {
                from: pause,
                to: None
            }]),
            None
        );
    }

    #[test]
    fn set_replaces_the_swap_of_the_same_key() {
        let mut entries = sample();
        set(&mut entries, Key::plain(0x3a), Some(Key::plain(0x01)));
        assert_eq!(entries.len(), 2);
        assert_eq!(
            find(&entries, Key::plain(0x3a)).and_then(|e| e.to),
            Some(Key::plain(0x01))
        );
    }

    #[test]
    fn set_adds_a_swap_of_a_new_key() {
        let mut entries = sample();
        set(&mut entries, Key::plain(0x3b), Some(Key::plain(0x3c)));
        assert_eq!(entries.len(), 3);
    }

    #[test]
    fn remove_drops_only_that_key() {
        let mut entries = sample();
        remove(&mut entries, Key::plain(0x3a));
        assert_eq!(entries, sample()[1..]);
    }
}
