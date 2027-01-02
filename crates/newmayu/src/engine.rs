//! キー入力を受けて出力を決める状態機械。
//!
//! OS には依存しない。フック側はキー 1 つごとに [`Engine::feed`] を呼び、
//! 渡した [`Os`] が [`Output`] を順に実行する（物理入力そのものは常に抑制する前提）。
//! yamy の `Engine::keyboardHandler` 以降の流れのうち、基本修飾・`def subst`・キーマップ木・
//! `key` 割付・キー出力・`&Prefix`・窓によるキーマップ選択を写している。
//!
//! 窓の情報（クラス名の列・タイトルの列）はフック DLL から届き、[`Engine::set_focus`] で入る。
//! 一致する `window` キーマップの列（yamy の `FocusOfThread::m_keymaps`）を持ち、
//! 先頭から順に引く。割付が無いキーはそのキーマップの既定動作に落ちる
//! （普通は `&KeymapParent` で親へ、`Global` は `&OtherWindowClass` で列の次へ）。
//!
//! 押したときに引いた動作列はキーごとに覚え、離しはそれを使って出す（yamy と違う点）。
//! 押している間に修飾や鍵の状態（IME 変換中など）が変わって別の割付に当たっても、
//! 押したときに出したキーが離されずに残らないようにするため。
//! `D-` `U-` 付きの割付は yamy と同じく押しと離しで別々に引く。
//! `def key` に無いキーは yamy と同じく捨てる。
//! `def subst` で引くキーが押しと離しで変わったとき（`def subst D-A = B` など）も yamy と同じく引き直す。

use std::collections::{HashMap, HashSet, VecDeque};

use crate::model::{
    Action, BasicMod, Config, DialogKind, Edge, EdgeSpec, EventKind, ForegroundMatch, Func,
    HelpText, Key, KeymapId, LockMod, LockSpec, LockState, ModMode, ModSpec, ModState,
    ShellExecute, ShowCommand, StrArg, Toggle,
};

/// フックから届く 1 イベント。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input {
    pub key: Key,
    pub edge: Edge,
}

impl Input {
    pub const fn down(key: Key) -> Self {
        Input {
            key,
            edge: Edge::Down,
        }
    }
    pub const fn up(key: Key) -> Self {
        Input {
            key,
            edge: Edge::Up,
        }
    }
}

/// マウス操作のキーなら、割り付けを引かずにそのまま出す。
fn pass_mouse(input: Input, os: &mut dyn Os) {
    if crate::mouse::code_of(input.key).is_some() {
        os.output(match input.edge {
            Edge::Down => Output::Press(input.key),
            Edge::Up => Output::Release(input.key),
        });
    }
}

/// エンジンが OS に出す 1 イベント。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    Press(Key),
    Release(Key),
    /// 窓の操作など、OS 側で実行する関数。`hwnd` はそのときのフォーカス窓。
    Func {
        hwnd: u64,
        func: Func,
    },
    /// `&VK`: 仮想キーコードで押す／離す。
    Vk {
        vk: u8,
        extended: bool,
        up: bool,
    },
    /// `&Sync`: ここまでの出力がフォーカス窓で処理されるまで、以後の出力を待たせる。
    /// 実際に待つのは本体側（同期キーを出し、フック DLL からの通知を待つ）。
    Sync,
    /// `&Wait`: その時間（ミリ秒）だけ、以後の出力を待たせる。実際に待つのは本体側。
    Wait(u32),
    /// `&HelpMessage` / `&HelpVariable`: 案内の窓を出す。`None` なら消す。
    /// `hwnd` はそのときのフォーカス窓（その窓がある画面に出す）。
    Help {
        hwnd: u64,
        text: Option<HelpText>,
    },
    /// `&ShellExecute`: プログラムやファイルを開く。
    ShellExecute(ShellExecute),
    /// `&SetForegroundWindow`: 条件に合う最初のトップレベルの窓を前面にする。
    SetForegroundWindow(ForegroundMatch),
    /// `&SetImeString`: フォーカス窓（`hwnd`）の IME を通して文字列を入れる。
    SetImeString {
        hwnd: u64,
        text: String,
    },
    /// `&MayuDialog(Investigate|Log, 出し方)`: 調査・ログのダイアログを出す・隠す。
    MayuDialog(DialogKind, ShowCommand),
    /// スキャンコードの調査中に入力されたキーの 1 行。ログに出す。
    Log(String),
    /// `&LogClear`: ログを消す。
    LogClear,
    /// `&InvestigateCommand`: `WM_COMMAND` をログに出すかを切り替える。
    InvestigateCommand,
    /// `&LoadSetting([名前])`: 設定を読み直す。空なら名前なし。
    LoadSetting(String),
    /// `&DescribeBindings`: いまの窓で効いている割付（ログに出す行）。
    DescribeBindings(Vec<String>),
}

/// エンジンが出力を渡す先（OS 窓口）。本体は `SendInput` などで実行し、テストは記録する。
/// エンジンはキーと関数を割付に並んだ順に渡す（yamy と同じく、その場で実行する前提）。
pub trait Os {
    fn output(&mut self, o: Output);
    /// クリップボードの文字列。文字列が無ければ `None`。
    fn clipboard_text(&mut self) -> Option<String>;
    /// クリップボードを空にする。
    fn empty_clipboard(&mut self);
    /// クリップボードを文字列で置き換える。
    fn set_clipboard_text(&mut self, text: &str);
}

/// キーマップ木の探索が戻らないときの上限（yamy と同じ 64）。
const MAX_KEYMAP_RECURSION: usize = 64;

/// `&Wait` で待てる上限（ミリ秒）。yamy と同じ 5 秒。
const WAIT_MAX_MS: u32 = 5000;

/// `&KeymapPrevPrefix` 用に覚えておくキーマップの数（yamy の `MAX_KEYMAP_PREFIX_HISTORY`）。
const MAX_KEYMAP_PREFIX_HISTORY: usize = 64;

/// 1 キーの処理中に持ち回る値（yamy の `Engine::Current`）。
#[derive(Clone, Copy)]
struct Current {
    /// 物理キー。押したときの動作列をこのキーで覚える。
    input: Key,
    /// 割付を引くキー。`&Default` が出す。`def subst` があれば置き換えた後のキー、無ければ物理キー。
    key: Key,
    /// 入力時の修飾の状態（`def subst` で置き換えた後）。割付の照合に使う。
    state: ModState,
    /// 入力時の鍵の状態（`def subst` で置き換えた後）。割付の照合に使う。
    locks: LockState,
    /// 出力キーの修飾を埋める元。自分が修飾キーならその修飾は dontcare。
    event_mods: ModSpec,
    /// 窓に一致するキーマップ列のうち、いま何番目を引いているか（`&OtherWindowClass` が進める）。
    focus_idx: usize,
}

/// 割付の動作列のうち、どの部分を出すか。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// 全動作を押して離す。
    All,
    /// 最後の動作だけ押したままにする（先行する動作は押して離す）。
    Down,
    /// 最後の動作を離す。
    Up,
}

/// 押したときに [`Part::Down`] で出した動作列。離しはこれを [`Part::Up`] で出す。
struct Held {
    actions: Vec<Action>,
    /// 動作列を引いたキーマップ（`&KeymapParent` の起点）。
    keymap_id: KeymapId,
    /// 押したときの持ち回り値。
    cur: Current,
}

pub struct Engine {
    config: Config,
    /// 前景窓に一致する `window` キーマップの列（照合順）。先頭が通常の解決の起点。
    focus: Vec<KeymapId>,
    /// フォーカスを持つ窓。同じ窓の通知を受けたとき（題が変わったときなど）、
    /// `&Prefix` の途中と履歴を捨てないために覚える。
    focus_hwnd: u64,
    /// フォーカス窓のクラス名の列とタイトルの列（引数の `$WindowClassName` / `$WindowTitleName`）。
    focus_class: String,
    focus_title: String,
    /// フォーカス窓がコンソール（`ConsoleWindowClass`）。`&Sync` を出さない。
    focus_is_console: bool,
    /// いまキーを解決するキーマップ。通常は `focus` の先頭、`&Prefix` 後は遷移先。
    current: KeymapId,
    /// `&Prefix` を受けて次の 1 キーを待っている。
    is_prefix: bool,
    /// `&Prefix` を実行したときのキーマップ。古い順（yamy の `m_keymapPrefixHistory`）。
    /// フォーカスが別の窓へ移ると消える。
    prefix_history: VecDeque<KeymapId>,
    /// 待っているあいだ修飾キーを真のモディファイヤにする（yamy の `m_doesIgnoreModifierForPrefix`）。
    ignore_mods_for_prefix: bool,
    /// `&EditNextModifier` の修飾。待っているあいだのキーにこれを重ねる（yamy の `m_modifierForNextKey`）。
    edit_next: Option<(ModSpec, LockSpec)>,
    /// 物理的に押されているキー。
    pressed: HashSet<Key>,
    /// 押したときに出した動作列（離しで使う）。
    held: HashMap<Key, Held>,
    /// IME などの鍵の状態。外から `set_lock` などで入る。分からないうちは全部オフ（yamy と同じ）。
    locks: LockState,
    /// OS に押したと伝えてまだ離していないキー。
    win32_pressed: HashSet<Key>,
    /// 最後に OS へ出したキー。押しならそのキー、離しなら None（yamy の `m_lastGeneratedKey`）。
    last_generated: Option<Key>,
    /// 直前とその前の入力で押されたキー。離し・定義に無いキーなら None（yamy の `m_lastPressedKey`）。
    /// `R-` を決めるのに使う。
    last_pressed: [Option<Key>; 2],
    /// `&Variable` が変え、`&Repeat` が回数に使う値（yamy の `m_variable`）。
    variable: i32,
    /// 複数スキャンコードのキーの組み立て途中（yamy の `keyboardHandler` の `key`）。
    /// 押し・離しは最初のスキャンコードのもの。
    pending: Option<Input>,
    /// `!!` `!!!` の修飾キーを押したときの、そのキーと修飾の状態・出力キー用の修飾・鍵
    /// （yamy の `m_oneShotKey`）。真のモディファイヤ以外の他のキーを押したら消す
    /// （別の `!!` `!!!` の修飾キーなら置き換わる）。
    one_shot: Option<(Key, ModState, ModSpec, LockState)>,
    /// `!!!` の修飾キーがキーリピートした回数（yamy の `m_oneShotRepeatableRepeatCount`）。
    one_shot_repeat_count: u32,
    /// 続けて kill-line したときに溜めた文字列（yamy の `EmacsEditKillLine::m_buf`）。
    kill_line: String,
    /// この入力の処理で kill-line の関数が呼ばれなければ `kill_line` を捨てる
    /// （yamy の `m_doForceReset`）。
    kill_line_reset: bool,
    /// スキャンコードの調査中（yamy の `m_isLogMode`）。キーを OS へ出さず、ログに出す。
    log_mode: bool,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        // 窓の情報が届くまでは、空の名前に一致するキーマップ（Global）を使う（yamy の global focus）
        let focus = config.focus_keymaps("", "");
        let current = focus.first().copied().unwrap_or(KeymapId(0));
        Engine {
            config,
            focus,
            focus_hwnd: 0,
            focus_class: String::new(),
            focus_title: String::new(),
            focus_is_console: false,
            current,
            is_prefix: false,
            prefix_history: VecDeque::new(),
            ignore_mods_for_prefix: false,
            edit_next: None,
            variable: 0,
            pending: None,
            one_shot: None,
            one_shot_repeat_count: 0,
            kill_line: String::new(),
            kill_line_reset: false,
            log_mode: false,
            pressed: HashSet::new(),
            held: HashMap::new(),
            locks: LockState::empty(),
            win32_pressed: HashSet::new(),
            last_generated: None,
            last_pressed: [None; 2],
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// スキャンコードの調査を始める・やめる（yamy の `enableLogMode`）。
    pub fn set_log_mode(&mut self, on: bool) {
        self.log_mode = on;
    }

    /// 鍵の状態（IME・NumLock 等と `L0-`〜`L9-`）。設定を読み直しても続くよう、作り直す前に取り出す
    /// （yamy の `m_currentLock` は設定を読み直しても残る）。
    pub fn locks(&self) -> LockState {
        self.locks
    }

    /// 取り出しておいた鍵の状態を入れる。
    pub fn set_locks(&mut self, locks: LockState) {
        self.locks = locks;
    }

    /// 鍵の状態を 1 つ入れる（IME のオン・変換中、NumLock 等）。
    pub fn set_lock(&mut self, m: LockMod, on: bool) {
        self.locks.set(m, on);
    }

    /// IME の状態を入れる。`on` は IME がオン（`IL-`）、`composing` は変換中（`IC-`）。
    pub fn set_ime(&mut self, on: bool, composing: bool) {
        self.set_lock(LockMod::ImeLock, on);
        self.set_lock(LockMod::ImeComp, composing);
    }

    /// タッチパッドに指が触れた・全部離れた（`T-` `TS-`）。
    /// 触れると両方がオンになり、離れると `T-` だけがオフになる。`TS-` は、キーが全部離れたときに
    /// `T-` がオフならオフになる。
    pub fn set_touch(&mut self, touching: bool) {
        self.set_lock(LockMod::Touchpad, touching);
        if touching {
            self.set_lock(LockMod::TouchpadSticky, true);
        }
    }

    /// 窓の表示状態を入れる（`MAX-` `MIN-`。yamy の `setShow`）。
    pub fn set_show(&mut self, maximized: bool, minimized: bool) {
        self.set_lock(LockMod::Maximized, maximized);
        self.set_lock(LockMod::Minimized, minimized);
    }

    /// MDI 子窓の表示状態を入れる（`MMAX-` `MMIN-`。yamy の `setShow` の MDI の分）。
    pub fn set_mdi_show(&mut self, maximized: bool, minimized: bool) {
        self.set_lock(LockMod::MdiMaximized, maximized);
        self.set_lock(LockMod::MdiMinimized, minimized);
    }

    /// フォーカスが移った。`class` `title` はフック DLL が作る列（`model::WindowMatch` 参照）。
    /// 一致する `window` キーマップを引き直す。別の窓なら、`&Prefix` の途中と履歴を捨てる。
    /// 同じ窓（題だけが変わったときなど）なら、どちらもそのまま続く（yamy の `checkFocusWindow`）。
    /// 戻り値は、窓・クラス名の列・タイトルの列のどれかが前と違ったか
    /// （yamy はこのときだけ窓の表示状態を見直す）。
    pub fn set_focus(&mut self, hwnd: u64, class: &str, title: &str) -> bool {
        let changed =
            hwnd != self.focus_hwnd || self.focus_class != class || self.focus_title != title;
        if self.focus_class != class {
            self.focus_class = class.to_string();
        }
        if self.focus_title != title {
            self.focus_title = title.to_string();
        }
        self.focus_is_console = class
            .split(':')
            .any(|c| c.eq_ignore_ascii_case("ConsoleWindowClass"));
        let focus = self.config.focus_keymaps(class, title);
        let same_window = hwnd == self.focus_hwnd;
        if same_window && focus == self.focus {
            return changed;
        }
        self.focus = focus;
        self.focus_hwnd = hwnd;
        if !same_window {
            self.is_prefix = false;
            self.prefix_history.clear();
        }
        // `&Prefix` の途中なら遷移先のまま。次の 1 キーを引いた後に、新しい列の先頭へ戻る
        if !self.is_prefix {
            self.current = self.root();
        }
        changed
    }

    /// 文字列の引数を、今の値に置き換える（yamy の `StrExprArg::eval`）。
    fn eval(&self, arg: &StrArg, os: &mut dyn Os) -> String {
        match arg {
            StrArg::Literal(s) => s.clone(),
            StrArg::Clipboard => os.clipboard_text().unwrap_or_default(),
            StrArg::WindowClassName => self.focus_class.clone(),
            StrArg::WindowTitleName => self.focus_title.clone(),
        }
    }

    /// 通常の解決の起点（窓に一致するキーマップ列の先頭。列が空なら `current` のまま）。
    fn root(&self) -> KeymapId {
        self.focus.first().copied().unwrap_or(self.current)
    }

    /// いまのフォーカス窓。
    pub fn focus_hwnd(&self) -> u64 {
        self.focus_hwnd
    }

    /// いま窓に一致しているキーマップ列。
    pub fn focus(&self) -> &[KeymapId] {
        &self.focus
    }

    /// 1 イベントを処理し、OS に出すイベントを出した順に `os` へ渡す。
    pub fn feed(&mut self, input: Input, os: &mut dyn Os) {
        // 複数スキャンコードのキー: 届いたスキャンコードを貯め、定義の先頭部分に一致するうちは
        // 何も出さずに次を待つ（yamy の searchKey / searchPrefixKey）
        let input = match self.pending.take() {
            Some(p) => Input {
                // 待つのは定義（4 個まで）の先頭部分のときだけなので、足しても 4 個を超えない
                key: p
                    .key
                    .concat(input.key)
                    .expect("組み立て途中のキーは定義より短い"),
                edge: p.edge,
            },
            None => input,
        };
        if self.config.waits_for_more(input.key) {
            self.pending = Some(input);
            return;
        }
        // def key に無いキーは捨て、押しているキーにも数えない（yamy の undefined key）
        if !self.config.keys.contains(&input.key) {
            if self.log_mode {
                os.output(Output::Log(crate::describe::scan_codes_text(input.key)));
            }
            // マウス操作は、定義に無くても調査中でもそのまま通す（yamy と同じ）
            pass_mouse(input, os);
            self.release_all_if_idle(os);
            self.update_last_pressed(None);
            return;
        }

        let Input { key, edge } = input;
        match edge {
            Edge::Down => {
                self.pressed.insert(key);
            }
            Edge::Up => {
                self.pressed.remove(&key);
            }
        }

        let keymap = self.config.keymap(self.current);
        let mut state = self.current_mods();
        // このキー自身が修飾キーなら、その修飾は問わない（yamy の fixModifierKey）。
        // 照合には効かず、出力キーの修飾を埋めるときに「触らない」印として効く。
        let own_mod = keymap.modifier_of(key);
        let mut event_mods = ModSpec::from_state(state);
        if let Some(m) = own_mod {
            event_mods = event_mods.dontcare(m);
        }
        let mut locks = self.locks;
        // R-: 直前の入力も同じキーの押しだった。離しは、その前も同じキーの押しだったとき
        // （yamy の getCurrentModifiers）
        let repeat = self.last_pressed[0] == Some(key)
            && (edge == Edge::Down || self.last_pressed[1] == Some(key));
        locks.set(LockMod::Repeat, repeat);
        // &EditNextModifier: 書いた修飾・鍵はその値に、書かなかったものは実際の状態のまま
        if self.is_prefix
            && let Some((mods, lock_spec)) = self.edit_next
        {
            state = mods.apply(state);
            event_mods = mods.add(event_mods);
            locks = lock_spec.apply(locks);
        }

        // 修飾キーの働き方。&Prefix の後で修飾を無視する間は、どの修飾キーも真のモディファイヤ
        let mode = own_mod.map(|m| {
            if self.is_prefix && self.ignore_mods_for_prefix {
                ModMode::True
            } else {
                keymap.mod_mode(m, key)
            }
        });
        let delay = self.config.one_shot_repeatable_delay;
        if self.log_mode {
            // スキャンコードの調査中: 何も出さず、ログに出すだけ
            os.output(Output::Log(crate::describe::input_text(
                key,
                &self.config.key_name(key),
                event_mods,
                edge,
                locks,
            )));
            // マウス操作は、調査中でもそのまま通す（yamy と同じ）
            pass_mouse(Input { key, edge }, os);
        } else if mode == Some(ModMode::True) {
            // 真のモディファイヤ（yamy の AM_true）: 押されたことだけ覚え、OS へは何も出さない
        } else if let Some(mode @ (ModMode::OneShot | ModMode::OneShotRepeatable)) = mode {
            // `!!` `!!!` の修飾キー（yamy の AM_oneShot / AM_oneShotRepeatable）: 押しでは何も
            // 出さない。他のキーを押さずに離したら、押したときの修飾でこのキーを押して離す。
            // `!!!` は、キーリピートの押しでこのキーを押す（最初の `delay` 回は出さない）
            match edge {
                Edge::Down => {
                    let repeating = mode == ModMode::OneShotRepeatable
                        && self.one_shot.is_some_and(|o| o.0 == key);
                    if repeating {
                        if self.one_shot_repeat_count >= delay {
                            let k = (state, event_mods, locks);
                            self.begin_generating(os, key, Edge::Down, k, false);
                        }
                        self.one_shot_repeat_count = self.one_shot_repeat_count.wrapping_add(1);
                    } else {
                        self.one_shot = Some((key, state, event_mods, locks));
                        self.one_shot_repeat_count = 0;
                    }
                }
                Edge::Up => {
                    if let Some((_, state, event_mods, locks)) = self.one_shot.take() {
                        let k = (state, event_mods, locks);
                        self.begin_generating(os, key, Edge::Down, k, false);
                        self.begin_generating(os, key, Edge::Up, k, false);
                    }
                    self.one_shot_repeat_count = 0;
                }
            }
        } else {
            if edge == Edge::Down {
                self.one_shot = None;
            }
            self.generate_with_prefix(os, key, edge, own_mod, (state, event_mods, locks));
        }

        self.release_all_if_idle(os);
        self.update_last_pressed((edge == Edge::Down).then_some(key));
    }

    /// 今回の入力で押されたキーを覚える（yamy の `updateLastPressedKey`）。
    fn update_last_pressed(&mut self, key: Option<Key>) {
        self.last_pressed = [key, self.last_pressed[0]];
    }

    /// 物理キーが全部離れたら、OS 側に残した修飾とキーも全部離す。
    fn release_all_if_idle(&mut self, os: &mut dyn Os) {
        if !self.pressed.is_empty() {
            return;
        }
        self.generate_modifier_events(os, ModSpec::none());
        let mut rest: Vec<Key> = self.win32_pressed.drain().collect();
        rest.sort();
        for k in rest {
            os.output(Output::Release(k));
            self.last_generated = None;
        }
        self.one_shot = None;
        if !self.locks.contains(LockMod::Touchpad) {
            self.locks.set(LockMod::TouchpadSticky, false);
        }
    }

    /// `&Prefix` の前後処理をして 1 キーを出す。
    fn generate_with_prefix(
        &mut self,
        os: &mut dyn Os,
        key: Key,
        edge: Edge,
        own_mod: Option<BasicMod>,
        mods: (ModState, ModSpec, LockState),
    ) {
        // &Prefix の前後処理（yamy の beginGeneratingKeyboardEvents）。
        //   (1) D-prefix  : 現在のキーマップで解決し &Prefix(X) が走る
        //   (2) U-prefix  : root で解決し、終わったら X に戻す
        //   (3) D-next    : X で解決し、終わったら root に戻す
        //   (4) U-next    : root で解決
        let saved = self.current;
        if own_mod.is_none() && self.is_prefix {
            match edge {
                Edge::Down => self.is_prefix = false,
                Edge::Up => self.current = self.root(),
            }
        }

        self.begin_generating(os, key, edge, mods, own_mod.is_some());

        if own_mod.is_none() {
            if !self.is_prefix {
                self.current = self.root();
            } else if edge == Edge::Up {
                self.current = saved;
            }
        }
    }

    /// いまのキーマップで 1 キーを出す。修飾キー以外で kill-line の関数が呼ばれなければ、
    /// 溜めた分を捨てる（yamy の beginGeneratingKeyboardEvents）。
    fn begin_generating(
        &mut self,
        os: &mut dyn Os,
        key: Key,
        edge: Edge,
        mods: (ModState, ModSpec, LockState),
        is_modifier: bool,
    ) {
        self.kill_line_reset = !is_modifier;
        self.generate_key(os, key, edge, mods);
        if self.kill_line_reset {
            self.kill_line.clear();
        }
    }

    /// いまのキーマップで 1 キーを出す（`def subst`・event・押したときの動作列の記録を含む）。
    /// `mods` は照合に使う修飾・出力キーの修飾を埋める修飾・鍵の状態。
    fn generate_key(
        &mut self,
        os: &mut dyn Os,
        key: Key,
        edge: Edge,
        (state, event_mods, locks): (ModState, ModSpec, LockState),
    ) {
        let keymap_id = self.current;
        let mut cur = Current {
            input: key,
            key,
            state,
            locks,
            event_mods,
            focus_idx: 0,
        };
        // def subst: キーマップで引く前にキーを置き換える（yamy の beginGeneratingKeyboardEvents）。
        // 置き換え先で書いた修飾・鍵はその値に、dontcare のものは入力のままにする。
        if let Some(s) = self.config.substitute(key, state, locks, edge) {
            cur.key = s.to_key;
            cur.state = s.to_mods.apply(state);
            cur.locks = s.to_locks.apply(locks);
            cur.event_mods = s.to_mods.add(event_mods);
        }
        // 離しは、押したときに覚えた動作列があればそれを使う。
        // ただし def subst で引くキーが押したときと変わったら、yamy と同じく引き直す
        let held = match edge {
            Edge::Down => None,
            Edge::Up => self.held.remove(&key).filter(|h| h.cur.key == cur.key),
        };
        if edge == Edge::Down {
            self.generate_event(os, EventKind::BeforeKeyDown, keymap_id, cur, 0);
        }
        match held {
            Some(h) => {
                self.generate_key_seq_events(os, &h.actions, Part::Up, h.keymap_id, h.cur, 0)
            }
            None => self.generate_keyboard_events(os, keymap_id, cur, edge, 0),
        }
        if edge == Edge::Up {
            self.generate_event(os, EventKind::AfterKeyUp, keymap_id, cur, 0);
        }
    }

    /// 現在のキーマップの修飾キー登録と物理押下状態から、いま押されている修飾を求める。
    fn current_mods(&self) -> ModState {
        let keymap = self.config.keymap(self.current);
        let mut state = ModState::empty();
        for m in BasicMod::ALL {
            let on = keymap.mod_keys[m.index()]
                .iter()
                .any(|k| self.pressed.contains(k));
            state.set(m, on);
        }
        state
    }

    /// キーマップで割付を探して動作を出す。無ければそのキーマップの既定動作を出す
    /// （yamy の `generateKeyboardEvents(Current)`）。
    fn generate_keyboard_events(
        &mut self,
        os: &mut dyn Os,
        keymap_id: KeymapId,
        cur: Current,
        edge: Edge,
        depth: usize,
    ) {
        if depth >= MAX_KEYMAP_RECURSION {
            return;
        }
        let keymap = self.config.keymap(keymap_id);
        let part_of = |spec: EdgeSpec| match spec {
            EdgeSpec::Both => match edge {
                Edge::Down => Part::Down,
                Edge::Up => Part::Up,
            },
            EdgeSpec::Down | EdgeSpec::Up => Part::All,
        };
        let (actions, part) = match keymap.search(cur.key, cur.state, cur.locks, edge) {
            Some(a) => (a.actions.clone(), part_of(a.edge)),
            None => (keymap.default_actions.clone(), part_of(EdgeSpec::Both)),
        };
        // 離しで使う動作列を覚える。`&KeymapParent` 等で下に進んだ先が最終的に当たった動作列なので、
        // 内側の呼び出しが外側の記録を上書きする。`D-` `U-` 付きの割付に当たったら覚えない
        // （離しは改めて引く）。
        match part {
            Part::Down => {
                self.held.insert(
                    cur.input,
                    Held {
                        actions: actions.clone(),
                        keymap_id,
                        cur,
                    },
                );
            }
            Part::All => {
                self.held.remove(&cur.input);
            }
            Part::Up => {}
        }
        self.generate_key_seq_events(os, &actions, part, keymap_id, cur, depth);
    }

    /// 割付の無いキー、または `&Default` の動作: 物理キーをそのまま通す。
    /// 修飾は入力時の状態（自分が修飾キーなら dontcare）に揃える。
    fn generate_default(&mut self, os: &mut dyn Os, key: Key, event_mods: ModSpec, edge: Edge) {
        match edge {
            Edge::Down => {
                self.generate_modifier_events(os, event_mods);
                self.press(os, key);
            }
            Edge::Up => self.release(os, key),
        }
    }

    /// `keymap_id` は動作列を引いたキーマップ（`&KeymapParent` が親をたどる起点）。
    fn generate_key_seq_events(
        &mut self,
        os: &mut dyn Os,
        actions: &[Action],
        part: Part,
        keymap_id: KeymapId,
        cur: Current,
        depth: usize,
    ) {
        let Some((last, head)) = actions.split_last() else {
            return;
        };
        if part == Part::Up {
            self.generate_action_events(os, last, Edge::Up, keymap_id, cur, depth);
            return;
        }
        for a in head {
            self.generate_action_events(os, a, Edge::Down, keymap_id, cur, depth);
            self.generate_action_events(os, a, Edge::Up, keymap_id, cur, depth);
        }
        self.generate_action_events(os, last, Edge::Down, keymap_id, cur, depth);
        if part == Part::All {
            self.generate_action_events(os, last, Edge::Up, keymap_id, cur, depth);
        }
    }

    fn generate_action_events(
        &mut self,
        os: &mut dyn Os,
        action: &Action,
        edge: Edge,
        keymap_id: KeymapId,
        cur: Current,
        depth: usize,
    ) {
        let Current {
            key, event_mods, ..
        } = cur;
        match action {
            Action::Key {
                key,
                mods,
                edge: spec,
                ..
            } => {
                if !spec.matches(edge) {
                    return;
                }
                match edge {
                    Edge::Down => {
                        let m = mods.add(event_mods);
                        self.generate_modifier_events(os, m);
                        self.press(os, *key);
                    }
                    Edge::Up => self.release(os, *key),
                }
            }
            Action::Prefix(target, ignore_modifiers) => {
                if edge == Edge::Down {
                    // yamy の setCurrentKeymap: 移る前のキーマップを覚える
                    self.prefix_history.push_back(self.current);
                    if self.prefix_history.len() > MAX_KEYMAP_PREFIX_HISTORY {
                        self.prefix_history.pop_front();
                    }
                    self.current = *target;
                    self.is_prefix = true;
                    self.ignore_mods_for_prefix = *ignore_modifiers;
                    self.edit_next = None;
                    self.generate_event(os, EventKind::Prefixed, *target, cur, depth + 1);
                }
            }
            Action::Keymap(target) => {
                self.generate_keyboard_events(os, *target, cur, edge, depth + 1)
            }
            Action::KeymapPrevPrefix(previous) => {
                // yamy は履歴が足りないとき履歴の外を読む。newmayu は何もしない（doc/spec.md）
                let target = usize::try_from(*previous)
                    .ok()
                    .filter(|n| *n > 0)
                    .and_then(|n| self.prefix_history.len().checked_sub(n))
                    .map(|i| self.prefix_history[i]);
                if let Some(target) = target {
                    self.generate_keyboard_events(os, target, cur, edge, depth + 1);
                }
            }
            // yamy の funcCancelPrefix: 押しでも離しでも解く
            Action::CancelPrefix => self.is_prefix = false,
            Action::Default => self.generate_default(os, key, event_mods, edge),
            Action::KeymapParent => match self.config.keymap(keymap_id).parent {
                Some(parent) => self.generate_keyboard_events(os, parent, cur, edge, depth + 1),
                None => self.generate_default(os, key, event_mods, edge),
            },
            Action::Ignore => {}
            // 何も書かない &Sync の修飾は、Shift / Alt / Control / Windows を全部離す
            Action::Sync => self.sync(os, edge, ModSpec::none()),
            Action::Modified {
                mods,
                edge: spec,
                action,
            } => {
                // yamy の generateActionEvents: U- D- に合う側でだけ関数を呼ぶ
                if !spec.matches(edge) {
                    return;
                }
                match &**action {
                    Action::Sync => self.sync(os, edge, *mods),
                    a => self.generate_action_events(os, a, edge, keymap_id, cur, depth),
                }
            }
            Action::Toggle(lock, toggle) => {
                // yamy の funcToggle: 押しでは何もせず、離しで切り替える
                if edge == Edge::Up {
                    let on = match toggle {
                        Toggle::Toggle => !self.locks.contains(*lock),
                        Toggle::Off => false,
                        Toggle::On => true,
                    };
                    self.locks.set(*lock, on);
                }
            }
            Action::Wait(ms) => {
                // yamy の funcWait: 0 未満と 5000 超は待たない
                if edge == Edge::Down
                    && let Ok(ms) = u32::try_from(*ms)
                    && ms <= WAIT_MAX_MS
                {
                    os.output(Output::Wait(ms));
                }
            }
            Action::ClipboardCopy(text) => {
                if edge == Edge::Down {
                    let text = self.eval(text, os);
                    os.set_clipboard_text(&text);
                }
            }
            Action::Variable { mag, inc } => {
                if edge == Edge::Down {
                    self.variable = self.variable.wrapping_mul(*mag).wrapping_add(*inc);
                }
            }
            Action::Repeat { actions, max } => match edge {
                // yamy の funcRepeat: 回数 - 1 回は押して離し、最後の 1 回は押したまま
                Edge::Down => {
                    let end = self.variable.min(*max);
                    for _ in 1..end {
                        self.generate_key_seq_events(
                            os,
                            actions,
                            Part::All,
                            keymap_id,
                            cur,
                            depth + 1,
                        );
                    }
                    if end > 0 {
                        self.generate_key_seq_events(
                            os,
                            actions,
                            Part::Down,
                            keymap_id,
                            cur,
                            depth + 1,
                        );
                    }
                }
                Edge::Up => {
                    self.generate_key_seq_events(os, actions, Part::Up, keymap_id, cur, depth + 1);
                }
            },
            Action::EmacsEditKillLineFunc => {
                if edge == Edge::Down {
                    // yamy の EmacsEditKillLine::func
                    if !self.kill_line.is_empty()
                        && os.clipboard_text().as_deref() != Some(self.kill_line.as_str())
                    {
                        self.kill_line.clear();
                    }
                    os.empty_clipboard();
                    self.kill_line_reset = false;
                }
            }
            Action::EmacsEditKillLinePred { seq1, seq2 } => {
                self.kill_line_reset = false;
                if edge == Edge::Down {
                    let text = os.clipboard_text().unwrap_or_default();
                    let seq = append_kill_line(&mut self.kill_line, &text);
                    os.set_clipboard_text(&self.kill_line);
                    let actions = match seq {
                        KillLineSeq::None => None,
                        KillLineSeq::First => Some(seq1),
                        KillLineSeq::Second => Some(seq2),
                    };
                    if let Some(actions) = actions {
                        self.generate_key_seq_events(
                            os,
                            actions,
                            Part::All,
                            keymap_id,
                            cur,
                            depth + 1,
                        );
                    }
                }
            }
            Action::Vk {
                vk,
                extended,
                down,
                up,
            } => {
                let emit = match edge {
                    Edge::Down => *down,
                    Edge::Up => *up,
                };
                if emit {
                    os.output(Output::Vk {
                        vk: *vk,
                        extended: *extended,
                        up: edge == Edge::Up,
                    });
                }
            }
            Action::Func(f) => {
                if edge == Edge::Down {
                    os.output(Output::Func {
                        hwnd: self.focus_hwnd,
                        func: *f,
                    });
                }
            }
            Action::HelpMessage(text) => {
                if edge == Edge::Down {
                    // yamy の funcHelpMessage: 値に置き換えた結果がどちらも空なら消す
                    let text = text
                        .as_ref()
                        .map(|t| HelpText {
                            title: self.eval(&t.title, os),
                            body: self.eval(&t.body, os),
                        })
                        .filter(|t| !t.title.is_empty() || !t.body.is_empty());
                    os.output(Output::Help {
                        hwnd: self.focus_hwnd,
                        text,
                    });
                }
            }
            Action::SetForegroundWindow(m) => {
                if edge == Edge::Down {
                    os.output(Output::SetForegroundWindow(m.clone()));
                }
            }
            Action::SetImeString(text) => {
                // yamy の funcSetImeString: 押したときだけ。フォーカス窓が無ければ何もしない
                if edge == Edge::Down && self.focus_hwnd != 0 {
                    let text = self.eval(text, os);
                    os.output(Output::SetImeString {
                        hwnd: self.focus_hwnd,
                        text,
                    });
                }
            }
            Action::ShellExecute(s) => {
                if edge == Edge::Down {
                    let s = ShellExecute {
                        operation: self.eval(&s.operation, os),
                        file: self.eval(&s.file, os),
                        parameters: self.eval(&s.parameters, os),
                        directory: self.eval(&s.directory, os),
                        show: s.show,
                    };
                    os.output(Output::ShellExecute(s));
                }
            }
            Action::MayuDialog(kind, show) => {
                if edge == Edge::Down {
                    os.output(Output::MayuDialog(*kind, *show));
                }
            }
            Action::LogClear => {
                if edge == Edge::Down {
                    os.output(Output::LogClear);
                }
            }
            Action::InvestigateCommand => {
                if edge == Edge::Down {
                    os.output(Output::InvestigateCommand);
                }
            }
            Action::LoadSetting(name) => {
                if edge == Edge::Down {
                    let name = self.eval(name, os);
                    os.output(Output::LoadSetting(name));
                }
            }
            Action::EditNextModifier(mods, locks) => {
                if edge == Edge::Down {
                    self.is_prefix = true;
                    self.ignore_mods_for_prefix = true;
                    self.edit_next = Some((*mods, *locks));
                }
            }
            Action::DescribeBindings => {
                if edge == Edge::Down {
                    os.output(Output::DescribeBindings(crate::describe::describe(
                        &self.config,
                        &self.focus,
                    )));
                }
            }
            Action::HelpVariable(title) => {
                if edge == Edge::Down {
                    let title = self.eval(title, os);
                    os.output(Output::Help {
                        hwnd: self.focus_hwnd,
                        text: Some(HelpText {
                            title,
                            body: self.variable.to_string(),
                        }),
                    });
                }
            }
            Action::KeymapWindow => {
                let root = self.root();
                let cur = Current {
                    focus_idx: 0,
                    ..cur
                };
                self.generate_keyboard_events(os, root, cur, edge, depth + 1)
            }
            Action::OtherWindowClass => {
                let next = cur.focus_idx + 1;
                match self.focus.get(next) {
                    Some(&k) => {
                        let cur = Current {
                            focus_idx: next,
                            ..cur
                        };
                        self.generate_keyboard_events(os, k, cur, edge, depth + 1)
                    }
                    None => self.generate_default(os, key, event_mods, edge),
                }
            }
        }
    }

    /// `event` の動作列を全部押して離す（yamy の `generateEvents`）。そのキーマップだけを見る。
    fn generate_event(
        &mut self,
        os: &mut dyn Os,
        kind: EventKind,
        keymap_id: KeymapId,
        cur: Current,
        depth: usize,
    ) {
        let Some(actions) = self.config.keymap(keymap_id).event(kind) else {
            return;
        };
        let actions = actions.to_vec();
        self.generate_key_seq_events(os, &actions, Part::All, keymap_id, cur, depth);
    }

    /// `&Sync`（yamy の `funcSync`）: 押したときに、OS 側の修飾を関数の前に書いた修飾に揃えて
    /// から、同期キーを出して待つ。コンソール窓では待たない。
    fn sync(&mut self, os: &mut dyn Os, edge: Edge, mods: ModSpec) {
        if edge != Edge::Down {
            return;
        }
        self.generate_modifier_events(os, mods);
        if !self.focus_is_console {
            os.output(Output::Sync);
        }
    }

    /// 出力キーに必要な修飾を OS 側で揃える。dontcare の修飾は触らない。
    fn generate_modifier_events(&mut self, os: &mut dyn Os, mods: ModSpec) {
        for m in BasicMod::ALL {
            if mods.is_dontcare(m) {
                continue;
            }
            let keys = self.config.def_mods[m.index()].clone();
            if mods.is_pressed(m) {
                let none_pressed = !keys.iter().any(|k| self.win32_pressed.contains(k));
                if none_pressed && let Some(first) = keys.first() {
                    self.press(os, *first);
                }
            } else {
                // 「Alt 押し・Alt 離し」「Windows 押し・Windows 離し」だけにならないよう、間に Shift
                // （無ければ Control）を押して離す。メニューやスタートが開かないように（yamy と同じ）
                if matches!(m, BasicMod::Alt | BasicMod::Windows)
                    && self.last_generated.is_some_and(|k| keys.contains(&k))
                {
                    let shift = &self.config.def_mods[BasicMod::Shift.index()];
                    let control = &self.config.def_mods[BasicMod::Control.index()];
                    let dummy = shift.first().or(control.first()).copied();
                    if let Some(d) = dummy {
                        self.press(os, d);
                        self.release(os, d);
                    }
                }
                for k in keys {
                    if self.win32_pressed.contains(&k) {
                        self.release(os, k);
                    }
                }
            }
        }
    }

    /// 押下は毎回出す（OS のオートリピートに相当する入力をそのまま通すため）。
    fn press(&mut self, os: &mut dyn Os, key: Key) {
        self.win32_pressed.insert(key);
        os.output(Output::Press(key));
        self.last_generated = Some(key);
    }

    /// 離しは OS 側で押されているときだけ出す。
    fn release(&mut self, os: &mut dyn Os, key: Key) {
        if self.win32_pressed.remove(&key) {
            os.output(Output::Release(key));
            self.last_generated = None;
        }
    }
}

/// `&EmacsEditKillLinePred` が出す動作列。
#[derive(Debug, PartialEq, Eq)]
enum KillLineSeq {
    None,
    First,
    Second,
}

/// 切り取った後のクリップボードの文字列を溜めた分に足す（yamy の `makeNewKillLineBuf`）。
/// - Edit の行末: `""` → 改行を足し、動作列1（改行を消す）
/// - Edit のそれ以外: `"…"` → そのまま足す
/// - IE のテキストエリアの行末: `"\r\n"` → そのまま足す
/// - IE のテキストエリアのそれ以外: `"…\r\n"` → 末尾の改行を除いて足し、動作列2
fn append_kill_line(buf: &mut String, text: &str) -> KillLineSeq {
    if text.len() >= 3
        && let Some(body) = text.strip_suffix("\r\n")
    {
        buf.push_str(body);
        KillLineSeq::Second
    } else if text.is_empty() {
        buf.push_str("\r\n");
        KillLineSeq::First
    } else {
        buf.push_str(text);
        KillLineSeq::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        Action, EventKind, Keymap, LockSpec, ScanCode, ScanPrefix, Subst, WindowMatch, WindowOp,
    };

    // 109.mayu のスキャンコード
    const A: Key = Key::plain(0x1e);
    const B: Key = Key::plain(0x30);
    const F: Key = Key::plain(0x21);
    const H: Key = Key::plain(0x23);
    const X: Key = Key::plain(0x2d);
    const BACK_SPACE: Key = Key::plain(0x0e);
    const CAPS_LOCK: Key = Key::plain(0x3a);
    const L_CONTROL: Key = Key::plain(0x1d);
    const R_CONTROL: Key = Key::e0(0x1d);
    const RIGHT: Key = Key::e0(0x4d);

    const GLOBAL: KeymapId = KeymapId(0);

    /// テストで使うキーの `def key` と `def mod Control = LControl RControl`、それを継承した Global キーマップ。
    fn base() -> (Config, Keymap) {
        let mut config = Config::new(Vec::new());
        config.keys = vec![
            A, B, F, H, X, BACK_SPACE, CAPS_LOCK, L_CONTROL, R_CONTROL, RIGHT, L_WIN,
        ];
        config.def_mod(BasicMod::Control, [L_CONTROL, R_CONTROL]);
        let mut global = Keymap::global();
        global.add_mod_key(BasicMod::Control, L_CONTROL);
        global.add_mod_key(BasicMod::Control, R_CONTROL);
        (config, global)
    }

    fn engine(config: Config, keymaps: Vec<Keymap>) -> Engine {
        Engine::new(Config { keymaps, ..config })
    }

    /// 出力を記録し、クリップボードを持つ偽の OS 窓口。
    #[derive(Default)]
    struct FakeOs {
        out: Vec<Output>,
        clipboard: Option<String>,
        /// `&Sync` のたびに先頭を取り出してクリップボードにする（窓が切り取った結果の代わり）。
        after_sync: std::collections::VecDeque<Option<String>>,
    }

    impl Os for FakeOs {
        fn output(&mut self, o: Output) {
            if o == Output::Sync
                && let Some(c) = self.after_sync.pop_front()
            {
                self.clipboard = c;
            }
            self.out.push(o);
        }
        fn clipboard_text(&mut self) -> Option<String> {
            self.clipboard.clone()
        }
        fn empty_clipboard(&mut self) {
            self.clipboard = None;
        }
        fn set_clipboard_text(&mut self, text: &str) {
            self.clipboard = Some(text.to_string());
        }
    }

    /// 1 イベントを処理し、出力を出した順に返す。
    fn feed(e: &mut Engine, input: Input) -> Vec<Output> {
        let mut os = FakeOs::default();
        e.feed(input, &mut os);
        os.out
    }

    /// `key A = &EmacsEditKillLineFunc B &Sync &EmacsEditKillLinePred((X), (H))`
    /// （B が S-End C-X、X が Delete、H が Return Left の代わり）。
    fn kill_line_engine() -> Engine {
        let (config, mut global) = base();
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![
                Action::EmacsEditKillLineFunc,
                Action::key(B),
                Action::Sync,
                Action::EmacsEditKillLinePred {
                    seq1: vec![Action::key(X)],
                    seq2: vec![Action::key(H)],
                },
            ],
        );
        engine(config, vec![global])
    }

    /// A を押して離す。`cut` は切り取った後のクリップボード。
    fn kill_line(e: &mut Engine, os: &mut FakeOs, cut: Option<&str>) -> Vec<Output> {
        os.out.clear();
        os.after_sync.push_back(cut.map(str::to_string));
        e.feed(Input::down(A), os);
        e.feed(Input::up(A), os);
        std::mem::take(&mut os.out)
    }

    #[test]
    fn kill_line_at_end_of_edit_line_deletes_the_newline() {
        let mut e = kill_line_engine();
        let mut os = FakeOs {
            clipboard: Some("old".to_string()),
            ..FakeOs::default()
        };
        assert_eq!(
            kill_line(&mut e, &mut os, None),
            vec![
                Output::Press(B),
                Output::Release(B),
                Output::Sync,
                Output::Press(X),
                Output::Release(X),
            ]
        );
        assert_eq!(os.clipboard.as_deref(), Some("\r\n"));
    }

    #[test]
    fn kill_line_in_ie_textarea_uses_the_second_sequence() {
        let mut e = kill_line_engine();
        let mut os = FakeOs::default();
        assert_eq!(
            kill_line(&mut e, &mut os, Some("abc\r\n")),
            vec![
                Output::Press(B),
                Output::Release(B),
                Output::Sync,
                Output::Press(H),
                Output::Release(H),
            ]
        );
        assert_eq!(os.clipboard.as_deref(), Some("abc"));
    }

    #[test]
    fn kill_line_repeated_accumulates() {
        let mut e = kill_line_engine();
        let mut os = FakeOs::default();
        kill_line(&mut e, &mut os, Some("abc"));
        assert_eq!(os.clipboard.as_deref(), Some("abc"));
        kill_line(&mut e, &mut os, None);
        kill_line(&mut e, &mut os, Some("def"));
        assert_eq!(os.clipboard.as_deref(), Some("abc\r\ndef"));
    }

    #[test]
    fn kill_line_starts_over_after_another_key() {
        let mut e = kill_line_engine();
        let mut os = FakeOs::default();
        kill_line(&mut e, &mut os, Some("abc"));
        e.feed(Input::down(F), &mut os);
        e.feed(Input::up(F), &mut os);
        kill_line(&mut e, &mut os, Some("def"));
        assert_eq!(os.clipboard.as_deref(), Some("def"));
    }

    #[test]
    fn kill_line_continues_across_a_modifier() {
        let mut e = kill_line_engine();
        let mut os = FakeOs::default();
        kill_line(&mut e, &mut os, Some("abc"));
        e.feed(Input::down(L_CONTROL), &mut os);
        e.feed(Input::up(L_CONTROL), &mut os);
        kill_line(&mut e, &mut os, Some("def"));
        assert_eq!(os.clipboard.as_deref(), Some("abcdef"));
    }

    #[test]
    fn kill_line_starts_over_if_clipboard_changed() {
        let mut e = kill_line_engine();
        let mut os = FakeOs::default();
        kill_line(&mut e, &mut os, Some("abc"));
        os.clipboard = Some("other".to_string());
        kill_line(&mut e, &mut os, Some("def"));
        assert_eq!(os.clipboard.as_deref(), Some("def"));
    }

    #[test]
    fn simple_remap_a_to_b() {
        let (config, mut global) = base();
        // key A = B
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
    }

    #[test]
    fn key_repeat_outputs_a_press_each_time() {
        let (config, mut global) = base();
        // key A = B
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        // キーリピートの押しでも、もう一度押しを出す
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
    }

    /// `def key Pause = E1-0x1d 0x45`
    fn pause() -> Key {
        Key::from_codes(&[
            ScanCode::new(ScanPrefix::E1, 0x1d),
            ScanCode::new(ScanPrefix::None, 0x45),
        ])
        .unwrap()
    }

    #[test]
    fn multi_scan_code_key_waits_for_the_rest() {
        let (mut config, mut global) = base();
        config.keys = vec![A, L_CONTROL, pause()];
        // key Pause = B
        global.assign(
            pause(),
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);
        let e1_1d = Key::new(ScanPrefix::E1, 0x1d);
        let k45 = Key::plain(0x45);

        // 定義の先頭部分に一致するうちは何も出さずに待ち、揃ったら 1 キーとして引く
        assert_eq!(feed(&mut e, Input::down(e1_1d)), vec![]);
        assert_eq!(feed(&mut e, Input::down(k45)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(e1_1d)), vec![]);
        assert_eq!(feed(&mut e, Input::up(k45)), vec![Output::Release(B)]);
        // 先頭部分でないキーは待たない
        assert_eq!(
            feed(&mut e, Input::down(L_CONTROL)),
            vec![Output::Press(L_CONTROL)]
        );
        assert_eq!(
            feed(&mut e, Input::up(L_CONTROL)),
            vec![Output::Release(L_CONTROL)]
        );
        // def key に無いキーは捨てる（yamy と同じ）
        assert_eq!(feed(&mut e, Input::down(k45)), vec![]);
        assert_eq!(feed(&mut e, Input::up(k45)), vec![]);
    }

    /// 設定を読めずに起動したときの空の設定（本体が `load_str("")` で作る）でも、
    /// 窓・IME・ロックの通知を受けられる
    #[test]
    fn empty_config_accepts_notifications() {
        let config = crate::config::parser::load_str("", "", std::path::Path::new("."))
            .expect("空でも読める");
        let mut e = Engine::new(config);
        e.set_focus(1, "a.exe:Edit", "title");
        e.set_ime(true, true);
        e.set_lock(LockMod::NumLock, true);
        assert_eq!(e.focus().len(), 1);
    }

    #[test]
    fn undefined_key_is_dropped() {
        let (config, global) = base();
        let mut e = engine(config, vec![global]);
        let undefined = Key::plain(0x45);

        assert_eq!(feed(&mut e, Input::down(undefined)), vec![]);
        assert_eq!(feed(&mut e, Input::up(undefined)), vec![]);
        // 押しているキーの数にも数えない
        assert_eq!(
            feed(&mut e, Input::down(L_CONTROL)),
            vec![Output::Press(L_CONTROL)]
        );
        assert_eq!(feed(&mut e, Input::down(undefined)), vec![]);
        assert_eq!(
            feed(&mut e, Input::up(L_CONTROL)),
            vec![Output::Release(L_CONTROL)]
        );
        assert_eq!(feed(&mut e, Input::up(undefined)), vec![]);
    }

    const L_WIN: Key = Key::e0(0x5b);

    /// `def mod Windows = LWin` と `mod win = !!LWin`。
    fn one_shot_win() -> (Config, Keymap) {
        let (mut config, mut global) = base();
        config.def_mod(BasicMod::Windows, [L_WIN]);
        global.add_one_shot_mod_key(BasicMod::Windows, L_WIN);
        (config, global)
    }

    #[test]
    fn one_shot_modifier_alone_acts_as_the_key_on_release() {
        let (config, global) = one_shot_win();
        let mut e = engine(config, vec![global]);

        // 押しでは何も出さず、離しで押して離す（オートリピートの押しも何も出さない）
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(
            feed(&mut e, Input::up(L_WIN)),
            vec![Output::Press(L_WIN), Output::Release(L_WIN)]
        );
    }

    #[test]
    fn true_modifier_only_acts_as_a_modifier() {
        // def mod Windows = LWin / mod win = !LWin
        let (mut config, mut global) = base();
        config.def_mod(BasicMod::Windows, [L_WIN]);
        global.add_mod_key_as(BasicMod::Windows, L_WIN, ModMode::True);
        let mut e = engine(config, vec![global]);

        // 単独では押しても離しても何も出さない
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(feed(&mut e, Input::up(L_WIN)), vec![]);
        // 押している間は修飾として効く
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Press(L_WIN), Output::Press(A)]
        );
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(A)]);
        assert_eq!(feed(&mut e, Input::up(L_WIN)), vec![Output::Release(L_WIN)]);
    }

    /// `def mod Windows = LWin` と `mod win = !!!LWin`、`def option delay-of !!! = delay`。
    fn repeatable_win(delay: u32) -> Engine {
        let (mut config, mut global) = base();
        config.def_mod(BasicMod::Windows, [L_WIN]);
        config.one_shot_repeatable_delay = delay;
        global.add_mod_key_as(BasicMod::Windows, L_WIN, ModMode::OneShotRepeatable);
        engine(config, vec![global])
    }

    #[test]
    fn one_shot_repeatable_modifier_repeats_the_key() {
        let mut e = repeatable_win(0);
        // 最初の押しでは何も出さず、キーリピートの押しでこのキーを押す
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![Output::Press(L_WIN)]);
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![Output::Press(L_WIN)]);
        // 離しでは、One Shot と同じく押して離す
        assert_eq!(
            feed(&mut e, Input::up(L_WIN)),
            vec![Output::Press(L_WIN), Output::Release(L_WIN)]
        );
        // リピートしなければ One Shot と同じ
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(
            feed(&mut e, Input::up(L_WIN)),
            vec![Output::Press(L_WIN), Output::Release(L_WIN)]
        );
    }

    #[test]
    fn one_shot_repeatable_modifier_waits_for_the_delay() {
        let mut e = repeatable_win(2);
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        // 最初の 2 回のキーリピートは無視する
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![Output::Press(L_WIN)]);
        feed(&mut e, Input::up(L_WIN));
        // 回数は押し直すたびに数え直す
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
    }

    #[test]
    fn one_shot_repeatable_modifier_with_other_key_acts_as_modifier() {
        let mut e = repeatable_win(0);
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Press(L_WIN), Output::Press(A)]
        );
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(A)]);
        assert_eq!(feed(&mut e, Input::up(L_WIN)), vec![Output::Release(L_WIN)]);
    }

    #[test]
    fn one_shot_modifier_uses_its_assignment() {
        let (config, mut global) = one_shot_win();
        // key W-LWin = A（引くときは自分の修飾も押されている。yamy と同じ）
        global.assign(
            L_WIN,
            ModSpec::none().with(BasicMod::Windows),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(A)],
        );
        // key W-C-LWin = B
        global.assign(
            L_WIN,
            ModSpec::none()
                .with(BasicMod::Windows)
                .with(BasicMod::Control),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(
            feed(&mut e, Input::up(L_WIN)),
            vec![Output::Press(A), Output::Release(A)]
        );
        // 引くときの修飾は押したときのもの（離す前に Control を離しても C- で引く）
        assert_eq!(
            feed(&mut e, Input::down(L_CONTROL)),
            vec![Output::Press(L_CONTROL)]
        );
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(
            feed(&mut e, Input::up(L_CONTROL)),
            vec![Output::Release(L_CONTROL)]
        );
        assert_eq!(
            feed(&mut e, Input::up(L_WIN)),
            vec![Output::Press(B), Output::Release(B)]
        );
    }

    #[test]
    fn one_shot_modifier_with_other_key_acts_as_modifier() {
        let (config, global) = one_shot_win();
        let mut e = engine(config, vec![global]);

        // 押している間は修飾として効き、他のキーを挟んだら離しで何も出さない
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Press(L_WIN), Output::Press(A)]
        );
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(A)]);
        assert_eq!(feed(&mut e, Input::up(L_WIN)), vec![Output::Release(L_WIN)]);
        // 挟んだ記録は次に持ち越さない
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(
            feed(&mut e, Input::up(L_WIN)),
            vec![Output::Press(L_WIN), Output::Release(L_WIN)]
        );
        // def key に無いキーは挟んでも取り消さない（yamy と同じ）
        let undefined = Key::plain(0x45);
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(feed(&mut e, Input::down(undefined)), vec![]);
        assert_eq!(feed(&mut e, Input::up(undefined)), vec![]);
        assert_eq!(
            feed(&mut e, Input::up(L_WIN)),
            vec![Output::Press(L_WIN), Output::Release(L_WIN)]
        );
    }

    #[test]
    fn unassigned_key_passes_through() {
        let (config, global) = base();
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(A)]);
    }

    #[test]
    fn control_h_to_backspace() {
        let (config, mut global) = base();
        // key C-H = BackSpace
        global.assign(
            H,
            ModSpec::none().with(BasicMod::Control),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(BACK_SPACE)],
        );
        let mut e = engine(config, vec![global]);

        // 修飾キー自身は素通し
        assert_eq!(
            feed(&mut e, Input::down(L_CONTROL)),
            vec![Output::Press(L_CONTROL)]
        );
        // BackSpace は修飾なしで出すので、OS 側の Control を先に離す
        assert_eq!(
            feed(&mut e, Input::down(H)),
            vec![Output::Release(L_CONTROL), Output::Press(BACK_SPACE)]
        );
        assert_eq!(
            feed(&mut e, Input::up(H)),
            vec![Output::Release(BACK_SPACE)]
        );
        // Control は既に離れているので何も出ない
        assert_eq!(feed(&mut e, Input::up(L_CONTROL)), vec![]);

        // 修飾の無い H は素通し
        assert_eq!(feed(&mut e, Input::down(H)), vec![Output::Press(H)]);
        assert_eq!(feed(&mut e, Input::up(H)), vec![Output::Release(H)]);
    }

    #[test]
    fn modifier_released_for_an_output_is_pressed_again_for_the_next_key() {
        let (config, mut global) = base();
        // key C-H = BackSpace
        global.assign(
            H,
            ModSpec::none().with(BasicMod::Control),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(BACK_SPACE)],
        );
        let mut e = engine(config, vec![global]);
        // C-H で BackSpace を出すとき、OS 側の Control は離される
        feed(&mut e, Input::down(L_CONTROL));
        feed(&mut e, Input::down(H));
        feed(&mut e, Input::up(H));

        // Control は押したままなので、次のキーの前に OS 側でも押し直す
        assert_eq!(
            feed(&mut e, Input::down(F)),
            vec![Output::Press(L_CONTROL), Output::Press(F)]
        );
    }

    #[test]
    fn held_key_is_released_even_if_its_modifier_was_released_first() {
        let (config, mut global) = base();
        // key C-H = BackSpace
        global.assign(
            H,
            ModSpec::none().with(BasicMod::Control),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(BACK_SPACE)],
        );
        let mut e = engine(config, vec![global]);
        // F を押したままにして、全キー解放時の後始末で離されないようにする
        feed(&mut e, Input::down(F));
        feed(&mut e, Input::down(L_CONTROL));
        feed(&mut e, Input::down(H));

        // H より先に Control を離す（OS 側の Control は BackSpace の前に離してある）
        assert_eq!(feed(&mut e, Input::up(L_CONTROL)), vec![]);
        // H の離しは C-H でなくなっているが、押したときに出した BackSpace を離す
        assert_eq!(
            feed(&mut e, Input::up(H)),
            vec![Output::Release(BACK_SPACE)]
        );
    }

    #[test]
    fn capslock_as_control() {
        let (config, mut global) = base();
        // mod control += CapsLock
        global.add_mod_key(BasicMod::Control, CAPS_LOCK);
        // key *CapsLock = *LControl
        global.assign(
            CAPS_LOCK,
            ModSpec::any(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key_with(L_CONTROL, ModSpec::any())],
        );
        // key C-H = BackSpace
        global.assign(
            H,
            ModSpec::none().with(BasicMod::Control),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(BACK_SPACE)],
        );
        let mut e = engine(config, vec![global]);

        assert_eq!(
            feed(&mut e, Input::down(CAPS_LOCK)),
            vec![Output::Press(L_CONTROL)]
        );
        assert_eq!(
            feed(&mut e, Input::down(H)),
            vec![Output::Release(L_CONTROL), Output::Press(BACK_SPACE)]
        );
        assert_eq!(
            feed(&mut e, Input::up(H)),
            vec![Output::Release(BACK_SPACE)]
        );
        assert_eq!(feed(&mut e, Input::up(CAPS_LOCK)), vec![]);

        // CapsLock 単押しは LControl の押し離しになる
        assert_eq!(
            feed(&mut e, Input::down(CAPS_LOCK)),
            vec![Output::Press(L_CONTROL)]
        );
        assert_eq!(
            feed(&mut e, Input::up(CAPS_LOCK)),
            vec![Output::Release(L_CONTROL)]
        );
    }

    /// `C-X` で Sub へ。Sub では C-F が H。プレフィックス中に R_CONTROL を押して F を押す
    fn prefix_then_control_f(ignore_modifiers: bool) -> Vec<Vec<Output>> {
        let (config, mut global) = base();
        // keymap Global: key C-X = &Prefix(Sub, ignore_modifiers)
        // keymap Sub : Global: key C-F = H
        let sub = KeymapId(1);
        let ctrl = ModSpec::none().with(BasicMod::Control);
        let (both, any) = (EdgeSpec::Both, LockSpec::any());
        global.assign(
            X,
            ctrl,
            both,
            any,
            vec![Action::Prefix(sub, ignore_modifiers)],
        );
        let mut sub_km = Keymap::new("Sub", Some(GLOBAL));
        sub_km.add_mod_key(BasicMod::Control, L_CONTROL);
        sub_km.add_mod_key(BasicMod::Control, R_CONTROL);
        sub_km.assign(F, ctrl, both, any, vec![Action::key(H)]);
        let mut e = engine(config, vec![global, sub_km]);
        [
            Input::down(L_CONTROL),
            Input::down(X),
            Input::up(X),
            Input::down(R_CONTROL),
            Input::up(L_CONTROL),
            Input::down(F),
        ]
        .into_iter()
        .map(|i| feed(&mut e, i))
        .collect()
    }

    /// default.mayu の `key Escape = &Prefix(GlobalEscape) &EditNextModifier(M-)` を B で。
    /// GlobalEscape では M-X が H。A は `&Prefix(GlobalEscape)` だけ
    fn escape_to_meta() -> Engine {
        const L_ALT: Key = Key::plain(0x38);
        let (mut config, mut global) = base();
        config.keys.push(L_ALT);
        config.def_mod(BasicMod::Alt, [L_ALT]);
        global.add_mod_key(BasicMod::Alt, L_ALT);
        let esc = KeymapId(1);
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        let meta = ModSpec::any().with(BasicMod::Alt);
        global.assign(
            B,
            none,
            both,
            any,
            vec![
                Action::Prefix(esc, true),
                Action::EditNextModifier(meta, any),
            ],
        );
        global.assign(A, none, both, any, vec![Action::Prefix(esc, true)]);
        let mut esc_km = Keymap::new("GlobalEscape", Some(GLOBAL));
        esc_km.add_mod_key(BasicMod::Control, L_CONTROL);
        esc_km.add_mod_key(BasicMod::Control, R_CONTROL);
        esc_km.add_mod_key(BasicMod::Alt, L_ALT);
        let alt = ModSpec::none().with(BasicMod::Alt);
        esc_km.assign(X, alt, both, any, vec![Action::key(H)]);
        engine(config, vec![global, esc_km])
    }

    /// `key A-X = ~A-*H`。Alt は L_ALT、Shift は L_SHIFT
    fn alt_x_to_h() -> Engine {
        const L_ALT: Key = Key::plain(0x38);
        const L_SHIFT: Key = Key::plain(0x2a);
        let (mut config, mut global) = base();
        config.keys.extend([L_ALT, L_SHIFT]);
        config.def_mod(BasicMod::Alt, [L_ALT]);
        config.def_mod(BasicMod::Shift, [L_SHIFT]);
        global.add_mod_key(BasicMod::Alt, L_ALT);
        global.add_mod_key(BasicMod::Shift, L_SHIFT);
        let alt = ModSpec::none().with(BasicMod::Alt);
        let no_alt = ModSpec::any().without(BasicMod::Alt);
        global.assign(
            X,
            alt,
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key_with(H, no_alt)],
        );
        engine(config, vec![global])
    }

    #[test]
    fn releasing_alt_just_pressed_inserts_shift() {
        const L_ALT: Key = Key::plain(0x38);
        const L_SHIFT: Key = Key::plain(0x2a);
        let mut e = alt_x_to_h();
        assert_eq!(feed(&mut e, Input::down(L_ALT)), vec![Output::Press(L_ALT)]);
        // 最後に出したのが Alt の押しなので、Alt を離す前に Shift を押して離す
        assert_eq!(
            feed(&mut e, Input::down(X)),
            vec![
                Output::Press(L_SHIFT),
                Output::Release(L_SHIFT),
                Output::Release(L_ALT),
                Output::Press(H)
            ]
        );
    }

    #[test]
    fn releasing_alt_after_another_key_does_not_insert_shift() {
        const L_ALT: Key = Key::plain(0x38);
        let mut e = alt_x_to_h();
        feed(&mut e, Input::down(L_ALT));
        feed(&mut e, Input::down(F));
        feed(&mut e, Input::up(F));
        assert_eq!(
            feed(&mut e, Input::down(X)),
            vec![Output::Release(L_ALT), Output::Press(H)]
        );
    }

    #[test]
    fn releasing_windows_just_pressed_inserts_shift() {
        const L_SHIFT: Key = Key::plain(0x2a);
        // def mod Windows = LWin / def mod Shift = LShift / key W-X = ~W-*H
        let (mut config, mut global) = base();
        config.keys.push(L_SHIFT);
        config.def_mod(BasicMod::Windows, [L_WIN]);
        config.def_mod(BasicMod::Shift, [L_SHIFT]);
        global.add_mod_key(BasicMod::Windows, L_WIN);
        global.add_mod_key(BasicMod::Shift, L_SHIFT);
        global.assign(
            X,
            ModSpec::none().with(BasicMod::Windows),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key_with(
                H,
                ModSpec::any().without(BasicMod::Windows),
            )],
        );
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![Output::Press(L_WIN)]);
        // 最後に出したのが Windows の押しなので、Windows を離す前に Shift を押して離す
        assert_eq!(
            feed(&mut e, Input::down(X)),
            vec![
                Output::Press(L_SHIFT),
                Output::Release(L_SHIFT),
                Output::Release(L_WIN),
                Output::Press(H)
            ]
        );
    }

    #[test]
    fn releasing_alt_just_pressed_inserts_control_when_shift_is_not_defined() {
        const L_ALT: Key = Key::plain(0x38);
        // def mod Alt = LAlt（def mod Shift は無い） / key A-X = ~A-*H
        let (mut config, mut global) = base();
        config.keys.push(L_ALT);
        config.def_mod(BasicMod::Alt, [L_ALT]);
        global.add_mod_key(BasicMod::Alt, L_ALT);
        global.assign(
            X,
            ModSpec::none().with(BasicMod::Alt),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key_with(H, ModSpec::any().without(BasicMod::Alt))],
        );
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(L_ALT)), vec![Output::Press(L_ALT)]);
        // Shift が定義に無いので、Alt を離す前に Control を押して離す
        assert_eq!(
            feed(&mut e, Input::down(X)),
            vec![
                Output::Press(L_CONTROL),
                Output::Release(L_CONTROL),
                Output::Release(L_ALT),
                Output::Press(H)
            ]
        );
    }

    #[test]
    fn edit_next_modifier_adds_modifier_to_next_key() {
        let mut e = escape_to_meta();
        assert_eq!(feed(&mut e, Input::down(B)), vec![]);
        assert_eq!(feed(&mut e, Input::up(B)), vec![]);
        // X は M-X として GlobalEscape で引かれる
        assert_eq!(feed(&mut e, Input::down(X)), vec![Output::Press(H)]);
        assert_eq!(feed(&mut e, Input::up(X)), vec![Output::Release(H)]);
        assert!(!e.is_prefix);
        // 割付の無いキーは、Alt を付けたまま素通しになる
        feed(&mut e, Input::down(B));
        feed(&mut e, Input::up(B));
        assert_eq!(
            feed(&mut e, Input::down(F)),
            vec![Output::Press(Key::plain(0x38)), Output::Press(F)]
        );
    }

    #[test]
    fn prefix_alone_does_not_edit_next_modifier() {
        let mut e = escape_to_meta();
        // 先に B で修飾を付ける設定を入れても、&Prefix だけのキーはそれを消す
        feed(&mut e, Input::down(B));
        feed(&mut e, Input::up(B));
        // B のプレフィックスを F で終わらせる（A が B の「次の 1 キー」として使われないように）
        tap(&mut e, F);
        feed(&mut e, Input::down(A));
        feed(&mut e, Input::up(A));
        assert_eq!(feed(&mut e, Input::down(X)), vec![Output::Press(X)]);
    }

    #[test]
    fn edit_next_modifier_alone_applies_to_the_next_key_only() {
        // key B = &EditNextModifier(C-) / key C-A = H
        let (config, mut global) = base();
        let (both, any) = (EdgeSpec::Both, LockSpec::any());
        let ctrl = ModSpec::any().with(BasicMod::Control);
        global.assign(
            B,
            ModSpec::none(),
            both,
            any,
            vec![Action::EditNextModifier(ctrl, any)],
        );
        global.assign(
            A,
            ModSpec::none().with(BasicMod::Control),
            both,
            any,
            vec![Action::key(H)],
        );
        let mut e = engine(config, vec![global]);

        tap(&mut e, B);
        // 次の A は C-A として引かれる
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(H)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(H)]);
        // その次の A には修飾が付かない
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
    }

    #[test]
    fn edit_next_modifier_with_a_lock_looks_up_the_next_key_with_that_lock() {
        // key B = &EditNextModifier(IL-) / key IL-A = H
        let (config, mut global) = base();
        let (none, both) = (ModSpec::none(), EdgeSpec::Both);
        let ime_on = LockSpec::any().with(LockMod::ImeLock);
        global.assign(
            B,
            none,
            both,
            LockSpec::any(),
            vec![Action::EditNextModifier(ModSpec::any(), ime_on)],
        );
        global.assign(
            A,
            none,
            both,
            LockSpec::assign_default().with(LockMod::ImeLock),
            vec![Action::key(H)],
        );
        let mut e = engine(config, vec![global]);

        // IME はオフのまま。次の A は IL-A として引かれる
        tap(&mut e, B);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(H)]);
    }

    #[test]
    fn modifier_in_prefix_is_true_modifier() {
        let out = prefix_then_control_f(true);
        // R_CONTROL の押しも L_CONTROL の離しも OS へ出さない。C-F は Sub で引かれる
        assert_eq!(out[3], vec![]);
        assert_eq!(out[4], vec![]);
        assert_eq!(out[5], vec![Output::Release(L_CONTROL), Output::Press(H)]);
    }

    #[test]
    fn modifier_in_prefix_is_sent_without_ignore_modifiers() {
        let out = prefix_then_control_f(false);
        assert_eq!(out[3], vec![Output::Press(R_CONTROL)]);
        assert_eq!(out[4], vec![Output::Release(L_CONTROL)]);
        assert_eq!(out[5], vec![Output::Release(R_CONTROL), Output::Press(H)]);
    }

    #[test]
    fn one_shot_modifier_in_prefix_is_true_modifier() {
        // mod win = !!LWin
        // keymap Global: key X = &Prefix(Sub)
        // keymap Sub : Global: key F = Right
        let (config, mut global) = one_shot_win();
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        let sub = KeymapId(1);
        global.assign(X, none, both, any, vec![Action::Prefix(sub, true)]);
        let mut s = Keymap::new("Sub", Some(GLOBAL));
        s.add_mod_key(BasicMod::Control, L_CONTROL);
        s.add_mod_key(BasicMod::Control, R_CONTROL);
        s.add_one_shot_mod_key(BasicMod::Windows, L_WIN);
        s.assign(F, none, both, any, vec![Action::key(RIGHT)]);
        let mut e = engine(config, vec![global, s]);
        tap(&mut e, X);

        // プレフィックスの間は、`!!` の LWin を単独で押して離しても LWin を出さない
        assert_eq!(feed(&mut e, Input::down(L_WIN)), vec![]);
        assert_eq!(feed(&mut e, Input::up(L_WIN)), vec![]);
        // プレフィックスは続いていて、次の 1 キーは Sub で引かれる
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(RIGHT)]);
    }

    #[test]
    fn prefix_switches_keymap_for_next_key() {
        let (config, mut global) = base();
        let cx = KeymapId(1);
        // keymap Global: key C-X = &Prefix(EmacsC-X)
        global.assign(
            X,
            ModSpec::none().with(BasicMod::Control),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::Prefix(cx, true)],
        );
        // keymap EmacsC-X : Global: key F = Right
        let mut emacs_cx = Keymap::new("EmacsC-X", Some(GLOBAL));
        emacs_cx.add_mod_key(BasicMod::Control, L_CONTROL);
        emacs_cx.add_mod_key(BasicMod::Control, R_CONTROL);
        emacs_cx.assign(
            F,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(RIGHT)],
        );
        let mut e = engine(config, vec![global, emacs_cx]);

        assert_eq!(
            feed(&mut e, Input::down(L_CONTROL)),
            vec![Output::Press(L_CONTROL)]
        );
        // C-x: 遷移だけで出力なし
        assert_eq!(feed(&mut e, Input::down(X)), vec![]);
        assert_eq!(feed(&mut e, Input::up(X)), vec![]);
        assert_eq!(e.current, cx);
        assert!(e.is_prefix);
        // 修飾キーを離しても前置状態は続く
        assert_eq!(
            feed(&mut e, Input::up(L_CONTROL)),
            vec![Output::Release(L_CONTROL)]
        );
        assert_eq!(e.current, cx);
        // 次の 1 キーは EmacsC-X で解決される
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(RIGHT)]);
        assert_eq!(e.current, GLOBAL);
        assert!(!e.is_prefix);
        // F の離しは、前置が解けた後でも押したときの動作列で引くので、Right を離す
        assert_eq!(feed(&mut e, Input::up(F)), vec![Output::Release(RIGHT)]);

        // 前置が解けた後の F は素通し
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(F)]);
        assert_eq!(feed(&mut e, Input::up(F)), vec![Output::Release(F)]);
    }

    #[test]
    fn prefix_survives_a_title_change_of_the_same_window() {
        let (config, mut global) = base();
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        let sub = KeymapId(1);
        // keymap Global: key X = &Prefix(Sub)
        global.assign(X, none, both, any, vec![Action::Prefix(sub, true)]);
        // keymap Sub : Global: key F = Right
        let mut s = Keymap::new("Sub", Some(GLOBAL));
        s.assign(F, none, both, any, vec![Action::key(RIGHT)]);
        let mut e = engine(config, vec![global, s]);
        e.set_focus(1, "a.exe:Edit", "t");
        feed(&mut e, Input::down(X));
        feed(&mut e, Input::up(X));

        // 同じ窓の題だけが変わる
        e.set_focus(1, "a.exe:Edit", "u");

        // 次の 1 キーは Sub で解決される
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(RIGHT)]);
    }

    /// 題で一致する window キーマップが変わる設定。題 `t` の窓（hwnd 1）にフォーカスがある。
    ///
    /// ```text
    /// keymap Global              : key X = &Prefix(Sub)
    /// keymap Sub : Global        : key F = Right
    /// window U /a/ && /u/ : Global : key F = B  key A = &KeymapPrevPrefix(1)
    /// ```
    fn title_keymap_engine() -> Engine {
        let (config, mut global) = base();
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        let sub = KeymapId(1);
        global.assign(X, none, both, any, vec![Action::Prefix(sub, true)]);
        let mut s = Keymap::new("Sub", Some(GLOBAL));
        s.assign(F, none, both, any, vec![Action::key(RIGHT)]);
        let mut u = Keymap::new("U", Some(GLOBAL));
        u.window = Some(WindowMatch::new("a", Some("u"), WindowOp::And).unwrap());
        u.assign(F, none, both, any, vec![Action::key(B)]);
        u.assign(A, none, both, any, vec![Action::KeymapPrevPrefix(1)]);
        let mut e = engine(config, vec![global, s, u]);
        e.set_focus(1, "a.exe:Edit", "t");
        e
    }

    #[test]
    fn prefix_survives_a_title_change_that_changes_the_window_keymaps() {
        let mut e = title_keymap_engine();
        tap(&mut e, X);

        // 同じ窓の題が変わり、window U も一致するようになる
        e.set_focus(1, "a.exe:Edit", "u");

        // 次の 1 キーは Sub で、その後は新しい列の先頭の U で解決される
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(RIGHT)]);
        assert_eq!(feed(&mut e, Input::up(F)), vec![Output::Release(RIGHT)]);
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(B)]);
    }

    #[test]
    fn prefix_survives_a_title_change_before_the_prefix_key_is_released() {
        let mut e = title_keymap_engine();
        feed(&mut e, Input::down(X));

        e.set_focus(1, "a.exe:Edit", "u");

        // X の離しの後も、次の 1 キーは Sub で解決される
        assert_eq!(feed(&mut e, Input::up(X)), vec![]);
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(RIGHT)]);
    }

    #[test]
    fn prefix_history_survives_a_title_change_of_the_same_window() {
        let mut e = title_keymap_engine();
        tap(&mut e, X);
        tap(&mut e, F);

        e.set_focus(1, "a.exe:Edit", "u");

        // window U の key A = &KeymapPrevPrefix(1): 1 段前は Global で、A がそのまま出る
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
    }

    #[test]
    fn title_change_without_a_prefix_uses_the_new_window_keymaps() {
        let mut e = title_keymap_engine();

        e.set_focus(1, "a.exe:Edit", "u");

        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(B)]);
    }

    #[test]
    fn prefix_is_dropped_when_another_window_gets_the_focus() {
        let mut e = title_keymap_engine();
        tap(&mut e, X);

        // 別の窓へ移る
        e.set_focus(2, "a.exe:Edit", "u");

        // Sub ではなく、移った先の window U で解決される
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(B)]);
    }

    /// マニュアルの `&KeymapPrevPrefix` の例。Y は F、出力の C・D は H・RIGHT で代える。
    ///
    /// ```text
    /// keymap E      : key A = &KeymapPrevPrefix(2)
    /// keymap D      : key X = &Prefix(E)  key A = D
    /// keymap C      : key X = &Prefix(D)  key A = C  key Y = &Prefix(E)
    /// keymap B      : key X = &Prefix(C)  key A = B
    /// keymap Global : key X = &Prefix(B)  key A = A
    /// ```
    fn keymap_prev_prefix_engine() -> Engine {
        let (config, mut global) = base();
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        let (kb, kc, kd, ke) = (KeymapId(1), KeymapId(2), KeymapId(3), KeymapId(4));
        global.assign(X, none, both, any, vec![Action::Prefix(kb, true)]);
        global.assign(A, none, both, any, vec![Action::key(A)]);
        let mut b = Keymap::new("B", Some(GLOBAL));
        b.assign(X, none, both, any, vec![Action::Prefix(kc, true)]);
        b.assign(A, none, both, any, vec![Action::key(B)]);
        let mut c = Keymap::new("C", Some(GLOBAL));
        c.assign(X, none, both, any, vec![Action::Prefix(kd, true)]);
        c.assign(A, none, both, any, vec![Action::key(H)]);
        c.assign(F, none, both, any, vec![Action::Prefix(ke, true)]);
        let mut d = Keymap::new("D", Some(GLOBAL));
        d.assign(X, none, both, any, vec![Action::Prefix(ke, true)]);
        d.assign(A, none, both, any, vec![Action::key(RIGHT)]);
        let mut e = Keymap::new("E", Some(GLOBAL));
        e.assign(A, none, both, any, vec![Action::KeymapPrevPrefix(2)]);
        engine(config, vec![global, b, c, d, e])
    }

    /// 押して離す。出力は捨てる。
    fn tap(e: &mut Engine, key: Key) {
        feed(e, Input::down(key));
        feed(e, Input::up(key));
    }

    #[test]
    fn keymap_prev_prefix_uses_the_keymap_n_prefixes_back() {
        // X X X X A: E に居て、2 段前は C
        let mut e = keymap_prev_prefix_engine();
        for _ in 0..4 {
            tap(&mut e, X);
        }
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(H)]);

        // X X Y A: E に居て、2 段前は B
        let mut e = keymap_prev_prefix_engine();
        tap(&mut e, X);
        tap(&mut e, X);
        tap(&mut e, F);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    /// `keymap Global: key X = &Prefix(Sub)` / `keymap Sub: key A = &KeymapPrevPrefix(previous)`、
    /// Global の A は B。X A と押したときの A の出力。
    fn prev_prefix_after_one_prefix(previous: i32) -> Vec<Output> {
        let (config, mut global) = base();
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        let sub = KeymapId(1);
        global.assign(X, none, both, any, vec![Action::Prefix(sub, true)]);
        global.assign(A, none, both, any, vec![Action::key(B)]);
        let mut s = Keymap::new("Sub", Some(GLOBAL));
        s.assign(A, none, both, any, vec![Action::KeymapPrevPrefix(previous)]);
        let mut e = engine(config, vec![global, s]);
        tap(&mut e, X);
        feed(&mut e, Input::down(A))
    }

    #[test]
    fn keymap_prev_prefix_does_nothing_out_of_range() {
        assert_eq!(prev_prefix_after_one_prefix(1), vec![Output::Press(B)]);
        // 0 以下は yamy も何もしない
        assert_eq!(prev_prefix_after_one_prefix(0), vec![]);
        assert_eq!(prev_prefix_after_one_prefix(-1), vec![]);
        // 履歴が足りない。yamy は履歴の外を読む。newmayu は何もしない
        assert_eq!(prev_prefix_after_one_prefix(2), vec![]);
    }

    #[test]
    fn prefix_history_keeps_64_and_is_cleared_on_focus_change() {
        let (config, mut global) = base();
        // key X = &Prefix(Global)
        global.assign(
            X,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::Prefix(GLOBAL, true)],
        );
        let mut e = engine(config, vec![global]);
        tap(&mut e, X);
        // 次の 1 キーを引き終えても履歴は残る
        tap(&mut e, A);
        assert_eq!(e.prefix_history.len(), 1);
        for _ in 0..70 {
            tap(&mut e, X);
        }
        assert_eq!(e.prefix_history.len(), 64);

        e.set_focus(1, "Notepad", "無題");
        assert!(e.prefix_history.is_empty());
    }

    /// `keymap Global: key X = …`（`assign_x` が入れる） / `keymap Sub: key F = B`。
    fn cancel_prefix_engine(assign_x: impl FnOnce(&mut Keymap, KeymapId)) -> Engine {
        let (config, mut global) = base();
        let sub = KeymapId(1);
        assign_x(&mut global, sub);
        let mut s = Keymap::new("Sub", Some(GLOBAL));
        s.assign(
            F,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(B)],
        );
        engine(config, vec![global, s])
    }

    /// マニュアルの例: `key F = &Toggle(Lock0)` / `key L0-A = B`（ひらがな は F で代える）。
    fn toggle_engine(toggle: Toggle) -> Engine {
        let (config, mut global) = base();
        let (none, both) = (ModSpec::none(), EdgeSpec::Both);
        global.assign(
            F,
            none,
            both,
            LockSpec::assign_default(),
            vec![Action::Toggle(LockMod::Lock0, toggle)],
        );
        global.assign(
            A,
            none,
            both,
            LockSpec::assign_default().with(LockMod::Lock0),
            vec![Action::key(B)],
        );
        engine(config, vec![global])
    }

    #[test]
    fn toggle_switches_the_lock_on_release() {
        let mut e = toggle_engine(Toggle::Toggle);
        // ロックがオフのうちは L0-A は効かない
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(A)]);

        // 押しただけでは切り替わらない
        assert_eq!(feed(&mut e, Input::down(F)), vec![]);
        assert!(!e.locks.contains(LockMod::Lock0));
        assert_eq!(feed(&mut e, Input::up(F)), vec![]);
        assert!(e.locks.contains(LockMod::Lock0));

        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);

        // もう一度でオフに戻る
        tap(&mut e, F);
        assert!(!e.locks.contains(LockMod::Lock0));
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
    }

    #[test]
    fn toggle_on_and_off_force_the_lock() {
        let mut e = toggle_engine(Toggle::On);
        tap(&mut e, F);
        tap(&mut e, F);
        assert!(e.locks.contains(LockMod::Lock0));

        let mut e = toggle_engine(Toggle::Off);
        e.set_lock(LockMod::Lock0, true);
        tap(&mut e, F);
        tap(&mut e, F);
        assert!(!e.locks.contains(LockMod::Lock0));
    }

    /// マニュアルの例: `key A = B` / `key R-A = H`。
    fn repeat_engine() -> Engine {
        let (config, mut global) = base();
        let (none, both, d) = (ModSpec::none(), EdgeSpec::Both, LockSpec::assign_default());
        global.assign(A, none, both, d, vec![Action::key(B)]);
        global.assign(A, none, both, d.with(LockMod::Repeat), vec![Action::key(H)]);
        engine(config, vec![global])
    }

    #[test]
    fn repeat_matches_from_the_second_press() {
        let mut e = repeat_engine();
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(H)]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(H)]);
        assert_eq!(
            feed(&mut e, Input::up(A)),
            vec![Output::Release(H), Output::Release(B)]
        );
        // 離した後の押しは、リピートではない
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn repeat_ends_when_another_key_is_pressed() {
        let mut e = repeat_engine();
        feed(&mut e, Input::down(A));
        assert_eq!(feed(&mut e, Input::down(X)), vec![Output::Press(X)]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn release_is_a_repeat_only_after_a_repeated_press() {
        // key D-A = B / key U-R-A = H / key U-~R-A = X
        let (config, mut global) = base();
        let (none, d) = (ModSpec::none(), LockSpec::assign_default());
        global.assign(A, none, EdgeSpec::Down, d, vec![Action::key(B)]);
        let up = EdgeSpec::Up;
        global.assign(A, none, up, d.with(LockMod::Repeat), vec![Action::key(H)]);
        global.assign(
            A,
            none,
            up,
            d.without(LockMod::Repeat),
            vec![Action::key(X)],
        );
        let mut e = engine(config, vec![global]);

        feed(&mut e, Input::down(A));
        assert_eq!(
            feed(&mut e, Input::up(A)),
            vec![Output::Press(X), Output::Release(X)]
        );
        feed(&mut e, Input::down(A));
        feed(&mut e, Input::down(A));
        assert_eq!(
            feed(&mut e, Input::up(A)),
            vec![Output::Press(H), Output::Release(H)]
        );
    }

    #[test]
    fn max_and_min_follow_the_show_state() {
        // key MAX-A = B / key MIN-A = H
        let (config, mut global) = base();
        let (none, both, d) = (ModSpec::none(), EdgeSpec::Both, LockSpec::assign_default());
        global.assign(
            A,
            none,
            both,
            d.with(LockMod::Maximized),
            vec![Action::key(B)],
        );
        global.assign(
            A,
            none,
            both,
            d.with(LockMod::Minimized),
            vec![Action::key(H)],
        );
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
        feed(&mut e, Input::up(A));
        e.set_show(true, false);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        feed(&mut e, Input::up(A));
        e.set_show(false, true);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(H)]);
        feed(&mut e, Input::up(A));
        e.set_show(false, false);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
    }

    #[test]
    fn mmax_follows_the_mdi_show_state_apart_from_max() {
        // key MMAX-A = B
        let (config, mut global) = base();
        let d = LockSpec::assign_default().with(LockMod::MdiMaximized);
        global.assign(A, ModSpec::none(), EdgeSpec::Both, d, vec![Action::key(B)]);
        let mut e = engine(config, vec![global]);

        e.set_show(true, false);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
        feed(&mut e, Input::up(A));
        e.set_mdi_show(true, false);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        feed(&mut e, Input::up(A));
        e.set_mdi_show(false, false);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
    }

    #[test]
    fn mmin_follows_the_mdi_show_state() {
        // key MMIN-A = B
        let (config, mut global) = base();
        let d = LockSpec::assign_default().with(LockMod::MdiMinimized);
        global.assign(A, ModSpec::none(), EdgeSpec::Both, d, vec![Action::key(B)]);
        let mut e = engine(config, vec![global]);

        e.set_mdi_show(false, true);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn set_focus_tells_whether_the_window_changed() {
        let (config, global) = base();
        let mut e = engine(config, vec![global]);
        assert!(e.set_focus(1, "a.exe:Edit", "t"));
        assert!(!e.set_focus(1, "a.exe:Edit", "t"));
        assert!(e.set_focus(1, "a.exe:Edit", "u"));
        assert!(e.set_focus(2, "a.exe:Edit", "u"));
    }

    /// `key C-A = 動作…`（Control は LControl）。
    fn control_a(actions: Vec<Action>) -> Engine {
        let (config, mut global) = base();
        global.assign(
            A,
            ModSpec::none().with(BasicMod::Control),
            EdgeSpec::Both,
            LockSpec::any(),
            actions,
        );
        let mut e = engine(config, vec![global]);
        e.set_focus(1, "x.exe:Edit", "");
        feed(&mut e, Input::down(L_CONTROL));
        e
    }

    fn modified(mods: ModSpec, edge: EdgeSpec, action: Action) -> Action {
        Action::Modified {
            mods,
            edge,
            action: Box::new(action),
        }
    }

    #[test]
    fn sync_releases_the_modifiers_before_waiting() {
        // key C-A = &Sync: 何も書かない &Sync は修飾を全部離してから待つ
        let mut e = control_a(vec![Action::Sync]);
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Release(L_CONTROL), Output::Sync]
        );
    }

    #[test]
    fn sync_sets_the_modifiers_written_before_it() {
        // key C-A = C-&Sync: Control を押したまま待つ
        let c = ModSpec::none().with(BasicMod::Control);
        let mut e = control_a(vec![modified(c, EdgeSpec::Both, Action::Sync)]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Sync]);

        // key C-A = *&Sync: 修飾には触らない
        let mut e = control_a(vec![modified(ModSpec::any(), EdgeSpec::Both, Action::Sync)]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Sync]);

        // key A = C-&Sync: 押されていなければ押す
        let (config, mut global) = base();
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![modified(c, EdgeSpec::Both, Action::Sync)],
        );
        let mut e = engine(config, vec![global]);
        e.set_focus(1, "x.exe:Edit", "");
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Press(L_CONTROL), Output::Sync]
        );
    }

    #[test]
    fn up_and_down_before_a_function_choose_when_it_runs() {
        // key A = D-&Toggle(Lock0): &Toggle は離しで切り替えるので、押しだけでは動かない
        let toggle = Action::Toggle(LockMod::Lock0, Toggle::Toggle);
        let engine_of = |edge| {
            let (config, mut global) = base();
            global.assign(
                A,
                ModSpec::none(),
                EdgeSpec::Both,
                LockSpec::any(),
                vec![modified(ModSpec::none(), edge, toggle.clone())],
            );
            engine(config, vec![global])
        };
        let mut e = engine_of(EdgeSpec::Down);
        tap(&mut e, A);
        assert!(!e.locks.contains(LockMod::Lock0));
        let mut e = engine_of(EdgeSpec::Up);
        tap(&mut e, A);
        assert!(e.locks.contains(LockMod::Lock0));
    }

    #[test]
    fn locks_can_be_carried_to_a_new_engine() {
        let mut e = toggle_engine(Toggle::On);
        tap(&mut e, F);
        let locks = e.locks();
        let mut e = toggle_engine(Toggle::On);
        e.set_locks(locks);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn cancel_prefix_ends_the_prefix_on_press() {
        // key X = &Prefix(Sub) &CancelPrefix
        let mut e = cancel_prefix_engine(|global, sub| {
            global.assign(
                X,
                ModSpec::none(),
                EdgeSpec::Both,
                LockSpec::any(),
                vec![Action::Prefix(sub, true), Action::CancelPrefix],
            );
        });
        tap(&mut e, X);
        assert!(!e.is_prefix);
        assert_eq!(e.current, GLOBAL);
        // 次のキーは Sub ではなく Global で引かれる
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(F)]);
    }

    #[test]
    fn cancel_prefix_ends_the_prefix_on_release() {
        // key D-X = &Prefix(Sub) / key U-X = &CancelPrefix
        let mut e = cancel_prefix_engine(|global, sub| {
            global.assign(
                X,
                ModSpec::none(),
                EdgeSpec::Down,
                LockSpec::any(),
                vec![Action::Prefix(sub, true)],
            );
            global.assign(
                X,
                ModSpec::none(),
                EdgeSpec::Up,
                LockSpec::any(),
                vec![Action::CancelPrefix],
            );
        });
        feed(&mut e, Input::down(X));
        assert!(e.is_prefix);
        feed(&mut e, Input::up(X));
        assert!(!e.is_prefix);
        assert_eq!(e.current, GLOBAL);
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(F)]);
    }

    #[test]
    fn default_action_passes_the_physical_key_through() {
        let (mut config, mut global) = base();
        // key *A = B / key C-A = &Default
        // 同じキーマップで C-A を &Default にすると、*A→B を通らず A がそのまま出る
        global.assign(
            A,
            ModSpec::any(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(B)],
        );
        global.assign(
            A,
            ModSpec::none().with(BasicMod::Control),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::Default],
        );
        config.def_mod(BasicMod::Control, [L_CONTROL]);
        let mut e = engine(config, vec![global]);
        assert_eq!(
            feed(&mut e, Input::down(L_CONTROL)),
            vec![Output::Press(L_CONTROL)]
        );
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(A)]);
        assert_eq!(
            feed(&mut e, Input::up(L_CONTROL)),
            vec![Output::Release(L_CONTROL)]
        );
        // 修飾なしの A は割付どおり B
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn ime_state_selects_assignment() {
        let (config, mut global) = base();
        // key A = B        （既定: 変換中でないとき）
        // key IC-A = X     （変換中）
        // key IL-F = Right （IME オン）
        let d = LockSpec::assign_default();
        global.assign(A, ModSpec::none(), EdgeSpec::Both, d, vec![Action::key(B)]);
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            d.with(LockMod::ImeComp),
            vec![Action::key(X)],
        );
        global.assign(
            F,
            ModSpec::none(),
            EdgeSpec::Both,
            d.with(LockMod::ImeLock),
            vec![Action::key(RIGHT)],
        );
        let mut e = engine(config, vec![global]);

        // 状態が分からないうちは IME オフ・変換中でない扱い
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(F)]);
        assert_eq!(feed(&mut e, Input::up(F)), vec![Output::Release(F)]);

        // IME オン・変換中でない
        e.set_ime(true, false);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(RIGHT)]);
        assert_eq!(feed(&mut e, Input::up(F)), vec![Output::Release(RIGHT)]);

        // 変換中: 既定の割付は効かず、IC- の割付が効く
        e.set_ime(true, true);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(X)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(X)]);
    }

    #[test]
    fn window_keymaps_are_tried_in_order() {
        let (config, mut global) = base();
        let any = LockSpec::any();
        // keymap Global:                 key A = B
        // keymap EmacsEdit : Global:     key F = Right
        // window Edit /:Edit$/ : EmacsEdit:  key H = BackSpace
        // window Note /notepad/ : Global:    key X = B      （後に定義 → 先に照合）
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            any,
            vec![Action::key(B)],
        );
        let mut emacs = Keymap::new("EmacsEdit", Some(GLOBAL));
        emacs.assign(
            F,
            ModSpec::none(),
            EdgeSpec::Both,
            any,
            vec![Action::key(RIGHT)],
        );
        let mut edit = Keymap::new("Edit", Some(KeymapId(1)));
        edit.window = Some(WindowMatch::new(":Edit$", None, WindowOp::And).unwrap());
        edit.assign(
            H,
            ModSpec::none(),
            EdgeSpec::Both,
            any,
            vec![Action::key(BACK_SPACE)],
        );
        let mut note = Keymap::new("Note", Some(GLOBAL));
        note.window = Some(WindowMatch::new("notepad", None, WindowOp::And).unwrap());
        note.assign(
            X,
            ModSpec::none(),
            EdgeSpec::Both,
            any,
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global, emacs, edit, note]);

        // 窓の情報が無いうちは Global だけ
        assert_eq!(e.focus(), &[GLOBAL]);
        assert_eq!(feed(&mut e, Input::down(H)), vec![Output::Press(H)]);
        feed(&mut e, Input::up(H));

        e.set_focus(0x10, "notepad.exe:Notepad:Edit", "無題 - メモ帳");
        assert_eq!(e.focus(), &[KeymapId(3), KeymapId(2), GLOBAL]);
        // Note で当たる
        assert_eq!(feed(&mut e, Input::down(X)), vec![Output::Press(B)]);
        feed(&mut e, Input::up(X));
        // Note → 親 Global → &OtherWindowClass → Edit で当たる
        assert_eq!(
            feed(&mut e, Input::down(H)),
            vec![Output::Press(BACK_SPACE)]
        );
        feed(&mut e, Input::up(H));
        // Note → Global → Edit → 親 EmacsEdit で当たる
        assert_eq!(feed(&mut e, Input::down(F)), vec![Output::Press(RIGHT)]);
        feed(&mut e, Input::up(F));
        // Note → Global で当たる（Global は Note の親として先に引かれる）
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        feed(&mut e, Input::up(A));
        // どこにも無い: 素通し
        assert_eq!(
            feed(&mut e, Input::down(CAPS_LOCK)),
            vec![Output::Press(CAPS_LOCK)]
        );
        feed(&mut e, Input::up(CAPS_LOCK));

        // 別の窓: Global だけに戻る
        e.set_focus(0x20, "chrome.exe:Chrome_WidgetWin_1", "");
        assert_eq!(e.focus(), &[GLOBAL]);
        assert_eq!(feed(&mut e, Input::down(H)), vec![Output::Press(H)]);
        feed(&mut e, Input::up(H));
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn shell_execute_is_output_on_press() {
        let (config, mut global) = base();
        // key A = &ShellExecute(open, "notepad.exe", , , ShowNormal)
        let s = |file: StrArg| ShellExecute {
            operation: "open".into(),
            file,
            parameters: "".into(),
            directory: "".into(),
            show: ShowCommand::ShowNormal,
        };
        let out = |file: &str| {
            Output::ShellExecute(ShellExecute {
                operation: "open".into(),
                file: file.into(),
                parameters: String::new(),
                directory: String::new(),
                show: ShowCommand::ShowNormal,
            })
        };
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::ShellExecute(s("notepad.exe".into()))],
        );
        // key B = &ShellExecute(open, $Clipboard, , , ShowNormal)
        global.assign(
            B,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::ShellExecute(s(StrArg::Clipboard))],
        );
        let mut e = engine(config, vec![global]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![out("notepad.exe")]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![]);

        let mut os = FakeOs {
            clipboard: Some("https://example.com/".into()),
            ..FakeOs::default()
        };
        e.feed(Input::down(B), &mut os);
        assert_eq!(os.out, vec![out("https://example.com/")]);
    }

    #[test]
    fn describe_bindings_is_output_on_press() {
        let (config, mut global) = base();
        // key A = &DescribeBindings
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::DescribeBindings],
        );
        let mut e = engine(config, vec![global]);
        let out = feed(&mut e, Input::down(A));
        let [Output::DescribeBindings(lines)] = out.as_slice() else {
            panic!("{out:?}");
        };
        assert!(lines[0].starts_with("window Global "));
        assert_eq!(feed(&mut e, Input::up(A)), vec![]);
    }

    #[test]
    fn investigate_and_load_setting_are_output_on_press() {
        let (config, mut global) = base();
        // key A = &InvestigateCommand &LoadSetting(a)
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::InvestigateCommand, Action::LoadSetting("a".into())],
        );
        let mut e = engine(config, vec![global]);
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::InvestigateCommand, Output::LoadSetting("a".into())]
        );
        assert_eq!(feed(&mut e, Input::up(A)), vec![]);
    }

    #[test]
    fn wait_is_output_on_press_between_keys() {
        let (config, mut global) = base();
        // key A = B &Wait(100) H
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(B), Action::Wait(100), Action::key(H)],
        );
        let mut e = engine(config, vec![global]);
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![
                Output::Press(B),
                Output::Release(B),
                Output::Wait(100),
                Output::Press(H)
            ]
        );
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(H)]);
    }

    #[test]
    fn wait_out_of_range_does_not_wait() {
        // yamy の funcWait: 0 未満と 5000 超は何もしない。0 と 5000 は待つ
        for (ms, expected) in [
            (-1, vec![]),
            (0, vec![Output::Wait(0)]),
            (5000, vec![Output::Wait(5000)]),
            (5001, vec![]),
        ] {
            let (config, mut global) = base();
            global.assign(
                A,
                ModSpec::none(),
                EdgeSpec::Both,
                LockSpec::any(),
                vec![Action::Wait(ms)],
            );
            let mut e = engine(config, vec![global]);
            assert_eq!(feed(&mut e, Input::down(A)), expected, "&Wait({ms})");
            assert_eq!(feed(&mut e, Input::up(A)), vec![]);
        }
    }

    #[test]
    fn set_ime_string_is_output_on_press_with_focus_window() {
        let (config, mut global) = base();
        // key A = &SetImeString("abc")
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::SetImeString("abc".into())],
        );
        let mut e = engine(config, vec![global]);
        // フォーカス窓が無いうちは何もしない
        assert_eq!(feed(&mut e, Input::down(A)), vec![]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![]);

        e.set_focus(0x1234, "x.exe:A", "");
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::SetImeString {
                hwnd: 0x1234,
                text: "abc".into()
            }]
        );
        // 離したときは何もしない
        assert_eq!(feed(&mut e, Input::up(A)), vec![]);
    }

    #[test]
    fn builtin_string_arguments_are_replaced_when_the_function_runs() {
        let (config, mut global) = base();
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        // key A = &SetImeString($Clipboard)
        // key B = &ClipboardCopy($WindowClassName)
        // key H = &ClipboardCopy($WindowTitleName)
        global.assign(
            A,
            none,
            both,
            any,
            vec![Action::SetImeString(StrArg::Clipboard)],
        );
        global.assign(
            B,
            none,
            both,
            any,
            vec![Action::ClipboardCopy(StrArg::WindowClassName)],
        );
        global.assign(
            H,
            none,
            both,
            any,
            vec![Action::ClipboardCopy(StrArg::WindowTitleName)],
        );
        let mut e = engine(config, vec![global]);
        e.set_focus(0x1234, "x.exe:Edit", "無題");
        let mut os = FakeOs {
            clipboard: Some("一つ目".into()),
            ..FakeOs::default()
        };
        let ime = |text: &str| Output::SetImeString {
            hwnd: 0x1234,
            text: text.into(),
        };
        e.feed(Input::down(A), &mut os);
        e.feed(Input::up(A), &mut os);
        // 値は設定を読んだときではなく、動くときのもの
        os.clipboard = Some("二つ目".into());
        e.feed(Input::down(A), &mut os);
        e.feed(Input::up(A), &mut os);
        // クリップボードに文字列が無ければ空
        os.clipboard = None;
        e.feed(Input::down(A), &mut os);
        e.feed(Input::up(A), &mut os);
        assert_eq!(os.out, vec![ime("一つ目"), ime("二つ目"), ime("")]);

        e.feed(Input::down(B), &mut os);
        assert_eq!(os.clipboard.as_deref(), Some("x.exe:Edit"));
        e.feed(Input::up(B), &mut os);
        e.feed(Input::down(H), &mut os);
        assert_eq!(os.clipboard.as_deref(), Some("無題"));
        e.feed(Input::up(H), &mut os);

        // 同じ窓のままタイトルだけ変わっても追う
        e.set_focus(0x1234, "x.exe:Edit", "a.txt");
        e.feed(Input::down(H), &mut os);
        assert_eq!(os.clipboard.as_deref(), Some("a.txt"));
    }

    #[test]
    fn help_message_with_builtins_that_are_empty_hides_the_window() {
        let (config, mut global) = base();
        // key A = &HelpMessage($Clipboard, $Clipboard)
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::HelpMessage(Some(HelpText {
                title: StrArg::Clipboard,
                body: StrArg::Clipboard,
            }))],
        );
        let mut e = engine(config, vec![global]);
        let mut os = FakeOs::default();
        e.feed(Input::down(A), &mut os);
        e.feed(Input::up(A), &mut os);
        os.clipboard = Some("x".into());
        e.feed(Input::down(A), &mut os);
        assert_eq!(
            os.out,
            vec![
                Output::Help {
                    hwnd: 0,
                    text: None
                },
                Output::Help {
                    hwnd: 0,
                    text: Some(HelpText {
                        title: "x".into(),
                        body: "x".into()
                    })
                },
            ]
        );
    }

    #[test]
    fn set_foreground_window_is_output_on_press() {
        use crate::model::WindowOp;
        let (config, mut global) = base();
        // key A = &SetForegroundWindow(/Notepad/)
        let m = ForegroundMatch::new("Notepad", WindowOp::And, ".*").unwrap();
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::SetForegroundWindow(m.clone())],
        );
        let mut e = engine(config, vec![global]);
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::SetForegroundWindow(m)]
        );
        assert_eq!(feed(&mut e, Input::up(A)), vec![]);
    }

    #[test]
    fn clipboard_copy_sets_the_clipboard_on_press() {
        let (config, mut global) = base();
        // key A = &ClipboardCopy("abc")
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::ClipboardCopy("abc".into())],
        );
        let mut e = engine(config, vec![global]);
        let mut os = FakeOs {
            clipboard: Some("前の中身".into()),
            ..FakeOs::default()
        };
        e.feed(Input::down(A), &mut os);
        assert_eq!(os.clipboard.as_deref(), Some("abc"));
        assert_eq!(os.out, vec![]);

        // 離したときは何もしない
        os.clipboard = Some("後から入れた".into());
        e.feed(Input::up(A), &mut os);
        assert_eq!(os.clipboard.as_deref(), Some("後から入れた"));
        assert_eq!(os.out, vec![]);
    }

    #[test]
    fn mayu_dialog_and_log_clear_are_output_on_press() {
        let (config, mut global) = base();
        // key A = &MayuDialog(Log, Show) &LogClear
        let show = crate::model::ShowCommand::Show;
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::MayuDialog(DialogKind::Log, show), Action::LogClear],
        );
        let mut e = engine(config, vec![global]);
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::MayuDialog(DialogKind::Log, show), Output::LogClear]
        );
        assert_eq!(feed(&mut e, Input::up(A)), vec![]);
    }

    #[test]
    fn help_message_and_variable() {
        let (config, mut global) = base();
        // key A = &HelpMessage("T", "B")
        // key B = &HelpMessage
        // key H = &Variable(1, 42) &HelpVariable("繰り返し")
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        let text = HelpText {
            title: "T".to_string(),
            body: "B".to_string(),
        };
        global.assign(
            A,
            none,
            both,
            any,
            vec![Action::HelpMessage(Some(HelpText {
                title: "T".into(),
                body: "B".into(),
            }))],
        );
        global.assign(B, none, both, any, vec![Action::HelpMessage(None)]);
        global.assign(
            H,
            none,
            both,
            any,
            vec![
                Action::Variable { mag: 1, inc: 42 },
                Action::HelpVariable("繰り返し".into()),
            ],
        );
        let mut e = engine(config, vec![global]);
        e.set_focus(0x1234, "x.exe:A", "");
        // 押したときだけ出す
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Help {
                hwnd: 0x1234,
                text: Some(text)
            }]
        );
        assert_eq!(feed(&mut e, Input::up(A)), vec![]);
        assert_eq!(
            feed(&mut e, Input::down(B)),
            vec![Output::Help {
                hwnd: 0x1234,
                text: None
            }]
        );
        feed(&mut e, Input::up(B));
        // 本文は &Variable の値
        assert_eq!(
            feed(&mut e, Input::down(H)),
            vec![Output::Help {
                hwnd: 0x1234,
                text: Some(HelpText {
                    title: "繰り返し".into(),
                    body: "42".into()
                })
            }]
        );
    }

    #[test]
    fn variable_counts_repeat() {
        let (config, mut global) = base();
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        // key A = &Variable(10, 3)
        global.assign(
            A,
            none,
            both,
            any,
            vec![Action::Variable { mag: 10, inc: 3 }],
        );
        // key B = &Repeat((X), 100)
        global.assign(
            B,
            none,
            both,
            any,
            vec![Action::Repeat {
                actions: vec![Action::key(X)],
                max: 100,
            }],
        );
        // key H = &Repeat((X), 2)
        global.assign(
            H,
            none,
            both,
            any,
            vec![Action::Repeat {
                actions: vec![Action::key(X)],
                max: 2,
            }],
        );
        let mut e = engine(config, vec![global]);

        // 変数が 0 のうちは何も出ない
        assert_eq!(feed(&mut e, Input::down(B)), vec![]);
        assert_eq!(feed(&mut e, Input::up(B)), vec![]);

        feed(&mut e, Input::down(A));
        feed(&mut e, Input::up(A));
        assert_eq!(e.variable, 3);
        // 3 回。最後の 1 回は押したまま、離しで離す
        assert_eq!(
            feed(&mut e, Input::down(B)),
            vec![
                Output::Press(X),
                Output::Release(X),
                Output::Press(X),
                Output::Release(X),
                Output::Press(X)
            ]
        );
        assert_eq!(feed(&mut e, Input::up(B)), vec![Output::Release(X)]);
        // 上限 2
        assert_eq!(
            feed(&mut e, Input::down(H)),
            vec![Output::Press(X), Output::Release(X), Output::Press(X)]
        );
        assert_eq!(feed(&mut e, Input::up(H)), vec![Output::Release(X)]);
    }

    #[test]
    fn events_fire_around_keys_and_on_prefix() {
        let (config, mut global) = base();
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        let sub = KeymapId(1);
        // event before-key-down = X / event after-key-up = H
        global.set_event(EventKind::BeforeKeyDown, vec![Action::key(X)]);
        global.set_event(EventKind::AfterKeyUp, vec![Action::key(H)]);
        // key A = &Prefix(Sub)
        global.assign(A, none, both, any, vec![Action::Prefix(sub, true)]);
        let mut subk = Keymap::new("Sub", Some(GLOBAL));
        // keymap Sub : Global: event prefixed = F
        subk.set_event(EventKind::Prefixed, vec![Action::key(F)]);
        // keymap Sub: key B = Right
        subk.assign(B, none, both, any, vec![Action::key(RIGHT)]);
        let mut e = engine(config, vec![global, subk]);

        // A 押し: Global の before-key-down → &Prefix → Sub の prefixed
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![
                Output::Press(X),
                Output::Release(X),
                Output::Press(F),
                Output::Release(F)
            ]
        );
        // A 離し: 離しは Global で引くので Global の after-key-up
        assert_eq!(
            feed(&mut e, Input::up(A)),
            vec![Output::Press(H), Output::Release(H)]
        );
        // 次の B は Sub で引く。Sub に before-key-down は無い
        assert_eq!(feed(&mut e, Input::down(B)), vec![Output::Press(RIGHT)]);
        // B 離しは Global に戻っているので Global の after-key-up
        assert_eq!(
            feed(&mut e, Input::up(B)),
            vec![Output::Release(RIGHT), Output::Press(H), Output::Release(H)]
        );
    }

    #[test]
    fn keymap_window_resolves_in_the_window_keymap() {
        let (config, mut global) = base();
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        let sub = KeymapId(1);
        // key A = &Prefix(Sub)   key B = X
        global.assign(A, none, both, any, vec![Action::Prefix(sub, true)]);
        global.assign(B, none, both, any, vec![Action::key(X)]);
        // keymap Sub: key B = &KeymapWindow   key H = F
        let mut subk = Keymap::new("Sub", None);
        subk.assign(B, none, both, any, vec![Action::KeymapWindow]);
        subk.assign(H, none, both, any, vec![Action::key(F)]);
        let mut e = engine(config, vec![global, subk]);

        feed(&mut e, Input::down(A));
        feed(&mut e, Input::up(A));
        // Sub の B は &KeymapWindow → 窓のキーマップ（Global）の B → X
        assert_eq!(feed(&mut e, Input::down(B)), vec![Output::Press(X)]);
        assert_eq!(feed(&mut e, Input::up(B)), vec![Output::Release(X)]);
        feed(&mut e, Input::down(A));
        feed(&mut e, Input::up(A));
        assert_eq!(feed(&mut e, Input::down(H)), vec![Output::Press(F)]);
        assert_eq!(feed(&mut e, Input::up(H)), vec![Output::Release(F)]);
    }

    #[test]
    fn keymap_resolves_the_same_key_in_the_named_keymap() {
        let (config, mut global) = base();
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        // key A = &Keymap(Sub)
        global.assign(A, none, both, any, vec![Action::Keymap(KeymapId(1))]);
        // keymap Sub: key A = X   key B = H
        let mut subk = Keymap::new("Sub", None);
        subk.assign(A, none, both, any, vec![Action::key(X)]);
        subk.assign(B, none, both, any, vec![Action::key(H)]);
        let mut e = engine(config, vec![global, subk]);

        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(X)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(X)]);
        // &Prefix と違い、次のキーは元のキーマップ（Global）で引く
        assert_eq!(feed(&mut e, Input::down(B)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(B)), vec![Output::Release(B)]);
    }

    #[test]
    fn sync_is_output_on_press_except_in_console() {
        let (config, mut global) = base();
        // key A = &Sync B
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::Sync, Action::key(B)],
        );
        let mut e = engine(config, vec![global]);
        e.set_focus(1, "x.exe:Edit", "");
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Sync, Output::Press(B)]
        );
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
        // コンソールでは待たない
        e.set_focus(2, "conhost.exe:ConsoleWindowClass", "");
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
    }

    #[test]
    fn func_is_output_on_press_with_focus_window() {
        use crate::model::Target;
        let (config, mut global) = base();
        // key C-X = &WindowMove(16, 0)
        let f = Func::WindowMove {
            dx: 16,
            dy: 0,
            target: Target::Overlapped,
        };
        global.assign(
            X,
            ModSpec::none().with(BasicMod::Control),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::Func(f)],
        );
        let mut e = engine(config, vec![global]);
        e.set_focus(0x1234, "x.exe:A", "");
        assert_eq!(
            feed(&mut e, Input::down(L_CONTROL)),
            vec![Output::Press(L_CONTROL)]
        );
        assert_eq!(
            feed(&mut e, Input::down(X)),
            vec![Output::Func {
                hwnd: 0x1234,
                func: f
            }]
        );
        // 離しでは何も出ない
        assert_eq!(feed(&mut e, Input::up(X)), vec![]);
    }

    #[test]
    fn ignore_outputs_nothing_and_num_lock_is_a_condition() {
        let (config, mut global) = base();
        let d = LockSpec::assign_default();
        // key A = &Ignore / key NL-B = X / key ~NL-B = H
        global.assign(A, ModSpec::none(), EdgeSpec::Both, d, vec![Action::Ignore]);
        global.assign(
            B,
            ModSpec::none(),
            EdgeSpec::Both,
            d.with(LockMod::NumLock),
            vec![Action::key(X)],
        );
        global.assign(
            B,
            ModSpec::none(),
            EdgeSpec::Both,
            d.without(LockMod::NumLock),
            vec![Action::key(H)],
        );
        let mut e = engine(config, vec![global]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![]);
        assert_eq!(feed(&mut e, Input::down(B)), vec![Output::Press(H)]);
        feed(&mut e, Input::up(B));
        e.set_lock(LockMod::NumLock, true);
        assert_eq!(feed(&mut e, Input::down(B)), vec![Output::Press(X)]);
    }

    #[test]
    fn vk_follows_its_down_up_flags() {
        let (config, mut global) = base();
        let any = LockSpec::any();
        // key A = &VK(RButton) / key B = &VK(D-E-Return)
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            any,
            vec![Action::Vk {
                vk: 0x02,
                extended: false,
                down: true,
                up: true,
            }],
        );
        global.assign(
            B,
            ModSpec::none(),
            EdgeSpec::Both,
            any,
            vec![Action::Vk {
                vk: 0x0d,
                extended: true,
                down: true,
                up: false,
            }],
        );
        let mut e = engine(config, vec![global]);
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Vk {
                vk: 0x02,
                extended: false,
                up: false
            }]
        );
        assert_eq!(
            feed(&mut e, Input::up(A)),
            vec![Output::Vk {
                vk: 0x02,
                extended: false,
                up: true
            }]
        );
        assert_eq!(
            feed(&mut e, Input::down(B)),
            vec![Output::Vk {
                vk: 0x0d,
                extended: true,
                up: false
            }]
        );
        assert_eq!(feed(&mut e, Input::up(B)), vec![]);
    }

    #[test]
    fn keymap_default_actions() {
        let (config, mut global) = base();
        let any = LockSpec::any();
        // keymap KeymapDefault : Global = &Default
        // keymap Global: key A = B / key X = &Prefix(KeymapDefault)
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            any,
            vec![Action::key(B)],
        );
        let kd = KeymapId(1);
        global.assign(
            X,
            ModSpec::none(),
            EdgeSpec::Both,
            any,
            vec![Action::Prefix(kd, true)],
        );
        let mut keymap_default = Keymap::new("KeymapDefault", Some(GLOBAL));
        keymap_default.default_actions = vec![Action::Default];
        let mut e = engine(config, vec![global, keymap_default]);

        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        feed(&mut e, Input::up(A));
        // X の次の 1 キーは KeymapDefault で解決: 親 Global の A = B へ行かず、&Default で素通し
        assert_eq!(feed(&mut e, Input::down(X)), vec![]);
        feed(&mut e, Input::up(X));
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(A)]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn child_keymap_falls_back_to_parent() {
        let (config, mut global) = base();
        // keymap Global: key A = B / key X = &Prefix(Child)
        // keymap Child : Global
        let child = KeymapId(1);
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(B)],
        );
        global.assign(
            X,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::Prefix(child, true)],
        );
        let mut c = Keymap::new("Child", Some(GLOBAL));
        c.add_mod_key(BasicMod::Control, L_CONTROL);
        let mut e = engine(config, vec![global, c]);

        feed(&mut e, Input::down(X));
        feed(&mut e, Input::up(X));
        // Child に A の割付は無く、親 Global の A = B が使われる
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
    }
    #[test]
    fn held_key_is_released_even_if_lock_state_changed() {
        let (config, mut global) = base();
        // key A = B / key IC-A = X
        let d = LockSpec::assign_default();
        global.assign(A, ModSpec::none(), EdgeSpec::Both, d, vec![Action::key(B)]);
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            d.with(LockMod::ImeComp),
            vec![Action::key(X)],
        );
        let mut e = engine(config, vec![global]);

        // H を押したままにして、全キー解放時の後始末で離されないようにする
        assert_eq!(feed(&mut e, Input::down(H)), vec![Output::Press(H)]);
        // 変換中でないときに押して B が出る。離す前に変換中になっても B が離される
        e.set_ime(true, false);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        e.set_ime(true, true);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
        assert_eq!(feed(&mut e, Input::up(H)), vec![Output::Release(H)]);
    }

    #[test]
    fn held_key_is_released_even_if_composition_ended() {
        let (config, mut global) = base();
        // key A = B / key IC-A = X
        let d = LockSpec::assign_default();
        global.assign(A, ModSpec::none(), EdgeSpec::Both, d, vec![Action::key(B)]);
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            d.with(LockMod::ImeComp),
            vec![Action::key(X)],
        );
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(H)), vec![Output::Press(H)]);
        // 変換中に押して X が出る。離す前に変換が終わっても X が離される
        e.set_ime(true, true);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(X)]);
        e.set_ime(true, false);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(X)]);
        assert_eq!(feed(&mut e, Input::up(H)), vec![Output::Release(H)]);
    }

    /// `def subst 左辺 = 置き換え先` を 1 つ作る。
    fn subst(key: Key, mods: ModSpec, edge: EdgeSpec, locks: LockSpec, to: Action) -> Subst {
        let Action::Key {
            key: to_key,
            mods: to_mods,
            locks: to_locks,
            ..
        } = to
        else {
            unreachable!()
        };
        Subst {
            key,
            mods,
            edge,
            locks,
            to_key,
            to_mods,
            to_locks,
        }
    }

    #[test]
    fn subst_replaces_the_key_before_the_keymap() {
        let (mut config, mut global) = base();
        // def subst *A = *B
        // def subst *F = C-*H
        // def subst *X = IC-*Right
        // key A = X / key B = F / key C-H = BackSpace / key IC-Right = A
        let any = LockSpec::any();
        let to = |key, mods, locks| Action::Key {
            key,
            mods,
            edge: EdgeSpec::Both,
            locks,
        };
        config.substs = vec![
            subst(
                A,
                ModSpec::any(),
                EdgeSpec::Both,
                any,
                to(B, ModSpec::any(), any),
            ),
            subst(
                F,
                ModSpec::any(),
                EdgeSpec::Both,
                any,
                to(H, ModSpec::any().with(BasicMod::Control), any),
            ),
            subst(
                X,
                ModSpec::any(),
                EdgeSpec::Both,
                any,
                to(RIGHT, ModSpec::any(), any.with(LockMod::ImeComp)),
            ),
        ];
        let d = LockSpec::assign_default();
        global.assign(A, ModSpec::none(), EdgeSpec::Both, d, vec![Action::key(X)]);
        global.assign(B, ModSpec::none(), EdgeSpec::Both, d, vec![Action::key(F)]);
        global.assign(
            H,
            ModSpec::none().with(BasicMod::Control),
            EdgeSpec::Both,
            d,
            vec![Action::key(BACK_SPACE)],
        );
        global.assign(
            RIGHT,
            ModSpec::none(),
            EdgeSpec::Both,
            d.with(LockMod::ImeComp),
            vec![Action::key(A)],
        );
        let mut e = engine(config, vec![global]);

        // A は B として引かれる（A の割付は見ない）
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(F)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(F)]);
        // 置き換え先で書いた修飾は、押していなくても押している扱いで引く
        assert_eq!(
            feed(&mut e, Input::down(F)),
            vec![Output::Press(BACK_SPACE)]
        );
        assert_eq!(
            feed(&mut e, Input::up(F)),
            vec![Output::Release(BACK_SPACE)]
        );
        // 鍵も同じ。変換中でなくても変換中として引く
        assert_eq!(feed(&mut e, Input::down(X)), vec![Output::Press(A)]);
        assert_eq!(feed(&mut e, Input::up(X)), vec![Output::Release(A)]);
        // 割付が無ければ置き換えた後のキーを出す。dontcare の修飾は入力のまま
        assert_eq!(
            feed(&mut e, Input::down(L_CONTROL)),
            vec![Output::Press(L_CONTROL)]
        );
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
        assert_eq!(
            feed(&mut e, Input::up(L_CONTROL)),
            vec![Output::Release(L_CONTROL)]
        );
    }

    #[test]
    fn subst_is_looked_up_again_on_release() {
        let (mut config, global) = base();
        // def subst C-A = B
        // def subst D-H = F
        let d = LockSpec::assign_default();
        let c = ModSpec::none().with(BasicMod::Control);
        config.substs = vec![
            subst(A, c, EdgeSpec::Both, d, Action::key(B)),
            subst(H, ModSpec::none(), EdgeSpec::Down, d, Action::key(F)),
        ];
        let mut e = engine(config, vec![global]);

        // 左辺の修飾に合わなければ置き換えない
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(A)]);
        // 以下、X を押したままにして「物理キーが全部離れたら全部離す」が効かないようにする。
        // C-A は B（置き換え先は修飾なしなので Control を離して出す）。
        // Control を先に離すと、A の離しは置き換わらず A として引かれ、B は離されない（yamy と同じ）
        assert_eq!(feed(&mut e, Input::down(X)), vec![Output::Press(X)]);
        assert_eq!(
            feed(&mut e, Input::down(L_CONTROL)),
            vec![Output::Press(L_CONTROL)]
        );
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Release(L_CONTROL), Output::Press(B)]
        );
        assert_eq!(feed(&mut e, Input::up(L_CONTROL)), vec![]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![]);
        assert_eq!(
            feed(&mut e, Input::up(X)),
            vec![Output::Release(X), Output::Release(B)]
        );
        // D- の左辺は押しだけ置き換わる。離しは H として引かれ、F は離されない
        assert_eq!(feed(&mut e, Input::down(X)), vec![Output::Press(X)]);
        assert_eq!(feed(&mut e, Input::down(H)), vec![Output::Press(F)]);
        assert_eq!(feed(&mut e, Input::up(H)), vec![]);
        assert_eq!(
            feed(&mut e, Input::up(X)),
            vec![Output::Release(X), Output::Release(F)]
        );
    }

    #[test]
    fn keymap_parent_resolves_in_the_parent_keymap() {
        let (config, mut global) = base();
        let (none, both, any) = (ModSpec::none(), EdgeSpec::Both, LockSpec::any());
        let child = KeymapId(1);
        // keymap Global: key A = B / key X = &Prefix(Child)
        global.assign(A, none, both, any, vec![Action::key(B)]);
        global.assign(X, none, both, any, vec![Action::Prefix(child, true)]);
        // keymap Child : Global: key A = &KeymapParent
        let mut c = Keymap::new("Child", Some(GLOBAL));
        c.assign(A, none, both, any, vec![Action::KeymapParent]);
        let mut e = engine(config, vec![global, c]);

        feed(&mut e, Input::down(X));
        feed(&mut e, Input::up(X));
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn keymap_parent_without_a_parent_passes_the_key_through() {
        let (config, mut global) = base();
        // keymap Global（親は無い）: key A = &KeymapParent
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::KeymapParent],
        );
        let mut e = engine(config, vec![global]);

        // 親が無ければ &Default と同じで、A がそのまま出る
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(A)]);
    }

    #[test]
    fn undefined_is_output_on_press() {
        let (config, mut global) = base();
        // key A = &Undefined
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::Func(Func::Undefined)],
        );
        let mut e = engine(config, vec![global]);
        e.set_focus(0x1234, "x.exe:A", "");
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Func {
                hwnd: 0x1234,
                func: Func::Undefined
            }]
        );
    }

    #[test]
    fn caps_lock_is_a_condition() {
        let (config, mut global) = base();
        // key CL-A = B
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default().with(LockMod::CapsLock),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);
        e.set_lock(LockMod::CapsLock, true);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn scroll_lock_is_a_condition() {
        let (config, mut global) = base();
        // key SL-A = B
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default().with(LockMod::ScrollLock),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);
        e.set_lock(LockMod::ScrollLock, true);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn log_mode_writes_the_key_and_outputs_nothing_else() {
        let (mut config, mut global) = base();
        config.key_names = vec![(A, "A".into()), (L_CONTROL, "LControl".into())];
        // key A = B
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default(),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);
        e.set_log_mode(true);
        let log = |s: &str| vec![Output::Log(s.to_string())];
        assert_eq!(feed(&mut e, Input::down(A)), log("   0x1e   D-A"));
        // 続けて押したのでリピート
        assert_eq!(feed(&mut e, Input::down(A)), log("   0x1e   D-R-A"));
        assert_eq!(feed(&mut e, Input::up(A)), log("   0x1e   U-R-A"));
        // 修飾キー自身の修飾は付かず、押している間のキーに付く
        assert_eq!(
            feed(&mut e, Input::down(L_CONTROL)),
            log("   0x1d   D-LControl")
        );
        assert_eq!(feed(&mut e, Input::down(A)), log("   0x1e   D-C-A"));
        assert_eq!(feed(&mut e, Input::up(A)), log("   0x1e   U-C-A"));
        assert_eq!(
            feed(&mut e, Input::up(L_CONTROL)),
            log("   0x1d   U-LControl")
        );
        // やめれば元どおり
        e.set_log_mode(false);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn touchpad_modifier_is_on_while_a_finger_touches() {
        let (config, mut global) = base();
        let d = LockSpec::assign_default();
        // key T-A = B / key ~T-A = H
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            d.with(LockMod::Touchpad),
            vec![Action::key(B)],
        );
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            d.without(LockMod::Touchpad),
            vec![Action::key(H)],
        );
        let mut e = engine(config, vec![global]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(H)]);
        feed(&mut e, Input::up(A));
        e.set_touch(true);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        feed(&mut e, Input::up(A));
        e.set_touch(false);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(H)]);
    }

    #[test]
    fn touchpad_sticky_lasts_until_all_keys_are_released() {
        let (config, global) = base();
        let mut e = engine(config, vec![global]);
        let sticky = |e: &Engine| e.locks().contains(LockMod::TouchpadSticky);
        e.set_touch(true);
        assert!(sticky(&e));
        feed(&mut e, Input::down(A));
        // 指を離しても、キーを押している間は続く
        e.set_touch(false);
        assert!(!e.locks().contains(LockMod::Touchpad));
        assert!(sticky(&e));
        feed(&mut e, Input::down(B));
        feed(&mut e, Input::up(A));
        assert!(sticky(&e));
        // キーが全部離れたら終わる
        feed(&mut e, Input::up(B));
        assert!(!sticky(&e));
    }

    #[test]
    fn touchpad_sticky_stays_while_the_finger_touches() {
        let (config, global) = base();
        let mut e = engine(config, vec![global]);
        e.set_touch(true);
        feed(&mut e, Input::down(A));
        feed(&mut e, Input::up(A));
        // 触れたままなら、キーが全部離れても続く
        assert!(e.locks().contains(LockMod::TouchpadSticky));
    }

    #[test]
    fn an_undefined_mouse_key_passes_through() {
        let (config, global) = base();
        let mut e = engine(config, vec![global]);
        let button = crate::mouse::key(crate::mouse::L_BUTTON);
        assert_eq!(
            feed(&mut e, Input::down(button)),
            vec![Output::Press(button)]
        );
        assert_eq!(
            feed(&mut e, Input::up(button)),
            vec![Output::Release(button)]
        );
        // キーボードのキーは捨てる
        assert_eq!(feed(&mut e, Input::down(Key::plain(0x7f))), vec![]);
    }

    #[test]
    fn a_mouse_key_is_assigned_like_a_key() {
        let (mut config, mut global) = base();
        let button = crate::mouse::key(crate::mouse::X_BUTTON1);
        config.keys.push(button);
        // key XButton1 = B
        global.assign(
            button,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default(),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);
        assert_eq!(feed(&mut e, Input::down(button)), vec![Output::Press(B)]);
    }

    #[test]
    fn log_mode_passes_a_mouse_key_through() {
        let (config, global) = base();
        let mut e = engine(config, vec![global]);
        e.set_log_mode(true);
        let button = crate::mouse::key(crate::mouse::L_BUTTON);
        assert_eq!(
            feed(&mut e, Input::down(button)),
            vec![Output::Log("E1-0x01 ".to_string()), Output::Press(button)]
        );
    }

    #[test]
    fn log_mode_writes_only_the_scan_code_of_an_undefined_key() {
        let (config, global) = base();
        let mut e = engine(config, vec![global]);
        e.set_log_mode(true);
        assert_eq!(
            feed(&mut e, Input::down(Key::plain(0x7f))),
            vec![Output::Log("   0x7f ".to_string())]
        );
    }

    #[test]
    fn kana_lock_is_a_condition() {
        let (config, mut global) = base();
        // key KL-A = B
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default().with(LockMod::KanaLock),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);
        e.set_lock(LockMod::KanaLock, true);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn lock_condition_is_not_met_while_the_lock_is_off() {
        let (config, mut global) = base();
        // key CL-A = B
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default().with(LockMod::CapsLock),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
    }

    #[test]
    fn keymap_that_refers_to_itself_stops_at_the_recursion_limit() {
        // keymap Global = &Keymap(Global)
        let (config, mut global) = base();
        global.default_actions = vec![Action::Keymap(GLOBAL)];
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(A)), vec![]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![]);
    }

    // ---- M0-〜M9-（mayu 内部だけのモディファイヤ） -----------------------------

    /// `key M0-A = B` を足す。
    fn assign_mod0_a_to_b(global: &mut Keymap) {
        global.assign(
            A,
            ModSpec::none().with(BasicMod::Mod0),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(B)],
        );
    }

    #[test]
    fn mod0_selects_the_assignment() {
        // mod mod0 = !X / key M0-A = B
        let (config, mut global) = base();
        global.add_mod_key_as(BasicMod::Mod0, X, ModMode::True);
        assign_mod0_a_to_b(&mut global);
        let mut e = engine(config, vec![global]);

        feed(&mut e, Input::down(X));
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
    }

    #[test]
    fn mod0_assignment_is_not_used_without_mod0() {
        // mod mod0 = !X / key M0-A = B
        let (config, mut global) = base();
        global.add_mod_key_as(BasicMod::Mod0, X, ModMode::True);
        assign_mod0_a_to_b(&mut global);
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
    }

    #[test]
    fn mod0_is_no_longer_pressed_after_its_key_is_released() {
        // mod mod0 = !X / key M0-A = B
        let (config, mut global) = base();
        global.add_mod_key_as(BasicMod::Mod0, X, ModMode::True);
        assign_mod0_a_to_b(&mut global);
        let mut e = engine(config, vec![global]);

        feed(&mut e, Input::down(X));
        feed(&mut e, Input::up(X));
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
    }

    #[test]
    fn true_mod0_key_outputs_nothing_by_itself() {
        // mod mod0 = !X
        let (config, mut global) = base();
        global.add_mod_key_as(BasicMod::Mod0, X, ModMode::True);
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(X)), vec![]);
        assert_eq!(feed(&mut e, Input::up(X)), vec![]);
    }

    #[test]
    fn one_shot_mod0_key_alone_acts_as_the_key_on_release() {
        // mod mod0 = !!X
        let (config, mut global) = base();
        global.add_one_shot_mod_key(BasicMod::Mod0, X);
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(X)), vec![]);
        assert_eq!(
            feed(&mut e, Input::up(X)),
            vec![Output::Press(X), Output::Release(X)]
        );
    }

    #[test]
    fn one_shot_mod0_key_with_another_key_acts_as_mod0() {
        // mod mod0 = !!X / key M0-A = B
        let (config, mut global) = base();
        global.add_one_shot_mod_key(BasicMod::Mod0, X);
        assign_mod0_a_to_b(&mut global);
        let mut e = engine(config, vec![global]);

        feed(&mut e, Input::down(X));
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
        assert_eq!(feed(&mut e, Input::up(X)), vec![]);
    }

    #[test]
    fn plain_mod0_key_is_also_sent_as_the_key() {
        // mod mod0 = X / key M0-A = B
        let (config, mut global) = base();
        global.add_mod_key(BasicMod::Mod0, X);
        assign_mod0_a_to_b(&mut global);
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(X)), vec![Output::Press(X)]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn assignment_that_does_not_care_about_mod0_is_used_while_mod0_is_pressed() {
        // mod mod0 = !X / key A = B（M0- を書かない割付は、M0 を問わない）
        let (config, mut global) = base();
        global.add_mod_key_as(BasicMod::Mod0, X, ModMode::True);
        global.assign(
            A,
            ModSpec::none().dontcare(BasicMod::Mod0),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);

        feed(&mut e, Input::down(X));
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn assignment_that_requires_mod0_released_is_not_used_while_mod0_is_pressed() {
        // mod mod0 = !X / key ~M0-A = B
        let (config, mut global) = base();
        global.add_mod_key_as(BasicMod::Mod0, X, ModMode::True);
        global.assign(
            A,
            ModSpec::none().without(BasicMod::Mod0),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key(B)],
        );
        let mut e = engine(config, vec![global]);

        feed(&mut e, Input::down(X));
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
    }

    #[test]
    fn mod9_is_told_apart_from_mod0() {
        // mod mod9 = !X / key M0-A = B
        let (config, mut global) = base();
        global.add_mod_key_as(BasicMod::Mod9, X, ModMode::True);
        assign_mod0_a_to_b(&mut global);
        let mut e = engine(config, vec![global]);

        feed(&mut e, Input::down(X));
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
    }

    #[test]
    fn mod_of_a_window_keymap_works_in_that_window() {
        // keymap Global: key M0-A = B
        // window W /w\.exe/ : Global: mod mod0 = !X
        let (config, mut global) = base();
        assign_mod0_a_to_b(&mut global);
        let mut w = Keymap::new("W", Some(GLOBAL));
        w.window = Some(WindowMatch::new("w\\.exe", None, WindowOp::And).unwrap());
        w.add_mod_key(BasicMod::Control, L_CONTROL);
        w.add_mod_key(BasicMod::Control, R_CONTROL);
        w.add_mod_key_as(BasicMod::Mod0, X, ModMode::True);
        let mut e = engine(config, vec![global, w]);

        e.set_focus(1, "w.exe:Edit", "");

        // W の窓では X が M0 で、親 Global の M0-A が当たる
        assert_eq!(feed(&mut e, Input::down(X)), vec![]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
    }

    #[test]
    fn mod_of_a_window_keymap_does_not_work_in_other_windows() {
        // keymap Global: key M0-A = B
        // window W /w\.exe/ : Global: mod mod0 = !X
        let (config, mut global) = base();
        assign_mod0_a_to_b(&mut global);
        let mut w = Keymap::new("W", Some(GLOBAL));
        w.window = Some(WindowMatch::new("w\\.exe", None, WindowOp::And).unwrap());
        w.add_mod_key(BasicMod::Control, L_CONTROL);
        w.add_mod_key(BasicMod::Control, R_CONTROL);
        w.add_mod_key_as(BasicMod::Mod0, X, ModMode::True);
        let mut e = engine(config, vec![global, w]);

        // W に一致しない窓では X はただのキーで、M0-A は当たらない
        assert_eq!(feed(&mut e, Input::down(X)), vec![Output::Press(X)]);
        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(A)]);
    }

    #[test]
    fn mod0_is_not_sent_with_an_output_key() {
        // mod mod0 = !X / key A = M0-B（M0 は Windows に送らない）
        let (config, mut global) = base();
        global.add_mod_key_as(BasicMod::Mod0, X, ModMode::True);
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key_with(B, ModSpec::none().with(BasicMod::Mod0))],
        );
        let mut e = engine(config, vec![global]);

        assert_eq!(feed(&mut e, Input::down(A)), vec![Output::Press(B)]);
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
    }

    #[test]
    fn output_key_presses_its_modifier_and_restores_it() {
        // key A = C-B
        let (config, mut global) = base();
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![Action::key_with(B, ModSpec::none().with(BasicMod::Control))],
        );
        let mut e = engine(config, vec![global]);

        // Control を押してから B を押す
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Press(L_CONTROL), Output::Press(B)]
        );
        // B を離し、押した Control を戻す
        assert_eq!(
            feed(&mut e, Input::up(A)),
            vec![Output::Release(B), Output::Release(L_CONTROL)]
        );
    }

    #[test]
    fn d_and_u_on_output_keys_press_and_release_separately() {
        // key A = D-B H U-B
        let (config, mut global) = base();
        let edge_key = |key, edge| Action::Key {
            key,
            mods: ModSpec::none(),
            edge,
            locks: LockSpec::any(),
        };
        global.assign(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::any(),
            vec![
                edge_key(B, EdgeSpec::Down),
                Action::key(H),
                edge_key(B, EdgeSpec::Up),
            ],
        );
        let mut e = engine(config, vec![global]);

        // D-B は押すだけ。U-B は A を離すまで出ない
        assert_eq!(
            feed(&mut e, Input::down(A)),
            vec![Output::Press(B), Output::Press(H), Output::Release(H)]
        );
        assert_eq!(feed(&mut e, Input::up(A)), vec![Output::Release(B)]);
    }
}
