//! マウス操作をキーとして扱う（`def option mouse-event`。yamy の `mouseDetour`）。
//!
//! マウスのフックに届いたボタン・ホイールを、E1 前置の仮のスキャンコードのキーに直す。
//! ボタンを押したまま、押した位置から `def option drag-threshold` より遠くへ動いたら
//! [`DRAG`] のキーを押し、ボタンを離すときに離す。
//!
//! `&MouseHook` を呼んだ後は、マウスの移動をホイールの回転や窓の移動に変える（[`MoveHook`]）。
//!
//! 何をキーにするかは [`Tracker`] が、移動を何に変えるかは [`MoveHook`] が決め、OS には触れない。
//! フックと設定をつなぐ [`configure`] / [`hook`] / [`drag_origin`] / [`set_move_hook`] /
//! [`move_action`] / [`window_moved`] だけが、プロセスに 1 つの状態を持つ。

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use windows::Win32::UI::WindowsAndMessaging::{
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

use crate::engine::Input;
use crate::model::{Key, MouseHookType, ScanPrefix};

/// 仮のスキャンコード（E1 前置）。同梱の 109.mayu / 104.mayu の `def key` と同じ番号。
pub const DRAG: u8 = 0;
pub const L_BUTTON: u8 = 1;
pub const R_BUTTON: u8 = 2;
pub const M_BUTTON: u8 = 3;
pub const WHEEL_FORWARD: u8 = 4;
pub const WHEEL_BACKWARD: u8 = 5;
pub const X_BUTTON1: u8 = 6;
pub const X_BUTTON2: u8 = 7;
pub const TILT_RIGHT: u8 = 8;
pub const TILT_LEFT: u8 = 9;

/// 仮のスキャンコードのキー。
pub const fn key(code: u8) -> Key {
    Key::new(ScanPrefix::E1, code)
}

/// マウス操作のキーなら、その仮のスキャンコード（E1 前置のスキャンコード 1 個のキー）。
pub fn code_of(key: Key) -> Option<u8> {
    match key.codes() {
        [sc] if sc.prefix == ScanPrefix::E1 => Some(sc.code),
        _ => None,
    }
}

/// マウスのフックに届いたもの。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    /// ボタンを押した。
    Down(u8),
    /// ボタンを離した。
    Up(u8),
    /// ホイールを 1 回まわした。
    Wheel(u8),
    Move,
}

impl Message {
    /// フックのメッセージ（`WM_…`）と `MSLLHOOKSTRUCT::mouseData` から。扱わないものは `None`。
    pub fn from_hook(message: u32, mouse_data: u32) -> Option<Message> {
        // ホイールは上位ワードが回した量（符号付き）。X ボタンは上位ワードがボタンの番号
        let negative = mouse_data & (1 << 31) != 0;
        let x_button = match mouse_data >> 16 {
            1 => Some(X_BUTTON1),
            2 => Some(X_BUTTON2),
            _ => None,
        };
        Some(match message {
            WM_LBUTTONDOWN => Message::Down(L_BUTTON),
            WM_LBUTTONUP => Message::Up(L_BUTTON),
            WM_RBUTTONDOWN => Message::Down(R_BUTTON),
            WM_RBUTTONUP => Message::Up(R_BUTTON),
            WM_MBUTTONDOWN => Message::Down(M_BUTTON),
            WM_MBUTTONUP => Message::Up(M_BUTTON),
            WM_XBUTTONDOWN => Message::Down(x_button?),
            WM_XBUTTONUP => Message::Up(x_button?),
            WM_MOUSEWHEEL if negative => Message::Wheel(WHEEL_BACKWARD),
            WM_MOUSEWHEEL => Message::Wheel(WHEEL_FORWARD),
            WM_MOUSEHWHEEL if negative => Message::Wheel(TILT_LEFT),
            WM_MOUSEHWHEEL => Message::Wheel(TILT_RIGHT),
            WM_MOUSEMOVE => Message::Move,
            _ => return None,
        })
    }
}

/// ボタンとドラッグの状態（yamy の `m_buttonPressed` / `m_dragging` / `m_msllHookCurrent`）。
#[derive(Debug)]
pub struct Tracker {
    pressed: bool,
    dragging: bool,
    /// 最後にボタンを押した位置。
    origin: (i32, i32),
}

impl Tracker {
    pub const fn new() -> Self {
        Tracker {
            pressed: false,
            dragging: false,
            origin: (0, 0),
        }
    }

    /// 1 つのマウス操作を、エンジンに渡すキーに直す。
    /// 2 つ目は、元の操作を OS へ流さない（握りつぶす）かどうか。
    pub fn feed(&mut self, message: Message, at: (i32, i32), threshold: i32) -> (Vec<Input>, bool) {
        match message {
            Message::Move => {
                let dx = i64::from(at.0) - i64::from(self.origin.0);
                let dy = i64::from(at.1) - i64::from(self.origin.1);
                let limit = i64::from(threshold) * i64::from(threshold);
                // 移動そのものは流す。しきい値を越えた最初の 1 回だけ Drag を押す
                if self.pressed && !self.dragging && threshold != 0 && limit < dx * dx + dy * dy {
                    self.dragging = true;
                    return (vec![Input::down(key(DRAG))], false);
                }
                (Vec::new(), false)
            }
            Message::Down(code) => {
                self.pressed = true;
                self.origin = at;
                (vec![Input::down(key(code))], true)
            }
            Message::Up(code) => {
                self.pressed = false;
                let mut inputs = Vec::new();
                if self.dragging {
                    self.dragging = false;
                    inputs.push(Input::up(key(DRAG)));
                }
                inputs.push(Input::up(key(code)));
                (inputs, true)
            }
            Message::Wheel(code) => (vec![Input::down(key(code)), Input::up(key(code))], true),
        }
    }

    /// ドラッグ中なら、ボタンを押した位置。
    pub fn drag_origin(&self) -> Option<(i32, i32)> {
        self.dragging.then_some(self.origin)
    }
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

/// `&MouseHook` の状態（yamy の `m_mouseHookType` / `m_mouseHookParam` / `m_mousePos` /
/// `m_hwndMouseHookTarget`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveHook {
    kind: MouseHookType,
    param: i32,
    /// 移動量を測る基準の位置。
    pos: (i32, i32),
    /// 動かす窓（HWND）。無ければ 0。
    target: isize,
}

/// マウスが動いたときにすること。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveAction {
    /// 何もしない。
    Pass,
    /// この量だけホイールを回し、移動は流さない。
    Wheel(i32),
    /// 窓を dx, dy だけ動かす。移動は流す。`mdi` なら MDI 子窓。
    WindowMove {
        target: isize,
        dx: i32,
        dy: i32,
        mdi: bool,
    },
}

impl MoveHook {
    pub const fn new() -> Self {
        MoveHook {
            kind: MouseHookType::None,
            param: 0,
            pos: (0, 0),
            target: 0,
        }
    }

    /// `&MouseHook(kind, param)` を呼んだ。`pos` はそのときのカーソルの位置。
    pub fn set(&mut self, kind: MouseHookType, param: i32, pos: (i32, i32), target: isize) {
        *self = MoveHook {
            kind,
            param,
            pos,
            target,
        };
    }

    /// マウスが `at` へ動いた。
    pub fn on_move(&self, at: (i32, i32)) -> MoveAction {
        let dx = at.0.wrapping_sub(self.pos.0);
        let dy = at.1.wrapping_sub(self.pos.1);
        match self.kind {
            MouseHookType::None => MoveAction::Pass,
            // 数は倍率。移動を流さないのでカーソルは基準の位置に居続ける
            MouseHookType::Wheel => MoveAction::Wheel(self.param.wrapping_mul(dy)),
            MouseHookType::WindowMove => MoveAction::WindowMove {
                target: self.target,
                dx,
                dy,
                mdi: self.param < 0,
            },
        }
    }

    /// 窓を動かせた。基準の位置を今の位置にする。
    pub fn moved(&mut self, at: (i32, i32)) {
        self.pos = at;
    }
}

impl Default for MoveHook {
    fn default() -> Self {
        Self::new()
    }
}

/// `def option mouse-event`。
static ENABLED: AtomicBool = AtomicBool::new(false);
/// `def option drag-threshold`。
static THRESHOLD: AtomicI32 = AtomicI32::new(0);
static TRACKER: Mutex<Tracker> = Mutex::new(Tracker::new());
static MOVE_HOOK: Mutex<MoveHook> = Mutex::new(MoveHook::new());

/// 読み込んだ設定の `def option mouse-event` / `drag-threshold` を効かせる。
pub fn configure(mouse_event: bool, drag_threshold: i32) {
    ENABLED.store(mouse_event, Ordering::Relaxed);
    THRESHOLD.store(drag_threshold, Ordering::Relaxed);
}

/// マウスのフックに届いた 1 イベントを、エンジンに渡すキーに直す。2 つ目は握りつぶすかどうか。
/// `def option mouse-event` が無ければ何もしない。
pub fn hook(message: u32, mouse_data: u32, at: (i32, i32)) -> (Vec<Input>, bool) {
    if !ENABLED.load(Ordering::Relaxed) {
        return (Vec::new(), false);
    }
    let Some(m) = Message::from_hook(message, mouse_data) else {
        return (Vec::new(), false);
    };
    let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
    tracker.feed(m, at, THRESHOLD.load(Ordering::Relaxed))
}

/// ドラッグ中なら、ボタンを押した位置。ボタンを押す出力が、ドラッグの始点から押し直すのに使う。
pub fn drag_origin() -> Option<(i32, i32)> {
    TRACKER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drag_origin()
}

/// `&MouseHook(kind, param)` を呼んだ。`pos` はそのときのカーソルの位置、`target` は動かす窓。
pub fn set_move_hook(kind: MouseHookType, param: i32, pos: (i32, i32), target: isize) {
    MOVE_HOOK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set(kind, param, pos, target);
}

/// マウスのフックに届いた 1 イベントで、`&MouseHook` がすること。
/// マウスの移動でなければ、また `def option mouse-event` が無ければ何もしない。
pub fn move_action(message: u32, at: (i32, i32)) -> MoveAction {
    if !ENABLED.load(Ordering::Relaxed) || message != WM_MOUSEMOVE {
        return MoveAction::Pass;
    }
    MOVE_HOOK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .on_move(at)
}

/// [`MoveAction::WindowMove`] の窓を動かせた。基準の位置を今の位置にする。
pub fn window_moved(at: (i32, i32)) {
    MOVE_HOOK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .moved(at);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down(code: u8) -> Input {
        Input::down(key(code))
    }
    fn up(code: u8) -> Input {
        Input::up(key(code))
    }

    #[test]
    fn hook_messages_become_buttons_and_wheels() {
        let m = Message::from_hook;
        assert_eq!(m(WM_LBUTTONDOWN, 0), Some(Message::Down(L_BUTTON)));
        assert_eq!(m(WM_LBUTTONUP, 0), Some(Message::Up(L_BUTTON)));
        assert_eq!(m(WM_RBUTTONDOWN, 0), Some(Message::Down(R_BUTTON)));
        assert_eq!(m(WM_MBUTTONUP, 0), Some(Message::Up(M_BUTTON)));
        assert_eq!(m(WM_XBUTTONDOWN, 1 << 16), Some(Message::Down(X_BUTTON1)));
        assert_eq!(m(WM_XBUTTONUP, 2 << 16), Some(Message::Up(X_BUTTON2)));
        // 知らない番号の X ボタンは扱わない
        assert_eq!(m(WM_XBUTTONDOWN, 3 << 16), None);
        let forward = 120u32 << 16;
        let backward = (-120i32 as u32) << 16;
        assert_eq!(
            m(WM_MOUSEWHEEL, forward),
            Some(Message::Wheel(WHEEL_FORWARD))
        );
        assert_eq!(
            m(WM_MOUSEWHEEL, backward),
            Some(Message::Wheel(WHEEL_BACKWARD))
        );
        assert_eq!(m(WM_MOUSEHWHEEL, forward), Some(Message::Wheel(TILT_RIGHT)));
        assert_eq!(m(WM_MOUSEHWHEEL, backward), Some(Message::Wheel(TILT_LEFT)));
        assert_eq!(m(WM_MOUSEMOVE, 0), Some(Message::Move));
        // ダブルクリックなど、ほかのメッセージは扱わない
        assert_eq!(m(0x0203, 0), None);
    }

    #[test]
    fn a_button_is_a_key_and_is_swallowed() {
        let mut t = Tracker::new();
        assert_eq!(
            t.feed(Message::Down(L_BUTTON), (10, 10), 0),
            (vec![down(L_BUTTON)], true)
        );
        assert_eq!(
            t.feed(Message::Up(L_BUTTON), (10, 10), 0),
            (vec![up(L_BUTTON)], true)
        );
    }

    #[test]
    fn a_wheel_turn_is_a_press_and_a_release() {
        let mut t = Tracker::new();
        assert_eq!(
            t.feed(Message::Wheel(WHEEL_FORWARD), (0, 0), 0),
            (vec![down(WHEEL_FORWARD), up(WHEEL_FORWARD)], true)
        );
    }

    #[test]
    fn moving_is_never_swallowed() {
        let mut t = Tracker::new();
        assert_eq!(t.feed(Message::Move, (500, 500), 5), (vec![], false));
    }

    #[test]
    fn drag_starts_beyond_the_threshold_and_ends_with_the_button() {
        let mut t = Tracker::new();
        t.feed(Message::Down(L_BUTTON), (100, 100), 5);
        // ちょうどしきい値では起きない
        assert_eq!(t.feed(Message::Move, (105, 100), 5), (vec![], false));
        assert_eq!(t.drag_origin(), None);
        // 越えたら 1 回だけ Drag を押す。移動は流す
        assert_eq!(
            t.feed(Message::Move, (104, 104), 5),
            (vec![down(DRAG)], false)
        );
        assert_eq!(t.drag_origin(), Some((100, 100)));
        assert_eq!(t.feed(Message::Move, (200, 200), 5), (vec![], false));
        // ボタンを離すと、先に Drag を離す
        assert_eq!(
            t.feed(Message::Up(L_BUTTON), (200, 200), 5),
            (vec![up(DRAG), up(L_BUTTON)], true)
        );
        assert_eq!(t.drag_origin(), None);
        // 離した後の移動では起きない
        assert_eq!(t.feed(Message::Move, (300, 300), 5), (vec![], false));
    }

    #[test]
    fn drag_never_starts_when_the_threshold_is_zero() {
        let mut t = Tracker::new();
        t.feed(Message::Down(L_BUTTON), (100, 100), 0);
        assert_eq!(t.feed(Message::Move, (900, 900), 0), (vec![], false));
    }

    #[test]
    fn a_wheel_turn_does_not_count_as_a_pressed_button() {
        let mut t = Tracker::new();
        t.feed(Message::Wheel(WHEEL_FORWARD), (100, 100), 5);
        assert_eq!(t.feed(Message::Move, (900, 900), 5), (vec![], false));
    }

    #[test]
    fn move_hook_does_nothing_until_it_is_set() {
        let h = MoveHook::new();
        assert_eq!(h.on_move((500, 500)), MoveAction::Pass);
    }

    #[test]
    fn wheel_hook_turns_the_vertical_move_into_a_wheel_turn() {
        let mut h = MoveHook::new();
        h.set(MouseHookType::Wheel, -5, (100, 100), 0);
        // 横の移動は使わない。数は倍率で、負なら逆回転
        assert_eq!(h.on_move((180, 103)), MoveAction::Wheel(-15));
        assert_eq!(h.on_move((100, 98)), MoveAction::Wheel(10));
        assert_eq!(h.on_move((180, 100)), MoveAction::Wheel(0));
    }

    #[test]
    fn window_move_hook_moves_the_window_by_the_move_since_the_last_one() {
        let mut h = MoveHook::new();
        h.set(MouseHookType::WindowMove, 1, (100, 100), 42);
        let action = |dx, dy| MoveAction::WindowMove {
            target: 42,
            dx,
            dy,
            mdi: false,
        };
        assert_eq!(h.on_move((110, 95)), action(10, -5));
        // 動かせなかった間は、基準の位置はそのまま
        assert_eq!(h.on_move((120, 95)), action(20, -5));
        h.moved((120, 95));
        assert_eq!(h.on_move((121, 97)), action(1, 2));
    }

    #[test]
    fn window_move_hook_with_a_negative_number_moves_an_mdi_child() {
        let mut h = MoveHook::new();
        h.set(MouseHookType::WindowMove, -2, (0, 0), 7);
        assert_eq!(
            h.on_move((3, 4)),
            MoveAction::WindowMove {
                target: 7,
                dx: 3,
                dy: 4,
                mdi: true
            }
        );
    }

    #[test]
    fn move_hook_goes_back_to_nothing_with_none() {
        let mut h = MoveHook::new();
        h.set(MouseHookType::Wheel, 3, (0, 0), 0);
        h.set(MouseHookType::None, 0, (0, 0), 0);
        assert_eq!(h.on_move((9, 9)), MoveAction::Pass);
    }

    #[test]
    fn hook_does_nothing_without_mouse_event() {
        // def option mouse-event が無い
        assert_eq!(hook(WM_LBUTTONDOWN, 0, (0, 0)), (vec![], false));
        assert_eq!(move_action(WM_MOUSEMOVE, (9, 9)), MoveAction::Pass);
    }

    #[test]
    fn only_a_single_e1_scan_code_is_a_mouse_key() {
        use crate::model::ScanCode;
        assert_eq!(code_of(key(L_BUTTON)), Some(L_BUTTON));
        assert_eq!(code_of(Key::plain(0x01)), None);
        // Pause（E1-0x1d 0x45）はマウス操作ではない
        let pause = Key::from_codes(&[
            ScanCode::new(ScanPrefix::E1, 0x1d),
            ScanCode::new(ScanPrefix::None, 0x45),
        ])
        .unwrap();
        assert_eq!(code_of(pause), None);
    }
}
