//! `&DescribeBindings` の書き出し（yamy の `Keymap::describe` と各 `operator<<`）。
//!
//! 窓に一致しているキーマップを順に、親までたどって、`.mayu` に近い形の行にする。
//! - キーマップの行: `keymap 名 : 親 = 既定動作` / `window 名 /クラス/ …`
//! - 最初のキーマップだけ、修飾キーの行: ` mod Shift\t= LShift RShift `
//! - 割付の行: ` key C-A\t= 動作列`（キー名、修飾の順に並べる）。前のキーマップで出した組は出さない
//! - `event` の行: ` event prefixed\t= 動作列`
//!
//! 動作列は 1 つずつ後ろに空白を付けて並べる。引数のある関数は `&名前(引数, …) ` と後ろに空白が付くので、
//! 空白が 2 つ続く（yamy と同じ）。動作列の文字列は読み込み時に作る（[`seq_text`]。`$keyseq名` は
//! 展開すると分からなくなるため）。

use std::collections::HashSet;

use crate::model::{
    Action, BasicMod, Config, DialogKind, Edge, EdgeSpec, EventKind, Func, Gravity, Key, KeymapId,
    LockMod, LockSpec, LockState, ModMode, ModSpec, MonitorFrom, MouseHookType, ScanPrefix,
    ShowCommand, StrArg, Target, ToWindow, Toggle, WindowOp,
};

/// yamy の `Modifier::Type` の並び（ビットの位置）。
mod bit {
    pub const SHIFT: u32 = 0;
    pub const UP: u32 = 4;
    pub const DOWN: u32 = 5;
    pub const REPEAT: u32 = 6;
    pub const IME_LOCK: u32 = 7;
    pub const MAXIMIZED: u32 = 13;
    pub const MINIMIZED: u32 = 14;
    pub const MDI_MAXIMIZED: u32 = 15;
    pub const MDI_MINIMIZED: u32 = 16;
    pub const TOUCHPAD: u32 = 17;
    pub const TOUCHPAD_STICKY: u32 = 18;
    pub const MOD0: u32 = 19;
    pub const LOCK0: u32 = 29;
}

/// 基本修飾の yamy のビット。
fn basic_bit(m: BasicMod) -> u32 {
    match m {
        BasicMod::Shift => bit::SHIFT,
        BasicMod::Alt => 1,
        BasicMod::Control => 2,
        BasicMod::Windows => 3,
        m => bit::MOD0 + (m.index() - BasicMod::Mod0.index()) as u32,
    }
}

/// 鍵の yamy のビット。
fn lock_bit(m: LockMod) -> u32 {
    match m {
        LockMod::Repeat => bit::REPEAT,
        LockMod::Maximized => bit::MAXIMIZED,
        LockMod::Minimized => bit::MINIMIZED,
        LockMod::MdiMaximized => bit::MDI_MAXIMIZED,
        LockMod::MdiMinimized => bit::MDI_MINIMIZED,
        LockMod::Touchpad => bit::TOUCHPAD,
        LockMod::TouchpadSticky => bit::TOUCHPAD_STICKY,
        m if m.index() < LockMod::Lock0.index() => bit::IME_LOCK + m.index() as u32,
        m => bit::LOCK0 + (m.index() - LockMod::Lock0.index()) as u32,
    }
}

/// yamy の `Modifier`（押されている、問わない）。比べるのと並べるのに使う。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct YamyMod {
    pressed: u64,
    dontcare: u64,
}

impl YamyMod {
    /// 割付の左辺・出力キーの修飾から。
    fn of(mods: ModSpec, edge: EdgeSpec, locks: LockSpec) -> YamyMod {
        let mut m = YamyMod {
            pressed: 0,
            dontcare: 0,
        };
        for b in BasicMod::ALL {
            if mods.is_dontcare(b) {
                m.dontcare |= 1 << basic_bit(b);
            } else if mods.is_pressed(b) {
                m.pressed |= 1 << basic_bit(b);
            }
        }
        match edge {
            EdgeSpec::Both => m.dontcare |= (1 << bit::UP) | (1 << bit::DOWN),
            EdgeSpec::Down => {
                m.pressed |= 1 << bit::DOWN;
                m.dontcare |= 1 << bit::UP;
            }
            EdgeSpec::Up => {
                m.pressed |= 1 << bit::UP;
                m.dontcare |= 1 << bit::DOWN;
            }
        }
        for l in LockMod::ALL {
            if locks.is_dontcare(l) {
                m.dontcare |= 1 << lock_bit(l);
            } else if locks.is_on(l) {
                m.pressed |= 1 << lock_bit(l);
            }
        }
        m
    }

    /// 入力されたキーの修飾（yamy の `getCurrentModifiers`）。押し・離しと鍵は問う。
    fn of_input(mods: ModSpec, edge: Edge, locks: LockState) -> YamyMod {
        let mut m = YamyMod {
            pressed: 0,
            dontcare: 0,
        };
        for b in BasicMod::ALL {
            if mods.is_dontcare(b) {
                m.dontcare |= 1 << basic_bit(b);
            } else if mods.is_pressed(b) {
                m.pressed |= 1 << basic_bit(b);
            }
        }
        m.pressed |= match edge {
            Edge::Down => 1 << bit::DOWN,
            Edge::Up => 1 << bit::UP,
        };
        for l in LockMod::ALL {
            if locks.contains(l) {
                m.pressed |= 1 << lock_bit(l);
            }
        }
        m
    }

    /// `event` の修飾（全部問わない）。
    fn event() -> YamyMod {
        YamyMod {
            pressed: 0,
            dontcare: u64::MAX,
        }
    }

    /// 押されていて問う修飾を、yamy の順に並べる。
    fn text(self) -> String {
        const MODS: [(u32, &str); 40] = [
            (bit::UP, "U-"),
            (bit::DOWN, "D-"),
            (0, "S-"),
            (1, "A-"),
            (2, "C-"),
            (3, "W-"),
            (bit::REPEAT, "R-"),
            (7, "IL-"),
            (8, "IC-"),
            (8, "I-"),
            (9, "NL-"),
            (10, "CL-"),
            (11, "SL-"),
            (12, "KL-"),
            (13, "MAX-"),
            (14, "MIN-"),
            (15, "MMAX-"),
            (16, "MMIN-"),
            (17, "T-"),
            (18, "TS-"),
            (19, "M0-"),
            (20, "M1-"),
            (21, "M2-"),
            (22, "M3-"),
            (23, "M4-"),
            (24, "M5-"),
            (25, "M6-"),
            (26, "M7-"),
            (27, "M8-"),
            (28, "M9-"),
            (29, "L0-"),
            (30, "L1-"),
            (31, "L2-"),
            (32, "L3-"),
            (33, "L4-"),
            (34, "L5-"),
            (35, "L6-"),
            (36, "L7-"),
            (37, "L8-"),
            (38, "L9-"),
        ];
        MODS.iter()
            .filter(|(b, _)| self.dontcare & (1 << b) == 0 && self.pressed & (1 << b) != 0)
            .map(|(_, s)| *s)
            .collect()
    }
}

/// キーのスキャンコードの並び（yamy の `outputToLog` の前半）。
pub fn scan_codes_text(key: Key) -> String {
    key.codes()
        .iter()
        .map(|sc| {
            let prefix = match sc.prefix {
                ScanPrefix::E0 => "E0-",
                ScanPrefix::E1 => "E1-",
                ScanPrefix::None => "   ",
            };
            format!("{prefix}0x{:02x} ", sc.code)
        })
        .collect()
}

/// 入力されたキーの 1 行（yamy の `outputToLog`）。スキャンコードと、そのときの修飾を付けたキー名。
pub fn input_text(key: Key, name: &str, mods: ModSpec, edge: Edge, locks: LockState) -> String {
    format!(
        "{}  {}{name}",
        scan_codes_text(key),
        YamyMod::of_input(mods, edge, locks).text()
    )
}

/// 修飾付きのキー（`C-A` など）。
pub fn modified_key_text(name: &str, mods: ModSpec, edge: EdgeSpec, locks: LockSpec) -> String {
    format!("{}{name}", YamyMod::of(mods, edge, locks).text())
}

/// 文字列の引数。`$名前` はそのまま書く。
fn str_arg(a: &StrArg) -> String {
    match a {
        StrArg::Literal(s) => quoted(s),
        StrArg::Clipboard => "$Clipboard".to_string(),
        StrArg::WindowClassName => "$WindowClassName".to_string(),
        StrArg::WindowTitleName => "$WindowTitleName".to_string(),
    }
}

/// 文字列の引数（yamy の `tstringq`）。`"` で囲み、制御文字などを `\` で書く。
pub fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\u{7}' => out.push_str("\\a"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{b}' => out.push_str("\\v"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => out.push_str(&format!("\\x{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn target(t: Target) -> &'static str {
    match t {
        Target::Overlapped => "overlapped",
        Target::Mdi => "mdi",
    }
}

fn gravity(g: Gravity) -> &'static str {
    match g {
        Gravity::Center => "C",
        Gravity::North => "N",
        Gravity::East => "E",
        Gravity::West => "W",
        Gravity::South => "S",
        Gravity::NorthWest => "NW",
        Gravity::NorthEast => "NE",
        Gravity::SouthWest => "SW",
        Gravity::SouthEast => "SE",
    }
}

/// yamy と同じく、名前のある宛先は名前で、それ以外は数で書く。
fn to_window(t: ToWindow) -> String {
    match t {
        ToWindow::Overlapped => "toOverlappedWindow".to_string(),
        ToWindow::Main => "toMainWindow".to_string(),
        ToWindow::Itself => "toItself".to_string(),
        ToWindow::Parent => "toParentWindow".to_string(),
        ToWindow::Ancestor(n) => n.to_string(),
    }
}

/// yamy の `g_toggleType` で、それぞれ最初に並ぶ名前。
fn toggle(t: Toggle) -> &'static str {
    match t {
        Toggle::Toggle => "toggle",
        Toggle::Off => "off",
        Toggle::On => "on",
    }
}

fn show(s: ShowCommand) -> &'static str {
    match s {
        ShowCommand::Hide => "hide",
        ShowCommand::Maximize => "maximize",
        ShowCommand::Minimize => "minimize",
        ShowCommand::Restore => "restore",
        ShowCommand::Show => "show",
        ShowCommand::ShowDefault => "showDefault",
        ShowCommand::ShowMaximized => "showMaximized",
        ShowCommand::ShowMinimized => "showMinimized",
        ShowCommand::ShowMinNoActive => "showMinNoActive",
        ShowCommand::ShowNA => "showNA",
        ShowCommand::ShowNoActivate => "showNoActivate",
        ShowCommand::ShowNormal => "showNormal",
    }
}

/// 引数のある関数（yamy の makefunc が作る `output`。後ろに空白が付く）。
fn func(name: &str, args: &[String]) -> String {
    format!("&{name}({}) ", args.join(", "))
}

/// `&VK` の引数（yamy の `operator<<(VKey)`）。
fn vkey(vk: u8, extended: bool, down: bool, up: bool) -> String {
    let mut s = String::new();
    if extended {
        s.push_str("E-");
    }
    // 押し・離しの両方（指定なし）は yamy では印が無い
    if up && !down {
        s.push_str("U-");
    }
    if down && !up {
        s.push_str("D-");
    }
    match crate::config::vkeys::VKEYS.iter().find(|(_, c)| *c == vk) {
        Some((name, _)) => s.push_str(name),
        None => s.push_str(&format!("0x{vk:x}")),
    }
    s
}

/// 窓の関数（yamy の `&WindowClingToLeft` 等は読み込み時に別に作る）。
fn func_text(f: Func) -> String {
    let t = |x: Target| target(x).to_string();
    match f {
        Func::WindowRaise(x) => func("WindowRaise", &[t(x)]),
        Func::WindowLower(x) => func("WindowLower", &[t(x)]),
        Func::WindowMinimize(x) => func("WindowMinimize", &[t(x)]),
        Func::WindowMaximize(x) => func("WindowMaximize", &[t(x)]),
        Func::WindowHMaximize(x) => func("WindowHMaximize", &[t(x)]),
        Func::WindowVMaximize(x) => func("WindowVMaximize", &[t(x)]),
        Func::WindowMove { dx, dy, target: x } => {
            func("WindowMove", &[dx.to_string(), dy.to_string(), t(x)])
        }
        Func::WindowMoveTo {
            gravity: g,
            dx,
            dy,
            target: x,
        } => func(
            "WindowMoveTo",
            &[gravity(g).to_string(), dx.to_string(), dy.to_string(), t(x)],
        ),
        Func::WindowMoveVisibly(x) => func("WindowMoveVisibly", &[t(x)]),
        Func::WindowClose(x) => func("WindowClose", &[t(x)]),
        Func::WindowToggleTopMost => "&WindowToggleTopMost".to_string(),
        Func::WindowSetAlpha(n) => func("WindowSetAlpha", &[n.to_string()]),
        Func::WindowRedraw => "&WindowRedraw".to_string(),
        Func::Recenter => "&Recenter".to_string(),
        Func::SetImeStatus(x) => func("SetImeStatus", &[toggle(x).to_string()]),
        Func::WindowIdentify => "&WindowIdentify".to_string(),
        Func::WindowMonitor {
            monitor,
            adjust_pos,
            adjust_size,
        } => func(
            "WindowMonitor",
            &[
                monitor.to_string(),
                adjust_pos.to_string(),
                adjust_size.to_string(),
            ],
        ),
        Func::WindowMonitorTo {
            from,
            monitor,
            adjust_pos,
            adjust_size,
        } => func(
            "WindowMonitorTo",
            &[
                match from {
                    MonitorFrom::Primary => "primary",
                    MonitorFrom::Current => "current",
                }
                .to_string(),
                monitor.to_string(),
                adjust_pos.to_string(),
                adjust_size.to_string(),
            ],
        ),
        Func::WindowResizeTo {
            width,
            height,
            target: x,
        } => func(
            "WindowResizeTo",
            &[width.to_string(), height.to_string(), t(x)],
        ),
        Func::MouseMove { dx, dy } => func("MouseMove", &[dx.to_string(), dy.to_string()]),
        Func::MouseWheel(d) => func("MouseWheel", &[d.to_string()]),
        Func::MouseHook { kind, param } => {
            let kind = match kind {
                MouseHookType::None => "None",
                MouseHookType::Wheel => "Wheel",
                MouseHookType::WindowMove => "WindowMove",
            };
            func("MouseHook", &[kind.to_string(), param.to_string()])
        }
        Func::Undefined => "&Undefined".to_string(),
        Func::PostMessage {
            to,
            message,
            wparam,
            lparam,
        } => func(
            "PostMessage",
            &[
                to_window(to),
                message.to_string(),
                wparam.to_string(),
                lparam.to_string(),
            ],
        ),
        Func::ClipboardUpcaseWord => "&ClipboardUpcaseWord".to_string(),
        Func::ClipboardDowncaseWord => "&ClipboardDowncaseWord".to_string(),
    }
}

/// `&WindowClingToLeft` 等（newmayu は `&WindowMoveTo` として持つので、読み込み時に名前で作る）。
pub fn cling_text(name: &str, t: Target) -> String {
    func(name, &[target(t).to_string()])
}

/// `&Repeat(動作列, 上限)`。動作列は `$名`（`( … )` なら `$`。yamy の無名の keyseq）。
///
/// yamy は動作列の引数をメモリの番地で出すが、実装の都合が漏れたものと想定し、名前で出すようにした。
pub fn repeat_text(seq: &str, max: i32) -> String {
    func("Repeat", &[seq.to_string(), max.to_string()])
}

/// `&EmacsEditKillLinePred(動作列1, 動作列2)`。
pub fn kill_line_pred_text(seq1: &str, seq2: &str) -> String {
    func(
        "EmacsEditKillLinePred",
        &[seq1.to_string(), seq2.to_string()],
    )
}

/// 1 つの動作（yamy の `Action::output`）。`$keyseq名` と、名前の分からない関数（`&Repeat` など）は
/// 読み込み時に別に作る。
pub fn action_text(
    a: &Action,
    key_name: &dyn Fn(crate::model::Key) -> String,
    keymap_name: &dyn Fn(KeymapId) -> String,
) -> String {
    match a {
        Action::Key {
            key,
            mods,
            edge,
            locks,
        } => modified_key_text(&key_name(*key), *mods, *edge, *locks),
        Action::Prefix(k, ignore) => func("Prefix", &[keymap_name(*k), ignore.to_string()]),
        Action::Keymap(k) => func("Keymap", &[keymap_name(*k)]),
        Action::Default => "&Default".to_string(),
        Action::KeymapParent => "&KeymapParent".to_string(),
        Action::OtherWindowClass => "&OtherWindowClass".to_string(),
        Action::KeymapWindow => "&KeymapWindow".to_string(),
        Action::Func(f) => func_text(*f),
        Action::Ignore => "&Ignore".to_string(),
        Action::Vk {
            vk,
            extended,
            down,
            up,
        } => func("VK", &[vkey(*vk, *extended, *down, *up)]),
        Action::Variable { mag, inc } => func("Variable", &[mag.to_string(), inc.to_string()]),
        // 動作列の引数は読み込み時に作る。ここに来るのは読み込みを通らない（テストで組んだ）もの
        Action::Repeat { max, .. } => repeat_text("$", *max),
        Action::EmacsEditKillLineFunc => "&EmacsEditKillLineFunc".to_string(),
        Action::EmacsEditKillLinePred { .. } => kill_line_pred_text("$", "$"),
        Action::Sync => "&Sync".to_string(),
        // yamy は関数の前に修飾を書く（`ActionFunction::output`）
        Action::Modified { mods, edge, action } => modified_key_text(
            &action_text(action, key_name, keymap_name),
            *mods,
            *edge,
            LockSpec::any(),
        ),
        Action::KeymapPrevPrefix(n) => func("KeymapPrevPrefix", &[n.to_string()]),
        Action::CancelPrefix => "&CancelPrefix".to_string(),
        Action::Toggle(lock, x) => func(
            "Toggle",
            &[
                format!("lock{}", lock.index() - LockMod::Lock0.index()),
                toggle(*x).to_string(),
            ],
        ),
        Action::Wait(ms) => func("Wait", &[ms.to_string()]),
        Action::ClipboardCopy(text) => func("ClipboardCopy", &[str_arg(text)]),
        Action::SetImeString(text) => func("SetImeString", &[str_arg(text)]),
        // yamy は正規表現を `/` で囲まずに書く
        Action::SetForegroundWindow(m) => func(
            "SetForegroundWindow",
            &[
                m.class_src().to_string(),
                match m.op() {
                    WindowOp::And => "&&",
                    WindowOp::Or => "||",
                }
                .to_string(),
                m.title_src().to_string(),
            ],
        ),
        Action::HelpMessage(text) => {
            let (title, body) = match text {
                Some(t) => (str_arg(&t.title), str_arg(&t.body)),
                None => (quoted(""), quoted("")),
            };
            func("HelpMessage", &[title, body])
        }
        Action::HelpVariable(title) => func("HelpVariable", &[str_arg(title)]),
        Action::ShellExecute(s) => func(
            "ShellExecute",
            &[
                str_arg(&s.operation),
                str_arg(&s.file),
                str_arg(&s.parameters),
                str_arg(&s.directory),
                show(s.show).to_string(),
            ],
        ),
        Action::MayuDialog(kind, s) => {
            let kind = match kind {
                DialogKind::Investigate => "investigate",
                DialogKind::Log => "log",
            };
            func("MayuDialog", &[kind.to_string(), show(*s).to_string()])
        }
        Action::LogClear => "&LogClear".to_string(),
        Action::InvestigateCommand => "&InvestigateCommand".to_string(),
        Action::LoadSetting(name) => func("LoadSetting", &[str_arg(name)]),
        Action::DescribeBindings => "&DescribeBindings".to_string(),
        Action::EditNextModifier(mods, locks) => func(
            "EditNextModifier",
            &[YamyMod::of(*mods, EdgeSpec::Both, *locks).text()],
        ),
    }
}

/// 動作列（yamy の `operator<<(KeySeq)`）。1 つずつ後ろに空白を付ける。
pub fn seq_text(items: &[String]) -> String {
    items.iter().map(|s| format!("{s} ")).collect()
}

fn event_name(kind: EventKind) -> &'static str {
    match kind {
        EventKind::Prefixed => "prefixed",
        EventKind::BeforeKeyDown => "before-key-down",
        EventKind::AfterKeyUp => "after-key-up",
    }
}

fn mod_type_name(m: BasicMod) -> &'static str {
    match m {
        BasicMod::Shift => "Shift",
        BasicMod::Alt => "Alt",
        BasicMod::Control => "Control",
        BasicMod::Windows => "Windows",
        BasicMod::Mod0 => "Mod0",
        BasicMod::Mod1 => "Mod1",
        BasicMod::Mod2 => "Mod2",
        BasicMod::Mod3 => "Mod3",
        BasicMod::Mod4 => "Mod4",
        BasicMod::Mod5 => "Mod5",
        BasicMod::Mod6 => "Mod6",
        BasicMod::Mod7 => "Mod7",
        BasicMod::Mod8 => "Mod8",
        BasicMod::Mod9 => "Mod9",
    }
}

/// 割付・event を照合する組（yamy の `ModifiedKey`。キーは物理キー（スキャンコードの列）で持つ）。
#[derive(Clone, PartialEq, Eq, Hash)]
enum Bound {
    Key(crate::model::Key, YamyMod),
    Event(EventKind),
}

/// いま窓に一致しているキーマップ `focus` の割付を行にする（yamy の `Engine::describeBindings`）。
pub fn describe(config: &Config, focus: &[KeymapId]) -> Vec<String> {
    let mut d = Describer {
        config,
        lines: Vec::new(),
        keymaps: HashSet::new(),
        bound: HashSet::new(),
        with_mods: true,
    };
    for &k in focus {
        d.keymap(k);
    }
    d.lines.push(String::new());
    d.lines
}

struct Describer<'a> {
    config: &'a Config,
    lines: Vec<String>,
    /// 出したキーマップ。
    keymaps: HashSet<usize>,
    /// 出した割付。
    bound: HashSet<Bound>,
    /// 修飾キーの行を出すか（最初のキーマップだけ）。
    with_mods: bool,
}

impl Describer<'_> {
    fn key_name(&self, key: crate::model::Key) -> String {
        self.config.key_name(key)
    }

    fn keymap(&mut self, id: KeymapId) {
        if !self.keymaps.insert(id.0) {
            return;
        }
        let km = &self.config.keymaps[id.0];
        let mut head = match &km.window {
            None => format!("keymap {}", km.name),
            Some(w) => match w.op() {
                WindowOp::And if w.title_src() == ".*" => {
                    format!("window {} /{}/", km.name, w.class_src())
                }
                WindowOp::And => format!(
                    "window {} ( /{}/ && /{}/ )",
                    km.name,
                    w.class_src(),
                    w.title_src()
                ),
                WindowOp::Or => format!(
                    "window {} ( /{}/ || /{}/ )",
                    km.name,
                    w.class_src(),
                    w.title_src()
                ),
            },
        };
        if let Some(p) = km.parent {
            head.push_str(&format!(" : {}", self.config.keymaps[p.0].name));
        }
        head.push_str(&format!(" = {}", km.default_text));
        self.lines.push(head);

        if self.with_mods {
            for m in BasicMod::ALL {
                let keys = &km.mod_keys[m.index()];
                if keys.is_empty() {
                    continue;
                }
                let mut line = format!(" mod {}\t= ", mod_type_name(m));
                for k in keys {
                    line.push_str(match km.mod_mode(m, *k) {
                        ModMode::Normal => "",
                        ModMode::True => "!",
                        ModMode::OneShot => "!!",
                        ModMode::OneShotRepeatable => "!!!",
                    });
                    line.push_str(&self.key_name(*k));
                    line.push(' ');
                }
                self.lines.push(line);
            }
            self.with_mods = false;
        }

        // キー名（大文字小文字を区別しない）、修飾の順（yamy の `ModifiedKey::operator<`）
        let mut items: Vec<(String, YamyMod, Bound, String)> = Vec::new();
        for a in &km.assignments {
            let m = YamyMod::of(a.mods, a.edge, a.locks);
            let name = self.key_name(a.key);
            let line = format!(
                " key {}\t= {}",
                modified_key_text(&name, a.mods, a.edge, a.locks),
                a.text
            );
            items.push((name, m, Bound::Key(a.key, m), line));
        }
        for kind in EventKind::ALL {
            if km.event(kind).is_some() {
                let name = event_name(kind);
                let line = format!(" event {name}\t= {}", km.event_texts[kind.index()]);
                items.push((name.to_string(), YamyMod::event(), Bound::Event(kind), line));
            }
        }
        items.sort_by(|a, b| {
            a.0.to_lowercase()
                .cmp(&b.0.to_lowercase())
                .then(a.1.cmp(&b.1))
        });
        for (_, _, bound, line) in items {
            if self.bound.insert(bound) {
                self.lines.push(line);
            }
        }
        self.lines.push(String::new());

        if let Some(p) = km.parent {
            self.keymap(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        ForegroundMatch, HelpText, Key, Keymap, ScanCode, ShellExecute, WindowMatch,
    };

    const A: Key = Key::plain(0x1e);
    const B: Key = Key::plain(0x30);

    fn names(k: Key) -> String {
        if k == A { "A" } else { "B" }.to_string()
    }

    fn kmn(_: KeymapId) -> String {
        "Sub".to_string()
    }

    fn t(a: &Action) -> String {
        action_text(a, &names, &kmn)
    }

    #[test]
    fn modifiers_follow_yamy_order() {
        let mods = ModSpec::none()
            .with(BasicMod::Control)
            .with(BasicMod::Shift)
            .with(BasicMod::Mod1);
        assert_eq!(
            modified_key_text("A", mods, EdgeSpec::Down, LockSpec::any()),
            "D-S-C-M1-A"
        );
        // IC- は yamy と同じく IC-I- と 2 回出る
        assert_eq!(
            modified_key_text(
                "A",
                ModSpec::none(),
                EdgeSpec::Both,
                LockSpec::any()
                    .with(LockMod::ImeComp)
                    .with(LockMod::ImeLock)
            ),
            "IL-IC-I-A"
        );
        assert_eq!(
            modified_key_text(
                "A",
                ModSpec::none(),
                EdgeSpec::Both,
                LockSpec::any()
                    .with(LockMod::MdiMinimized)
                    .with(LockMod::MdiMaximized)
                    .with(LockMod::Minimized)
                    .with(LockMod::Maximized)
                    .with(LockMod::Repeat)
            ),
            "R-MAX-MIN-MMAX-MMIN-A"
        );
        // 問わない修飾は出ない
        assert_eq!(
            modified_key_text("A", ModSpec::any(), EdgeSpec::Both, LockSpec::any()),
            "A"
        );
    }

    #[test]
    fn touchpad_modifiers_are_written_after_mmin_and_before_m0() {
        // key MMIN-T-TS-M0-A（yamy の operator<<(Modifier) の順）
        assert_eq!(
            modified_key_text(
                "A",
                ModSpec::none().with(BasicMod::Mod0),
                EdgeSpec::Both,
                LockSpec::any()
                    .with(LockMod::MdiMinimized)
                    .with(LockMod::Touchpad)
                    .with(LockMod::TouchpadSticky)
            ),
            "MMIN-T-TS-M0-A"
        );
    }

    #[test]
    fn released_touchpad_modifier_is_not_written() {
        // key ~T-A: 「押されていない」は、ほかの修飾と同じく出ない
        assert_eq!(
            modified_key_text(
                "A",
                ModSpec::none(),
                EdgeSpec::Both,
                LockSpec::any().without(LockMod::Touchpad)
            ),
            "A"
        );
    }

    #[test]
    fn describe_keeps_assignments_that_differ_only_in_the_touchpad_modifier() {
        let mut global = Keymap::global();
        // key A = A
        global.assign_text(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default(),
            vec![Action::key(A)],
            "A ".into(),
        );
        // key T-A = B
        global.assign_text(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default().with(LockMod::Touchpad),
            vec![Action::key(B)],
            "B ".into(),
        );
        let mut config = Config::new(vec![global]);
        config.key_names = vec![(A, "A".into()), (B, "B".into())];

        let lines = describe(&config, &[KeymapId(0)]);

        assert!(lines.contains(&" key A\t= A ".to_string()), "{lines:?}");
        assert!(lines.contains(&" key T-A\t= B ".to_string()), "{lines:?}");
    }

    #[test]
    fn describe_keeps_an_assignment_that_requires_the_touchpad_released() {
        let mut global = Keymap::global();
        // key A = A
        global.assign_text(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default(),
            vec![Action::key(A)],
            "A ".into(),
        );
        // key ~T-A = B
        global.assign_text(
            A,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default().without(LockMod::Touchpad),
            vec![Action::key(B)],
            "B ".into(),
        );
        let mut config = Config::new(vec![global]);
        config.key_names = vec![(A, "A".into()), (B, "B".into())];

        let lines = describe(&config, &[KeymapId(0)]);

        // ~T- は書かれないが、条件が違うので別の行になる
        assert!(lines.contains(&" key A\t= A ".to_string()), "{lines:?}");
        assert!(lines.contains(&" key A\t= B ".to_string()), "{lines:?}");
    }

    #[test]
    fn functions_are_like_yamy() {
        assert_eq!(t(&Action::Sync), "&Sync");
        assert_eq!(
            t(&Action::Modified {
                mods: ModSpec::none().with(BasicMod::Control),
                edge: EdgeSpec::Down,
                action: Box::new(Action::Sync),
            }),
            "D-C-&Sync"
        );
        assert_eq!(t(&Action::Prefix(KeymapId(1), true)), "&Prefix(Sub, true) ");
        assert_eq!(
            t(&Action::Prefix(KeymapId(1), false)),
            "&Prefix(Sub, false) "
        );
        assert_eq!(
            t(&Action::Func(Func::WindowMoveTo {
                gravity: Gravity::NorthWest,
                dx: 1,
                dy: -2,
                target: Target::Mdi
            })),
            "&WindowMoveTo(NW, 1, -2, mdi) "
        );
        assert_eq!(
            t(&Action::Vk {
                vk: 0x0d,
                extended: true,
                down: true,
                up: false
            }),
            "&VK(E-D-RETURN) "
        );
        assert_eq!(
            t(&Action::Vk {
                vk: 0xff,
                extended: false,
                down: true,
                up: true
            }),
            "&VK(0xff) "
        );
        assert_eq!(
            t(&Action::HelpMessage(Some(HelpText {
                title: "t".into(),
                body: "a\"b\n".into()
            }))),
            "&HelpMessage(\"t\", \"a\\\"b\\n\") "
        );
        assert_eq!(t(&Action::HelpMessage(None)), "&HelpMessage(\"\", \"\") ");
        assert_eq!(
            t(&Action::ShellExecute(ShellExecute {
                operation: "open".into(),
                file: "a b".into(),
                parameters: "".into(),
                directory: "".into(),
                show: ShowCommand::ShowNormal
            })),
            "&ShellExecute(\"open\", \"a b\", \"\", \"\", showNormal) "
        );
        assert_eq!(
            t(&Action::MayuDialog(DialogKind::Log, ShowCommand::Show)),
            "&MayuDialog(log, show) "
        );
        assert_eq!(
            t(&Action::Func(Func::PostMessage {
                to: ToWindow::Main,
                message: 274,
                wparam: 61536,
                lparam: -1
            })),
            "&PostMessage(toMainWindow, 274, 61536, -1) "
        );
        assert_eq!(
            cling_text("WindowClingToLeft", Target::Overlapped),
            "&WindowClingToLeft(overlapped) "
        );
        assert_eq!(repeat_text("$Seq", 10), "&Repeat($Seq, 10) ");
        assert_eq!(
            seq_text(&["A".into(), "&Prefix(Sub, true) ".into()]),
            "A &Prefix(Sub, true)  "
        );
    }

    #[test]
    fn describe_walks_keymaps_and_skips_described_keys() {
        let mut global = Keymap::global();
        global.add_mod_key(BasicMod::Shift, A);
        global.assign_text(
            B,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default(),
            vec![Action::key(A)],
            "A ".into(),
        );
        global.assign_text(
            A,
            ModSpec::none().with(BasicMod::Control),
            EdgeSpec::Both,
            LockSpec::assign_default(),
            vec![Action::key(B)],
            "B ".into(),
        );
        let mut win = Keymap::new("W", Some(KeymapId(0)));
        win.add_mod_key(BasicMod::Shift, A);
        win.window = Some(WindowMatch::new("notepad", None, WindowOp::And).unwrap());
        win.assign_text(
            B,
            ModSpec::none(),
            EdgeSpec::Both,
            LockSpec::assign_default(),
            vec![Action::Sync],
            "&Sync ".into(),
        );
        win.set_event_text(EventKind::Prefixed, vec![Action::Sync], "&Sync ".into());
        let mut config = Config::new(vec![global, win]);
        config.key_names = vec![(A, "A".into()), (B, "B".into())];
        let lines = describe(&config, &[KeymapId(1), KeymapId(0)]);
        assert_eq!(
            lines,
            [
                "window W /notepad/ : Global = &KeymapParent ",
                " mod Shift\t= A ",
                " key B\t= &Sync ",
                " event prefixed\t= &Sync ",
                "",
                "window Global ( /.*/ || /.*/ ) = &OtherWindowClass ",
                // B は W で出したので出さない。mod の行は最初のキーマップ（W）だけ
                " key C-A\t= B ",
                "",
                "",
            ]
        );
    }

    fn f(func: Func) -> String {
        t(&Action::Func(func))
    }

    #[test]
    fn window_functions_are_written_with_their_arguments() {
        assert_eq!(
            f(Func::WindowRaise(Target::Overlapped)),
            "&WindowRaise(overlapped) "
        );
        assert_eq!(f(Func::WindowLower(Target::Mdi)), "&WindowLower(mdi) ");
        assert_eq!(
            f(Func::WindowMinimize(Target::Overlapped)),
            "&WindowMinimize(overlapped) "
        );
        assert_eq!(
            f(Func::WindowMaximize(Target::Overlapped)),
            "&WindowMaximize(overlapped) "
        );
        assert_eq!(
            f(Func::WindowHMaximize(Target::Overlapped)),
            "&WindowHMaximize(overlapped) "
        );
        assert_eq!(
            f(Func::WindowVMaximize(Target::Overlapped)),
            "&WindowVMaximize(overlapped) "
        );
        assert_eq!(
            f(Func::WindowMoveVisibly(Target::Overlapped)),
            "&WindowMoveVisibly(overlapped) "
        );
        assert_eq!(
            f(Func::WindowClose(Target::Overlapped)),
            "&WindowClose(overlapped) "
        );
        assert_eq!(
            f(Func::WindowMove {
                dx: 10,
                dy: -20,
                target: Target::Overlapped
            }),
            "&WindowMove(10, -20, overlapped) "
        );
        assert_eq!(
            f(Func::WindowResizeTo {
                width: 640,
                height: 0,
                target: Target::Mdi
            }),
            "&WindowResizeTo(640, 0, mdi) "
        );
        assert_eq!(
            f(Func::WindowMonitor {
                monitor: -1,
                adjust_pos: true,
                adjust_size: false
            }),
            "&WindowMonitor(-1, true, false) "
        );
        assert_eq!(
            f(Func::WindowMonitorTo {
                from: MonitorFrom::Current,
                monitor: 1,
                adjust_pos: false,
                adjust_size: true
            }),
            "&WindowMonitorTo(current, 1, false, true) "
        );
        assert_eq!(f(Func::WindowSetAlpha(80)), "&WindowSetAlpha(80) ");
        assert_eq!(f(Func::MouseMove { dx: 1, dy: -1 }), "&MouseMove(1, -1) ");
        assert_eq!(f(Func::MouseWheel(-120)), "&MouseWheel(-120) ");
        assert_eq!(
            f(Func::MouseHook {
                kind: MouseHookType::WindowMove,
                param: -2
            }),
            "&MouseHook(WindowMove, -2) "
        );
    }

    #[test]
    fn set_ime_status_is_written_with_its_argument() {
        assert_eq!(
            f(Func::SetImeStatus(Toggle::Toggle)),
            "&SetImeStatus(toggle) "
        );
        assert_eq!(f(Func::SetImeStatus(Toggle::On)), "&SetImeStatus(on) ");
        assert_eq!(f(Func::SetImeStatus(Toggle::Off)), "&SetImeStatus(off) ");
    }

    #[test]
    fn functions_without_arguments_are_written_by_name_only() {
        assert_eq!(f(Func::WindowToggleTopMost), "&WindowToggleTopMost");
        assert_eq!(f(Func::WindowRedraw), "&WindowRedraw");
        assert_eq!(f(Func::Recenter), "&Recenter");
        assert_eq!(f(Func::WindowIdentify), "&WindowIdentify");
        assert_eq!(f(Func::Undefined), "&Undefined");
        assert_eq!(f(Func::ClipboardUpcaseWord), "&ClipboardUpcaseWord");
        assert_eq!(f(Func::ClipboardDowncaseWord), "&ClipboardDowncaseWord");
        assert_eq!(t(&Action::Default), "&Default");
        assert_eq!(t(&Action::KeymapParent), "&KeymapParent");
        assert_eq!(t(&Action::OtherWindowClass), "&OtherWindowClass");
        assert_eq!(t(&Action::KeymapWindow), "&KeymapWindow");
        assert_eq!(t(&Action::Ignore), "&Ignore");
        assert_eq!(t(&Action::EmacsEditKillLineFunc), "&EmacsEditKillLineFunc");
        assert_eq!(t(&Action::LogClear), "&LogClear");
        assert_eq!(t(&Action::InvestigateCommand), "&InvestigateCommand");
        assert_eq!(t(&Action::DescribeBindings), "&DescribeBindings");
    }

    #[test]
    fn other_functions_are_written_with_their_arguments_if_any() {
        assert_eq!(t(&Action::Keymap(KeymapId(1))), "&Keymap(Sub) ");
        assert_eq!(
            t(&Action::Variable { mag: 10, inc: -1 }),
            "&Variable(10, -1) "
        );
        assert_eq!(t(&Action::Wait(100)), "&Wait(100) ");
        assert_eq!(
            t(&Action::Toggle(LockMod::Lock3, Toggle::Toggle)),
            "&Toggle(lock3, toggle) "
        );
        assert_eq!(t(&Action::KeymapPrevPrefix(2)), "&KeymapPrevPrefix(2) ");
        assert_eq!(t(&Action::CancelPrefix), "&CancelPrefix");
        assert_eq!(
            t(&Action::ClipboardCopy("abc".into())),
            "&ClipboardCopy(\"abc\") "
        );
        assert_eq!(
            t(&Action::SetImeString("abc".into())),
            "&SetImeString(\"abc\") "
        );
        assert_eq!(
            t(&Action::SetForegroundWindow(
                ForegroundMatch::new("Notepad", WindowOp::And, ".*").unwrap()
            )),
            "&SetForegroundWindow(Notepad, &&, .*) "
        );
        assert_eq!(
            t(&Action::SetForegroundWindow(
                ForegroundMatch::new("a", WindowOp::Or, "b").unwrap()
            )),
            "&SetForegroundWindow(a, ||, b) "
        );
        assert_eq!(
            t(&Action::ClipboardCopy(StrArg::WindowClassName)),
            "&ClipboardCopy($WindowClassName) "
        );
        assert_eq!(
            t(&Action::ClipboardCopy(StrArg::WindowTitleName)),
            "&ClipboardCopy($WindowTitleName) "
        );
        assert_eq!(
            t(&Action::SetImeString(StrArg::Clipboard)),
            "&SetImeString($Clipboard) "
        );
        assert_eq!(
            t(&Action::HelpVariable("n".into())),
            "&HelpVariable(\"n\") "
        );
        assert_eq!(
            t(&Action::LoadSetting("work".into())),
            "&LoadSetting(\"work\") "
        );
        assert_eq!(
            t(&Action::EditNextModifier(
                ModSpec::any().with(BasicMod::Control),
                LockSpec::any()
            )),
            "&EditNextModifier(C-) "
        );
        assert_eq!(
            kill_line_pred_text("$Seq1", "$Seq2"),
            "&EmacsEditKillLinePred($Seq1, $Seq2) "
        );
    }

    #[test]
    fn output_key_is_written_with_its_modifiers() {
        // key … = C-A
        assert_eq!(
            t(&Action::key_with(
                A,
                ModSpec::none().with(BasicMod::Control)
            )),
            "C-A"
        );
    }

    fn move_to(gravity: Gravity) -> String {
        f(Func::WindowMoveTo {
            gravity,
            dx: 0,
            dy: 0,
            target: Target::Overlapped,
        })
    }

    #[test]
    fn gravity_is_written_as_compass_letters() {
        assert_eq!(
            move_to(Gravity::Center),
            "&WindowMoveTo(C, 0, 0, overlapped) "
        );
        assert_eq!(
            move_to(Gravity::North),
            "&WindowMoveTo(N, 0, 0, overlapped) "
        );
        assert_eq!(
            move_to(Gravity::East),
            "&WindowMoveTo(E, 0, 0, overlapped) "
        );
        assert_eq!(
            move_to(Gravity::West),
            "&WindowMoveTo(W, 0, 0, overlapped) "
        );
        assert_eq!(
            move_to(Gravity::South),
            "&WindowMoveTo(S, 0, 0, overlapped) "
        );
        assert_eq!(
            move_to(Gravity::NorthEast),
            "&WindowMoveTo(NE, 0, 0, overlapped) "
        );
        assert_eq!(
            move_to(Gravity::SouthWest),
            "&WindowMoveTo(SW, 0, 0, overlapped) "
        );
        assert_eq!(
            move_to(Gravity::SouthEast),
            "&WindowMoveTo(SE, 0, 0, overlapped) "
        );
    }

    fn post_to(to: ToWindow) -> String {
        f(Func::PostMessage {
            to,
            message: 16,
            wparam: 0,
            lparam: 0,
        })
    }

    #[test]
    fn post_message_destination_is_written_by_name_or_number() {
        assert_eq!(
            post_to(ToWindow::Itself),
            "&PostMessage(toItself, 16, 0, 0) "
        );
        assert_eq!(
            post_to(ToWindow::Parent),
            "&PostMessage(toParentWindow, 16, 0, 0) "
        );
        assert_eq!(
            post_to(ToWindow::Overlapped),
            "&PostMessage(toOverlappedWindow, 16, 0, 0) "
        );
        assert_eq!(post_to(ToWindow::Ancestor(3)), "&PostMessage(3, 16, 0, 0) ");
    }

    fn dialog(show: ShowCommand) -> String {
        t(&Action::MayuDialog(DialogKind::Log, show))
    }

    #[test]
    fn mayu_dialog_investigate_is_written_by_name() {
        assert_eq!(
            t(&Action::MayuDialog(
                DialogKind::Investigate,
                ShowCommand::Show
            )),
            "&MayuDialog(investigate, show) "
        );
    }

    #[test]
    fn scan_codes_are_written_like_yamy() {
        let a = Key::plain(0x1e);
        assert_eq!(scan_codes_text(a), "   0x1e ");
        assert_eq!(scan_codes_text(Key::e0(0x1d)), "E0-0x1d ");
        assert_eq!(
            scan_codes_text(Key::from_codes(&[ScanCode::new(ScanPrefix::E1, 0x1d)]).unwrap()),
            "E1-0x1d "
        );
        let two = Key::from_codes(&[ScanCode::new(ScanPrefix::E1, 0x1d)])
            .unwrap()
            .concat(Key::plain(0x45))
            .unwrap();
        assert_eq!(scan_codes_text(two), "E1-0x1d    0x45 ");
    }

    #[test]
    fn an_input_is_written_with_its_modifiers_like_yamy() {
        let a = Key::plain(0x1e);
        let none = ModSpec::none();
        let off = LockState::empty();
        assert_eq!(input_text(a, "A", none, Edge::Down, off), "   0x1e   D-A");
        assert_eq!(input_text(a, "A", none, Edge::Up, off), "   0x1e   U-A");
        // 押されている修飾と、オンの鍵が付く。問わない修飾（自分自身の修飾）は付かない
        let mods = none
            .with(BasicMod::Shift)
            .with(BasicMod::Mod0)
            .dontcare(BasicMod::Control);
        let mut locks = LockState::empty();
        locks.set(LockMod::Repeat, true);
        locks.set(LockMod::ImeLock, true);
        locks.set(LockMod::Lock3, true);
        assert_eq!(
            input_text(a, "A", mods, Edge::Down, locks),
            "   0x1e   D-S-R-IL-M0-L3-A"
        );
    }

    #[test]
    fn show_command_is_written_by_name() {
        assert_eq!(dialog(ShowCommand::Hide), "&MayuDialog(log, hide) ");
        assert_eq!(dialog(ShowCommand::Maximize), "&MayuDialog(log, maximize) ");
        assert_eq!(dialog(ShowCommand::Minimize), "&MayuDialog(log, minimize) ");
        assert_eq!(dialog(ShowCommand::Restore), "&MayuDialog(log, restore) ");
        assert_eq!(
            dialog(ShowCommand::ShowDefault),
            "&MayuDialog(log, showDefault) "
        );
        assert_eq!(
            dialog(ShowCommand::ShowMaximized),
            "&MayuDialog(log, showMaximized) "
        );
        assert_eq!(
            dialog(ShowCommand::ShowMinimized),
            "&MayuDialog(log, showMinimized) "
        );
        assert_eq!(
            dialog(ShowCommand::ShowMinNoActive),
            "&MayuDialog(log, showMinNoActive) "
        );
        assert_eq!(dialog(ShowCommand::ShowNA), "&MayuDialog(log, showNA) ");
        assert_eq!(
            dialog(ShowCommand::ShowNoActivate),
            "&MayuDialog(log, showNoActivate) "
        );
        assert_eq!(
            dialog(ShowCommand::ShowNormal),
            "&MayuDialog(log, showNormal) "
        );
    }

    #[test]
    fn vk_released_only_is_marked_with_u() {
        // &VK(U-RETURN)
        assert_eq!(
            t(&Action::Vk {
                vk: 0x0d,
                extended: false,
                down: false,
                up: true
            }),
            "&VK(U-RETURN) "
        );
    }

    #[test]
    fn quoted_escapes_control_characters() {
        assert_eq!(quoted("a\u{7}b"), "\"a\\ab\"");
        assert_eq!(quoted("a\u{c}b"), "\"a\\fb\"");
        assert_eq!(quoted("a\rb"), "\"a\\rb\"");
        assert_eq!(quoted("a\tb"), "\"a\\tb\"");
        assert_eq!(quoted("a\u{b}b"), "\"a\\vb\"");
        assert_eq!(quoted("a\u{1}b"), "\"a\\x0001b\"");
    }

    /// `window W …` だけの設定で、先頭の行（見出し）を返す。
    fn head_of(window: WindowMatch) -> String {
        let mut win = Keymap::new("W", None);
        win.window = Some(window);
        let config = Config::new(vec![win]);
        describe(&config, &[KeymapId(0)]).remove(0)
    }

    #[test]
    fn window_with_class_and_title_is_written_with_and() {
        // window W ( /notepad/ && /memo/ )
        assert_eq!(
            head_of(WindowMatch::new("notepad", Some("memo"), WindowOp::And).unwrap()),
            "window W ( /notepad/ && /memo/ ) = &KeymapParent "
        );
    }

    #[test]
    fn window_with_class_or_title_is_written_with_or() {
        // window W ( /notepad/ || /memo/ )
        assert_eq!(
            head_of(WindowMatch::new("notepad", Some("memo"), WindowOp::Or).unwrap()),
            "window W ( /notepad/ || /memo/ ) = &KeymapParent "
        );
    }

    #[test]
    fn keymap_without_window_is_written_as_keymap() {
        // keymap K
        let config = Config::new(vec![Keymap::new("K", None)]);
        assert_eq!(
            describe(&config, &[KeymapId(0)]),
            ["keymap K = &KeymapParent ", "", ""]
        );
    }

    #[test]
    fn one_shot_modifier_key_is_marked() {
        // mod shift = !!A
        let mut global = Keymap::global();
        global.add_one_shot_mod_key(BasicMod::Shift, A);
        global.add_mod_key_as(BasicMod::Alt, A, ModMode::True);
        global.add_mod_key_as(BasicMod::Control, A, ModMode::OneShotRepeatable);
        let mut config = Config::new(vec![global]);
        config.key_names = vec![(A, "A".into())];
        assert_eq!(
            describe(&config, &[KeymapId(0)]),
            [
                "window Global ( /.*/ || /.*/ ) = &OtherWindowClass ",
                " mod Shift\t= !!A ",
                " mod Alt\t= !A ",
                " mod Control\t= !!!A ",
                "",
                "",
            ]
        );
    }
}
