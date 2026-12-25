//! キーボードの絵に出す中身（doc/backlog.md feature-22）。
//!
//! あるキーマップで、あるキーを修飾キーなしで押したら何が起きるかを答える。
//! たどる順はエンジンと同じ（`def subst` → キーマップ → `&KeymapParent` で親）。
//! 鍵の状態（IME・NumLock など）は全部オフとして引く。OS には触れない。

use crate::describe;
use crate::layout::{Layout, Rect, Show};
use crate::model::{
    Action, BasicMod, Config, Edge, EdgeSpec, Key, KeymapId, LockSpec, LockState, ModSpec,
    ModState, ScanPrefix,
};

/// キーの上に出すもの。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// 割り当てが無い。そのキー自身。
    Itself,
    /// 別のキー 1 つに変わる。中身はそのキーの名前。
    Key(String),
    /// それ以外（修飾キー付きのキー、複数のキー、関数）。マークを出す。中身は `.mayu` に近い形の右辺。
    Marked(String),
}

/// 割り当てがどこに書かれていたか。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// このキーマップの `key`（か、キーマップの既定動作）。
    Keymap(KeymapId),
    /// `def subst`。
    Subst,
}

/// キー 1 つ分の表示。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyView {
    pub shown: Shown,
    /// `Shown::Itself` のときは `None`。
    pub origin: Option<Origin>,
}

/// 親をたどる深さの上限（循環で止まらなくなるのを防ぐ）。
const MAX_DEPTH: usize = 64;

/// 画面で選べるキーマップ。`Global` と、`window` で書いたもの。定義順。
pub fn selectable(config: &Config) -> Vec<KeymapId> {
    config
        .keymaps
        .iter()
        .enumerate()
        .filter(|(i, k)| *i == 0 || k.window.is_some())
        .map(|(i, _)| KeymapId(i))
        .collect()
}

/// `keymap` で `key` を修飾キーなしで押したときの表示。
pub fn view(config: &Config, keymap: KeymapId, key: Key) -> KeyView {
    let mut state = ModState::empty();
    let mut locks = LockState::empty();
    let mut looked = key;
    // def subst が当たらなかったとき・割り当てが無かったときの表示
    let mut fallback = KeyView {
        shown: Shown::Itself,
        origin: None,
    };
    if let Some(s) = config.substitute(key, state, locks, Edge::Down) {
        looked = s.to_key;
        state = s.to_mods.apply(state);
        locks = s.to_locks.apply(locks);
        let name = config.key_name(looked);
        let shown = if state == ModState::empty() {
            Shown::Key(name)
        } else {
            let mods = ModSpec::from_state(state);
            Shown::Marked(describe::modified_key_text(
                &name,
                mods,
                EdgeSpec::Both,
                LockSpec::any(),
            ))
        };
        fallback = KeyView {
            shown,
            origin: Some(Origin::Subst),
        };
    }

    let mut id = keymap;
    for _ in 0..MAX_DEPTH {
        let km = config.keymap(id);
        let (actions, text) = match km.search(looked, state, locks, Edge::Down) {
            Some(a) => (a.actions.as_slice(), a.text.as_str()),
            None => (km.default_actions.as_slice(), km.default_text.as_str()),
        };
        match actions {
            [Action::KeymapParent] => match km.parent {
                Some(p) => id = p,
                None => return fallback,
            },
            [Action::OtherWindowClass] | [Action::Default] => return fallback,
            _ => {
                return KeyView {
                    shown: shown_of(config, actions, text),
                    origin: Some(Origin::Keymap(id)),
                };
            }
        }
    }
    fallback
}

/// 動作列の表示。別のキー 1 つ（修飾キーを押さない）ならそのキーの名前、それ以外はマーク。
fn shown_of(config: &Config, actions: &[Action], text: &str) -> Shown {
    if let [
        Action::Key {
            key,
            mods,
            edge: EdgeSpec::Both,
            ..
        },
    ] = actions
        && BasicMod::ALL.iter().all(|m| !mods.is_pressed(*m))
    {
        return Shown::Key(config.key_name(*key));
    }
    Shown::Marked(text.trim_end().to_string())
}

/// キーの色分け。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// 割り当てが無い。
    Plain,
    /// 選んだキーマップに書かれた割り当て。`Global` を選んでいるときの `def subst` も含む。
    Own,
    /// 親のキーマップから引き継いだ割り当て。ウィンドウ向けを選んでいるときの `def subst` も含む。
    Inherited,
    /// レジストリの Scancode Map の入替（Windows が入れ替える）。窓の側で重ねる。
    Registry,
}

/// 絵の上のキー 1 つに出す内容。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapScene {
    pub rect: Rect,
    pub extra: Option<Rect>,
    pub key: Key,
    /// キーに印字されている文字。
    pub legend: &'static str,
    pub shown: Shown,
    pub origin: Option<Origin>,
    pub tone: Tone,
}

/// 絵に出す内容の全部。`keymap` は選んだキーマップ。
pub fn scene(config: &Config, layout: &Layout, show: Show, keymap: KeymapId) -> Vec<CapScene> {
    layout
        .caps(show)
        .into_iter()
        .map(|cap| {
            let v = view(config, keymap, cap.key);
            let tone = match v.origin {
                None => Tone::Plain,
                Some(Origin::Keymap(id)) if id == keymap => Tone::Own,
                Some(Origin::Subst) if keymap == KeymapId(0) => Tone::Own,
                Some(_) => Tone::Inherited,
            };
            CapScene {
                rect: cap.rect,
                extra: cap.extra,
                key: cap.key,
                legend: cap.legend,
                shown: v.shown,
                origin: v.origin,
                tone,
            }
        })
        .collect()
}

/// 点（絵の長さの単位）の下にあるキー。`scene` の添字。
pub fn hit(scene: &[CapScene], x: i32, y: i32) -> Option<usize> {
    let inside = |r: &Rect| r.x <= x && x < r.x + r.w && r.y <= y && y < r.y + r.h;
    scene
        .iter()
        .position(|c| inside(&c.rect) || c.extra.as_ref().is_some_and(inside))
}

/// キーを選んだとき・マウスを載せたときに見せる説明。項目ごとに分けて持つ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detail {
    /// キーに印字されている文字。
    pub legend: String,
    /// スキャンコード。`.mayu` の `def key` と同じ書き方。
    pub scan: String,
    /// 割り当ての中身。無ければ空。
    pub assigned: String,
    /// どこに書かれた割り当てか。
    pub method: String,
    pub tone: Tone,
}

pub fn detail(config: &Config, cap: &CapScene) -> Detail {
    let assigned = match &cap.shown {
        Shown::Itself => String::new(),
        Shown::Key(s) | Shown::Marked(s) => s.clone(),
    };
    let method = match cap.origin {
        None => "割り当てなし".to_string(),
        Some(Origin::Keymap(id)) => format!("{} に書かれた割り当て", config.keymap(id).name),
        Some(Origin::Subst) => "def subst".to_string(),
    };
    Detail {
        legend: cap.legend.to_string(),
        scan: scan_text(cap.key),
        assigned,
        method,
        tone: cap.tone,
    }
}

/// スキャンコードの列を `.mayu` の書き方にする（`0x1e`、`E0-0x48`、`E1-0x1d 0x45`）。
fn scan_text(key: Key) -> String {
    key.codes()
        .iter()
        .map(|c| {
            let prefix = match c.prefix {
                ScanPrefix::None => "",
                ScanPrefix::E0 => "E0-",
                ScanPrefix::E1 => "E1-",
            };
            format!("{prefix}0x{:02x}", c.code)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::config::parser::load_str;

    const KEYS: &str = "
        def key A = 0x1e
        def key B = 0x30
        def key H = 0x23
        def key LShift = 0x2a
        def key LControl = 0x1d
        def mod shift = LShift
        def mod control = LControl
    ";
    const A: Key = Key::plain(0x1e);
    const B: Key = Key::plain(0x30);

    const GLOBAL: KeymapId = KeymapId(0);

    fn load(body: &str) -> Config {
        let src = format!("{KEYS}\n{body}");
        match load_str(&src, "test", Path::new(".")) {
            Ok(c) => c,
            Err(e) => panic!("{e}"),
        }
    }

    fn id_of(c: &Config, name: &str) -> KeymapId {
        KeymapId(c.keymaps.iter().position(|k| k.name == name).unwrap())
    }

    #[test]
    fn unassigned_key_shows_itself() {
        let c = load("");

        let v = view(&c, GLOBAL, A);

        assert_eq!(
            v,
            KeyView {
                shown: Shown::Itself,
                origin: None
            }
        );
    }

    #[test]
    fn key_changed_to_one_key_shows_that_key() {
        // key A = B
        let c = load("key A = B");

        let v = view(&c, GLOBAL, A);

        assert_eq!(
            v,
            KeyView {
                shown: Shown::Key("B".into()),
                origin: Some(Origin::Keymap(GLOBAL))
            }
        );
    }

    #[test]
    fn key_with_modifier_is_marked() {
        // key A = C-B
        let c = load("key A = C-B");

        let v = view(&c, GLOBAL, A);

        assert_eq!(v.shown, Shown::Marked("C-B".into()));
    }

    #[test]
    fn sequence_of_keys_is_marked() {
        // key A = B H
        let c = load("key A = B H");

        let v = view(&c, GLOBAL, A);

        assert_eq!(v.shown, Shown::Marked("B H".into()));
    }

    #[test]
    fn function_is_marked() {
        // key A = &Ignore
        let c = load("key A = &Ignore");

        let v = view(&c, GLOBAL, A);

        assert_eq!(v.shown, Shown::Marked("&Ignore".into()));
    }

    #[test]
    fn assignment_with_modifier_on_the_left_is_not_shown() {
        // key C-A = B
        let c = load("key C-A = B");

        let v = view(&c, GLOBAL, A);

        assert_eq!(v.shown, Shown::Itself);
    }

    const WINDOW: &str = "key B = H
        window Note /notepad/ : Global
         key A = H";

    #[test]
    fn window_keymap_shows_its_own_assignment() {
        // window Note /notepad/ : Global
        //  key A = H
        let c = load(WINDOW);
        let note = id_of(&c, "Note");

        let v = view(&c, note, A);

        assert_eq!(
            v,
            KeyView {
                shown: Shown::Key("H".into()),
                origin: Some(Origin::Keymap(note))
            }
        );
    }

    #[test]
    fn window_keymap_shows_the_assignment_inherited_from_its_parent() {
        // key B = H
        // window Note /notepad/ : Global
        let c = load(WINDOW);
        let note = id_of(&c, "Note");

        let v = view(&c, note, B);

        assert_eq!(
            v,
            KeyView {
                shown: Shown::Key("H".into()),
                origin: Some(Origin::Keymap(GLOBAL))
            }
        );
    }

    #[test]
    fn subst_shows_the_key_it_changes_to() {
        // def subst A = B
        let c = load("def subst A = B");

        let v = view(&c, GLOBAL, A);

        assert_eq!(
            v,
            KeyView {
                shown: Shown::Key("B".into()),
                origin: Some(Origin::Subst)
            }
        );
    }

    #[test]
    fn subst_is_applied_before_the_keymap() {
        // def subst A = B
        // key B = H
        let c = load("def subst A = B\nkey B = H");

        let v = view(&c, GLOBAL, A);

        assert_eq!(
            v,
            KeyView {
                shown: Shown::Key("H".into()),
                origin: Some(Origin::Keymap(GLOBAL))
            }
        );
    }

    #[test]
    fn subst_to_a_key_with_a_modifier_is_marked() {
        // def subst *A = S-*B
        let c = load("def subst *A = S-*B");

        let v = view(&c, GLOBAL, A);

        assert_eq!(
            v,
            KeyView {
                shown: Shown::Marked("S-B".into()),
                origin: Some(Origin::Subst)
            }
        );
    }

    #[test]
    fn swap_written_with_asterisks_shows_that_key() {
        // key *A = *B
        let c = load("key *A = *B");

        let v = view(&c, GLOBAL, A);

        assert_eq!(
            v,
            KeyView {
                shown: Shown::Key("B".into()),
                origin: Some(Origin::Keymap(GLOBAL))
            }
        );
    }

    #[test]
    fn default_in_a_window_keymap_hides_the_parent_assignment() {
        // key A = B
        // window Note /notepad/ : Global
        //  key A = &Default
        let c = load(
            "key A = B
window Note /notepad/ : Global
 key A = &Default",
        );
        let note = id_of(&c, "Note");

        let v = view(&c, note, A);

        assert_eq!(
            v,
            KeyView {
                shown: Shown::Itself,
                origin: None
            }
        );
    }

    #[test]
    fn selectable_keymaps_are_global_and_window_ones() {
        // keymap Sub
        // window Note /notepad/ : Global
        let c = load("keymap Sub\nwindow Note /notepad/ : Global");

        let ids = selectable(&c);

        assert_eq!(ids, vec![GLOBAL, id_of(&c, "Note")]);
    }

    // ---- 絵に出す内容 ----

    use crate::layout::jis109;

    const ALL: Show = Show {
        nav: true,
        numpad: true,
    };

    fn cap_of(scene: &[CapScene], legend: &str) -> CapScene {
        scene.iter().find(|c| c.legend == legend).unwrap().clone()
    }

    #[test]
    fn scene_has_one_entry_per_shown_key() {
        let c = load("");

        let s = scene(&c, &jis109(), ALL, GLOBAL);

        assert_eq!(s.len(), 109);
    }

    #[test]
    fn scene_leaves_out_hidden_blocks() {
        let c = load("");
        let show = Show {
            nav: false,
            numpad: false,
        };

        let s = scene(&c, &jis109(), show, GLOBAL);

        assert_eq!(s.len(), 79);
    }

    #[test]
    fn scene_puts_the_assignment_on_the_key() {
        // key A = B
        let c = load("key A = B");

        let a = cap_of(&scene(&c, &jis109(), ALL, GLOBAL), "A");

        assert_eq!(a.rect, Rect::new(7, 14, 4, 4));
        assert_eq!(a.shown, Shown::Key("B".into()));
    }

    #[test]
    fn unassigned_key_is_plain() {
        let c = load("");

        let a = cap_of(&scene(&c, &jis109(), ALL, GLOBAL), "A");

        assert_eq!(a.tone, Tone::Plain);
    }

    #[test]
    fn assignment_in_the_selected_keymap_is_own() {
        // window Note /notepad/ : Global
        //  key A = H
        let c = load(WINDOW);
        let note = id_of(&c, "Note");

        let a = cap_of(&scene(&c, &jis109(), ALL, note), "A");

        assert_eq!(a.tone, Tone::Own);
    }

    #[test]
    fn assignment_from_the_parent_is_inherited() {
        // key B = H
        // window Note /notepad/ : Global
        let c = load(WINDOW);
        let note = id_of(&c, "Note");

        let b = cap_of(&scene(&c, &jis109(), ALL, note), "B");

        assert_eq!(b.tone, Tone::Inherited);
    }

    #[test]
    fn subst_is_own_in_global() {
        // def subst A = B
        let c = load("def subst A = B");

        let a = cap_of(&scene(&c, &jis109(), ALL, GLOBAL), "A");

        assert_eq!(a.tone, Tone::Own);
    }

    #[test]
    fn subst_is_inherited_in_a_window_keymap() {
        // def subst A = B
        // window Note /notepad/ : Global
        let c = load(
            "def subst A = B
window Note /notepad/ : Global",
        );
        let note = id_of(&c, "Note");

        let a = cap_of(&scene(&c, &jis109(), ALL, note), "A");

        assert_eq!(a.tone, Tone::Inherited);
    }

    #[test]
    fn hit_finds_the_key_under_the_point() {
        let c = load("");
        let s = scene(&c, &jis109(), ALL, GLOBAL);

        let i = hit(&s, 8, 15).unwrap();

        assert_eq!(s[i].legend, "A");
    }

    #[test]
    fn hit_finds_the_lower_part_of_enter() {
        let c = load("");
        let s = scene(&c, &jis109(), ALL, GLOBAL);

        let i = hit(&s, 56, 16).unwrap();

        assert_eq!(s[i].legend, "Enter");
    }

    #[test]
    fn hit_between_blocks_is_nothing() {
        let c = load("");
        let s = scene(&c, &jis109(), ALL, GLOBAL);

        assert_eq!(hit(&s, 60, 15), None);
    }

    #[test]
    fn detail_of_an_unassigned_key() {
        let c = load("");

        let a = cap_of(&scene(&c, &jis109(), ALL, GLOBAL), "A");

        assert_eq!(
            detail(&c, &a),
            Detail {
                legend: "A".to_string(),
                scan: "0x1e".to_string(),
                assigned: String::new(),
                method: "割り当てなし".to_string(),
                tone: Tone::Plain,
            }
        );
    }

    #[test]
    fn detail_of_a_key_changed_to_one_key() {
        // key A = B
        let c = load("key A = B");

        let a = cap_of(&scene(&c, &jis109(), ALL, GLOBAL), "A");

        let d = detail(&c, &a);
        assert_eq!(d.assigned, "B");
        assert_eq!(d.method, "Global に書かれた割り当て");
        assert_eq!(d.tone, Tone::Own);
    }

    #[test]
    fn detail_of_a_marked_key_shows_the_whole_right_side() {
        // window Note /notepad/ : Global
        //  key A = B H
        let c = load(
            "window Note /notepad/ : Global
key A = B H",
        );
        let note = id_of(&c, "Note");

        let a = cap_of(&scene(&c, &jis109(), ALL, note), "A");

        let d = detail(&c, &a);
        assert_eq!(d.assigned, "B H");
        assert_eq!(d.method, "Note に書かれた割り当て");
    }

    #[test]
    fn detail_of_an_inherited_key_has_the_inherited_tone() {
        // key A = B
        // window Note /notepad/ : Global
        let c = load(
            "key A = B
window Note /notepad/ : Global",
        );
        let note = id_of(&c, "Note");

        let a = cap_of(&scene(&c, &jis109(), ALL, note), "A");

        let d = detail(&c, &a);
        assert_eq!(d.method, "Global に書かれた割り当て");
        assert_eq!(d.tone, Tone::Inherited);
    }

    #[test]
    fn detail_of_a_subst() {
        // def subst A = B
        let c = load("def subst A = B");

        let a = cap_of(&scene(&c, &jis109(), ALL, GLOBAL), "A");

        let d = detail(&c, &a);
        assert_eq!(d.assigned, "B");
        assert_eq!(d.method, "def subst");
    }

    #[test]
    fn detail_scan_code_with_e0_prefix() {
        let c = load("");

        let up = cap_of(&scene(&c, &jis109(), ALL, GLOBAL), "↑");

        assert_eq!(detail(&c, &up).scan, "E0-0x48");
    }

    #[test]
    fn detail_scan_code_of_two_codes() {
        let c = load("");

        let pause = cap_of(&scene(&c, &jis109(), ALL, GLOBAL), "Pause");

        assert_eq!(detail(&c, &pause).scan, "E1-0x1d 0x45");
    }
}
