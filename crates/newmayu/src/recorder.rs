//! キーの記録（doc/backlog.md feature-23。yamy に無い）。
//!
//! 画面の入力欄で、実際に押したキーの並びをストローク（[`Stroke`]）にする。OS には触れない。
//!
//! - 修飾キーを押しながらのキーは 1 打（`C-x`）。修飾キーだけを押して離すと、そのキー 1 打（`LAlt`）
//! - どのキーが修飾キーかは、対象のキーマップの `mod` で決まる（無変換を Alt にしていれば `A-`）
//! - `def subst` を当てた後のキーで記録する（キーマップはその後のキーで引かれるため）。
//!   `def subst` の左辺を記録するときだけ当てない
//! - Enter の長押しは確定、Esc の長押しは取り消し。短く押した Enter・Esc はキーとして入る

use crate::engine::Input;
use crate::keytable::Stroke;
use crate::model::{BasicMod, Config, Edge, Key, Keymap, LockState, ModState};

/// 長押しと見なす時間（ミリ秒）。
pub const HOLD_MS: u64 = 700;

const ENTER: Key = Key::plain(0x1c);
const ESC: Key = Key::plain(0x01);

/// キーを 1 つ渡した結果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    /// ストロークが増えた（か入れ替わった）。
    Changed,
    /// Enter の長押し。確定する。
    Confirm,
    /// Esc の長押し。取り消す。
    Cancel,
}

pub struct Recorder {
    /// 押されている物理キー。
    held: Vec<Key>,
    strokes: Vec<Stroke>,
    /// 長押しかどうかを見ている Enter・Esc と、押した時刻。
    hold: Option<(Key, u64)>,
    /// 押されてから他のキーが押されていない修飾キー。
    tap: Option<Key>,
    /// 最後の 1 打だけを残す（キー入替の欄）。
    single: bool,
    /// `def subst` を当てる。
    subst: bool,
}

impl Recorder {
    pub fn new(single: bool, subst: bool) -> Recorder {
        Recorder {
            held: Vec::new(),
            strokes: Vec::new(),
            hold: None,
            tap: None,
            single,
            subst,
        }
    }

    pub fn strokes(&self) -> &[Stroke] {
        &self.strokes
    }

    pub fn clear(&mut self) {
        self.strokes.clear();
    }

    /// `def subst` を当てた後のキー（修飾キーかどうかを見る用。修飾の条件は見ない）。
    fn looked(&self, config: &Config, key: Key) -> Key {
        if !self.subst {
            return key;
        }
        config
            .substitute(key, ModState::empty(), LockState::empty(), Edge::Down)
            .map_or(key, |s| s.to_key)
    }

    fn push(&mut self, config: &Config, keymap: &Keymap, key: Key) {
        let mut state = ModState::empty();
        for k in self.held.iter().filter(|k| **k != key) {
            if let Some(m) = keymap.modifier_of(self.looked(config, *k)) {
                state.set(m, true);
            }
        }
        let mut to = key;
        if self.subst
            && let Some(s) = config.substitute(key, state, LockState::empty(), Edge::Down)
        {
            to = s.to_key;
            state = s.to_mods.apply(state);
        }
        let mods: Vec<BasicMod> = BasicMod::ALL
            .into_iter()
            .filter(|m| state.contains(*m))
            .collect();
        if self.single {
            self.strokes.clear();
        }
        self.strokes.push(Stroke::new(&mods, to));
    }

    /// キーの押し・離しを 1 つ渡す。`now` はミリ秒の時刻。
    pub fn feed(&mut self, config: &Config, keymap: &Keymap, input: Input, now: u64) -> Outcome {
        let key = input.key;
        match input.edge {
            Edge::Down => {
                if self.held.contains(&key) {
                    // 押しっぱなしの繰り返し
                    return self.tick(now);
                }
                self.held.push(key);
                if key == ENTER || key == ESC {
                    self.hold = Some((key, now));
                    self.tap = None;
                    return Outcome::Nothing;
                }
                if keymap.modifier_of(self.looked(config, key)).is_some() {
                    self.tap = Some(key);
                    return Outcome::Nothing;
                }
                self.tap = None;
                self.push(config, keymap, key);
                Outcome::Changed
            }
            Edge::Up => {
                let Some(pos) = self.held.iter().position(|k| *k == key) else {
                    return Outcome::Nothing;
                };
                self.held.remove(pos);
                if self.hold.is_some_and(|(k, _)| k == key) {
                    self.hold = None;
                    self.push(config, keymap, key);
                    return Outcome::Changed;
                }
                if self.tap == Some(key) {
                    self.tap = None;
                    if self.single {
                        self.strokes.clear();
                    }
                    let to = self.looked(config, key);
                    self.strokes.push(Stroke::new(&[], to));
                    return Outcome::Changed;
                }
                Outcome::Nothing
            }
        }
    }

    /// 時刻だけを進める。Enter・Esc を押したまま [`HOLD_MS`] 経ったら確定・取り消し。
    pub fn tick(&mut self, now: u64) -> Outcome {
        match self.hold {
            Some((key, since)) if now.saturating_sub(since) >= HOLD_MS => {
                self.hold = None;
                if key == ENTER {
                    Outcome::Confirm
                } else {
                    Outcome::Cancel
                }
            }
            _ => Outcome::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::config::parser::load_str;
    use crate::keytable::strokes_text;

    const KEYS: &str = "def key A = 0x1e
def key B = 0x30
def key F = 0x21
def key K = 0x25
def key X = 0x2d
def key Esc = 0x01
def key Enter = 0x1c
def key 無変換 = 0x7b
def key LControl = 0x1d
def key LAlt = 0x38
def mod control = LControl
def mod alt = LAlt
";
    const A: Key = Key::plain(0x1e);
    const F: Key = Key::plain(0x21);
    const K: Key = Key::plain(0x25);
    const X: Key = Key::plain(0x2d);
    const MUHENKAN: Key = Key::plain(0x7b);
    const LCONTROL: Key = Key::plain(0x1d);
    const LALT: Key = Key::plain(0x38);

    fn config(body: &str) -> Config {
        load_str(&format!("{KEYS}{body}"), "t", Path::new(".")).unwrap()
    }

    /// 入力を 10 ミリ秒おきに渡し、結果と記録の文字列を返す。
    fn run(c: &Config, r: &mut Recorder, inputs: &[Input]) -> (Vec<Outcome>, String) {
        let outcomes = inputs
            .iter()
            .enumerate()
            .map(|(i, input)| {
                r.feed(
                    c,
                    c.keymap(crate::model::KeymapId(0)),
                    *input,
                    i as u64 * 10,
                )
            })
            .collect();
        (outcomes, strokes_text(c, r.strokes()))
    }

    fn tap(key: Key) -> [Input; 2] {
        [Input::down(key), Input::up(key)]
    }

    #[test]
    fn a_key_is_one_stroke() {
        let c = config("");
        let mut r = Recorder::new(false, true);
        let (o, text) = run(&c, &mut r, &tap(A));
        assert_eq!(o, vec![Outcome::Changed, Outcome::Nothing]);
        assert_eq!(text, "A");
    }

    #[test]
    fn a_key_with_a_modifier_held_and_then_a_key_are_two_strokes() {
        let c = config("");
        let mut r = Recorder::new(false, true);
        let inputs = [
            Input::down(LCONTROL),
            Input::down(X),
            Input::up(X),
            Input::up(LCONTROL),
            Input::down(K),
            Input::up(K),
        ];
        assert_eq!(run(&c, &mut r, &inputs).1, "C-X K");
    }

    #[test]
    fn a_modifier_pressed_alone_is_its_own_stroke() {
        // LAlt f（メニューをキーでたどる）
        let c = config("");
        let mut r = Recorder::new(false, true);
        let inputs = [tap(LALT), tap(F)].concat();
        assert_eq!(run(&c, &mut r, &inputs).1, "LAlt F");
    }

    #[test]
    fn a_key_made_a_modifier_by_mod_counts_as_that_modifier() {
        // mod alt += 無変換
        let c = config("mod alt += 無変換\n");
        let mut r = Recorder::new(false, true);
        let inputs = [
            Input::down(MUHENKAN),
            Input::down(F),
            Input::up(F),
            Input::up(MUHENKAN),
        ];
        assert_eq!(run(&c, &mut r, &inputs).1, "A-F");
    }

    #[test]
    fn def_subst_is_applied() {
        // def subst *A = *B
        let c = config("def subst *A = *B\n");
        let mut r = Recorder::new(false, true);
        assert_eq!(run(&c, &mut r, &tap(A)).1, "B");
    }

    #[test]
    fn def_subst_is_not_applied_when_recording_its_left_side() {
        let c = config("def subst *A = *B\n");
        let mut r = Recorder::new(false, false);
        assert_eq!(run(&c, &mut r, &tap(A)).1, "A");
    }

    #[test]
    fn single_keeps_only_the_last_stroke() {
        let c = config("");
        let mut r = Recorder::new(true, true);
        let inputs = [tap(A), tap(F)].concat();
        assert_eq!(run(&c, &mut r, &inputs).1, "F");
    }

    #[test]
    fn a_short_enter_is_a_stroke() {
        let c = config("");
        let mut r = Recorder::new(false, true);
        let (o, text) = run(&c, &mut r, &tap(ENTER));
        assert_eq!(o, vec![Outcome::Nothing, Outcome::Changed]);
        assert_eq!(text, "Enter");
    }

    #[test]
    fn enter_held_long_confirms_and_is_not_recorded() {
        let c = config("");
        let km = c.keymap(crate::model::KeymapId(0));
        let mut r = Recorder::new(false, true);
        assert_eq!(r.feed(&c, km, Input::down(ENTER), 0), Outcome::Nothing);
        // 押しっぱなしの繰り返し
        assert_eq!(r.feed(&c, km, Input::down(ENTER), 500), Outcome::Nothing);
        assert_eq!(r.feed(&c, km, Input::down(ENTER), 700), Outcome::Confirm);
        assert_eq!(r.feed(&c, km, Input::down(ENTER), 730), Outcome::Nothing);
        assert_eq!(r.feed(&c, km, Input::up(ENTER), 900), Outcome::Nothing);
        assert_eq!(r.strokes(), &[]);
    }

    #[test]
    fn esc_held_long_cancels_by_the_clock() {
        let c = config("");
        let km = c.keymap(crate::model::KeymapId(0));
        let mut r = Recorder::new(false, true);
        r.feed(&c, km, Input::down(ESC), 0);
        assert_eq!(r.tick(699), Outcome::Nothing);
        assert_eq!(r.tick(700), Outcome::Cancel);
    }
}
