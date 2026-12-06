//! タスクトレイ。
//!
//! 見えない窓を 1 つ作り、`Shell_NotifyIconW` でアイコンを置く。アイコンを
//! クリックするとポップアップメニューを出し、選ばれた項目を [`Command`] として
//! 作成時に渡された関数に渡す。
//!
//! メニューの「選択」は `yamy.ini` の設定の一覧で、開くたびに読み直す（yamy と同じ）。
//!
//! 窓はメッセージループを回しているスレッドで作ること（`Tray::new` を呼んだ
//! スレッドにメッセージが届く）。

use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFY_ICON_MESSAGE,
    NOTIFYICONDATAW, Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CW_USEDEFAULT, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, GWLP_USERDATA, GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, HICON,
    IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING,
    PostMessageW, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SW_SHOWNORMAL,
    SetForegroundWindow, SetWindowLongPtrW, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TrackPopupMenu, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
    WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::{BOOL, HSTRING, PCWSTR, w};

use crate::setting::{self, Ini};

/// メニューで選ばれたもの。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// 設定の再読込。
    Reload,
    /// 「選択」で設定の一覧から選んだ。番号は `.mayuN` の N。
    Select(usize),
    /// 設定ダイアログを出す。
    Setting,
    /// 一時停止の切り替え。`true` なら停止、`false` なら再開。
    Pause(bool),
    /// 調査ダイアログを出す。
    Investigate,
    /// ログダイアログを出す。
    Log,
    /// 押されているキーとオンのロックをログに出す。
    Check,
    /// バージョン情報のダイアログを出す。
    Version,
    /// 説明書を開く。
    Help,
    /// キーボードの絵の窓を出す。
    Keyboard,
    Exit,
}

/// トレイアイコンの通知が届くメッセージ。
const WM_TRAY: u32 = WM_APP + 1;
/// `&LoadSetting`: 設定の再読込をこのスレッドでする（yamy の `EngineNotify_loadSetting`）。
const WM_RELOAD: u32 = WM_APP + 2;

/// トレイの窓（無ければ 0）。[`post_reload`] が使う。
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

/// 説明書のファイル名。exe と同じフォルダに置く。
pub const HELP_FILE: &str = "help.html";

/// トレイの「ヘルプ」: 説明書を、関連付けられたソフトで開く（yamy と同じ。無ければ何も起きない）。
pub fn open_help() {
    let Ok(dir) = setting::exe_dir() else { return };
    let file = HSTRING::from(dir.join(HELP_FILE).as_os_str());
    // SAFETY: 文字列は呼んでいる間生きている。
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &file,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
}

/// 設定の再読込を、トレイの「設定の再読込」と同じくトレイのスレッドでさせる。どのスレッドからでも呼べる。
pub fn post_reload() {
    let h = TRAY_HWND.load(Ordering::SeqCst);
    if h != 0 {
        // SAFETY: トレイの窓へ知らせるだけ。
        let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), WM_RELOAD, WPARAM(0), LPARAM(0)) };
    }
}
const ICON_ID: u32 = 1;
const ID_RELOAD: usize = 1;
const ID_PAUSE: usize = 2;
const ID_EXIT: usize = 3;
const ID_SETTING: usize = 4;
const ID_LOG: usize = 5;
const ID_KEYBOARD: usize = 6;
const ID_INVESTIGATE: usize = 7;
const ID_CHECK: usize = 8;
const ID_VERSION: usize = 9;
const ID_HELP: usize = 10;
/// 「選択」の項目。`.mayuN` は `ID_SELECT_BEGIN + N`（yamy の `ID_MENUITEM_reloadBegin`）。
const ID_SELECT_BEGIN: usize = 1000;

/// メニューの処理。設定ダイアログを開いている間もメニューは動く（yamy と同じ）ので、
/// 処理の途中でもう一度呼ばれることがある。
type Handler = Box<dyn Fn(Command)>;

/// 窓に結び付ける状態。`GWLP_USERDATA` に Box の生ポインタで置く。
struct State {
    handler: Handler,
    tip: String,
    /// 一時停止中か。メニューの「一時停止」にチェックを付ける。
    paused: Cell<bool>,
    /// Explorer が立ち上がり直したときに届く `TaskbarCreated`。
    taskbar_created: u32,
}

/// タスクトレイのアイコン。落とすと消える。
pub struct Tray {
    hwnd: HWND,
    /// 窓から参照される。窓より長く生きる必要があるのでここで持つ。
    _state: Box<State>,
}

impl Tray {
    /// アイコンを置く。`tip` はマウスを乗せたときの文字。
    pub fn new(tip: &str, handler: Handler) -> Result<Tray, String> {
        // SAFETY: 引数なし（自分のモジュール）。
        let hinstance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: w!("newmayu_tray"),
            ..Default::default()
        };
        // SAFETY: class は有効な WNDCLASSW。同じ名前を二度登録すると 0 が返るが、
        // その場合も既存のクラスで窓は作れる。
        unsafe { RegisterClassW(&class) };
        // SAFETY: 文字列は NUL 終端の定数。
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let mut state = Box::new(State {
            handler,
            tip: tip.to_string(),
            paused: Cell::new(false),
            taskbar_created,
        });
        // SAFETY: 登録済みのクラス名。見せない窓なので位置・大きさは任せる。
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("newmayu_tray"),
                w!("newmayu"),
                WS_OVERLAPPED,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                0,
                0,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|e| format!("トレイの窓を作れない: {e}"))?;
        // SAFETY: hwnd は今作った窓。state は Tray が持ち続けるので窓より長く生きる。
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut *state as *mut State as isize) };
        if !set_icon(hwnd, tip, false, NIM_ADD) {
            // SAFETY: 今作った窓。
            let _ = unsafe { DestroyWindow(hwnd) };
            return Err("トレイにアイコンを置けない".to_string());
        }
        TRAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        Ok(Tray {
            hwnd,
            _state: state,
        })
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            ..Default::default()
        };
        // SAFETY: data は有効な NOTIFYICONDATAW。
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
        TRAY_HWND.store(0, Ordering::SeqCst);
        // SAFETY: new で作った窓。USERDATA を外してから壊す。
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// リソースのアイコンの番号（res/newmayu.rc）。
const ICON_NORMAL: u16 = 1;
const ICON_DISABLED: u16 = 3;

/// リソースのアイコンを小さいアイコンの大きさで読む（yamy の `loadSmallIcon`）。
fn load_small_icon(id: u16) -> HICON {
    // SAFETY: 引数なし（自分のモジュール）。
    let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
        return HICON::default();
    };
    // SAFETY: id は自分の exe のリソースの番号（MAKEINTRESOURCE）。大きさはシステムの値。
    unsafe {
        LoadImageW(
            Some(module.into()),
            PCWSTR(id as usize as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_DEFAULTCOLOR,
        )
    }
    .map(|h| HICON(h.0))
    .unwrap_or_default()
}

/// アイコンを置く（`NIM_ADD`）か替える（`NIM_MODIFY`）。一時停止中は yamy と同じく無効のアイコン。
fn set_icon(hwnd: HWND, tip: &str, paused: bool, op: NOTIFY_ICON_MESSAGE) -> bool {
    let icon = load_small_icon(if paused { ICON_DISABLED } else { ICON_NORMAL });
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    };
    for (dst, src) in data.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
        *dst = src;
    }
    // SAFETY: data は有効な NOTIFYICONDATAW。
    unsafe { Shell_NotifyIconW(op, &data) }.as_bool()
}

/// メニューを出し、選ばれた項目を返す。何も選ばれなければ `None`。
fn popup(hwnd: HWND, paused: bool) -> Option<Command> {
    let mut pt = Default::default();
    // SAFETY: pt は有効な POINT。
    unsafe { GetCursorPos(&mut pt) }.ok()?;
    // SAFETY: 引数なし。
    let menu = unsafe { CreatePopupMenu() }.ok()?;
    // SAFETY: menu は今作ったメニュー。文字列は NUL 終端の定数。
    let pause_flags = if paused {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING
    };
    let select = select_menu();
    let built = select.is_some()
        && unsafe {
            AppendMenuW(menu, MF_STRING, ID_RELOAD, w!("設定の再読込")).is_ok()
                && AppendMenuW(
                    menu,
                    MF_POPUP,
                    select.map_or(0, |m| m.0 as usize),
                    w!("選択(&C)"),
                )
                .is_ok()
                && AppendMenuW(menu, MF_STRING, ID_SETTING, w!("設定(&S)...")).is_ok()
                && AppendMenuW(menu, MF_STRING, ID_KEYBOARD, w!("キーの割り当て(&K)...")).is_ok()
                && AppendMenuW(menu, MF_SEPARATOR, 0, None).is_ok()
                && AppendMenuW(menu, pause_flags, ID_PAUSE, w!("一時停止")).is_ok()
                && AppendMenuW(menu, MF_SEPARATOR, 0, None).is_ok()
                && AppendMenuW(menu, MF_STRING, ID_INVESTIGATE, w!("調査(&I)...")).is_ok()
                && AppendMenuW(menu, MF_STRING, ID_LOG, w!("ログ(&L)...")).is_ok()
                && AppendMenuW(menu, MF_STRING, ID_CHECK, w!("チェック(&C)...")).is_ok()
                && AppendMenuW(menu, MF_STRING, ID_VERSION, w!("バージョン(&V)...")).is_ok()
                && AppendMenuW(menu, MF_STRING, ID_HELP, w!("ヘルプ(&H)...")).is_ok()
                && AppendMenuW(menu, MF_SEPARATOR, 0, None).is_ok()
                && AppendMenuW(menu, MF_STRING, ID_EXIT, w!("終了")).is_ok()
        };
    let mut chosen = BOOL(0);
    if built {
        // SAFETY: hwnd は自分の窓。メニューを閉じるためにいったん前面に出す（MS の指示）。
        unsafe {
            let _ = SetForegroundWindow(hwnd);
            chosen = TrackPopupMenu(
                menu,
                TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }
    }
    // SAFETY: 今作ったメニュー。付けたサブメニューも一緒に壊れる。
    // 付ける前に失敗したサブメニューは別に壊す。
    unsafe {
        let _ = DestroyMenu(menu);
        if let (false, Some(m)) = (built, select) {
            let _ = DestroyMenu(m);
        }
    }
    match chosen.0 as usize {
        ID_RELOAD => Some(Command::Reload),
        ID_SETTING => Some(Command::Setting),
        ID_PAUSE => Some(Command::Pause(!paused)),
        ID_INVESTIGATE => Some(Command::Investigate),
        ID_LOG => Some(Command::Log),
        ID_CHECK => Some(Command::Check),
        ID_VERSION => Some(Command::Version),
        ID_HELP => Some(Command::Help),
        ID_KEYBOARD => Some(Command::Keyboard),
        ID_EXIT => Some(Command::Exit),
        id if id >= ID_SELECT_BEGIN => Some(Command::Select(id - ID_SELECT_BEGIN)),
        _ => None,
    }
}

/// 「選択」のサブメニュー。`yamy.ini` の設定の名前を並べ、選択中にチェックを付ける。
fn select_menu() -> Option<windows::Win32::UI::WindowsAndMessaging::HMENU> {
    // SAFETY: 引数なし。
    let menu = unsafe { CreatePopupMenu() }.ok()?;
    if let Ok(ini) = Ini::beside_exe() {
        let selected = ini.index();
        for (i, raw) in ini.entries().iter().enumerate() {
            let Some(name) = setting::menu_name(raw) else {
                continue;
            };
            let flags = if i == selected {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            // SAFETY: menu は今作ったメニュー。
            let _ = unsafe { AppendMenuW(menu, flags, ID_SELECT_BEGIN + i, &HSTRING::from(name)) };
        }
    }
    Some(menu)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: USERDATA には Tray::new が置いた State の生ポインタか 0 が入っている。
    // State は Tray が持ち、Drop で窓を壊す前に 0 に戻すので、0 でなければ有効。
    // 処理の途中でもう一度呼ばれることがあるので共有参照で触る。
    let state = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State).as_ref() };
    if let Some(state) = state {
        if msg == WM_TRAY {
            let event = (lparam.0 & 0xffff) as u32;
            if (event == WM_RBUTTONUP || event == WM_LBUTTONUP)
                && let Some(cmd) = popup(hwnd, state.paused.get())
            {
                if let Command::Pause(p) = cmd {
                    state.paused.set(p);
                    set_icon(hwnd, &state.tip, p, NIM_MODIFY);
                }
                (state.handler)(cmd);
            }
            return LRESULT(0);
        }
        if msg == WM_RELOAD {
            (state.handler)(Command::Reload);
            return LRESULT(0);
        }
        if msg == WM_CLOSE {
            // インストーラーが更新の前に送ってくる。トレイの「終了」と同じく終わる
            (state.handler)(Command::Exit);
            return LRESULT(0);
        }
        if msg == state.taskbar_created {
            set_icon(hwnd, &state.tip, state.paused.get(), NIM_ADD);
            return LRESULT(0);
        }
    }
    // SAFETY: 引数はそのまま既定の処理へ。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
