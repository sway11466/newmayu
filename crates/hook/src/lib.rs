//! フック DLL。yamy の hook.cpp に当たる。
//!
//! 本体が `newmayu_hook_install` を呼ぶと、`WH_GETMESSAGE` と `WH_CALLWNDPROC` を全スレッド対象で
//! 掛ける。OS がこの DLL を各 GUI プロセスに読み込み、そのプロセスの窓メッセージがここを通る。
//! ここで IME の状態（オン・変換中）の変化と、フォーカスの移動、`&Sync` の同期キーの到着を見つけ、
//! 本体のメールスロットに通知を書く。同期キーのスキャンコードは本体が共有メモリ
//! （`SYNC_SHARE_NAME`）に置き、キー離しのたびに読む（共有メモリは最初に使うときに開く）。フォーカスの通知には、フォーカス窓から親をたどったクラス名の列
//! （`exeのフルパス:クラス:…:クラス`）とタイトルの列を載せる（yamy の `getClassNameTitleName`）。
//! 変換中は `WM_IME_STARTCOMPOSITION` / `WM_IME_ENDCOMPOSITION` で取る（yamy と同じ）ほか、TSF だけで
//! IME を使うアプリのために、`WH_GETMESSAGE` のたびにそのスレッドの TSF に変換があるかを見る（yamy に無い）。
//! 本体からの命令（`&Recenter`・`&WindowIdentify`・`&SetImeStatus`・`&SetImeString`）は登録メッセージで届き、`WH_GETMESSAGE` で受ける。
//! `&InvestigateCommand` の間（共有メモリで知る）は、窓に届いた `WM_COMMAND` / `WM_SYSCOMMAND` を知らせる。
//!
//! 他プロセスの中で動くので、やることを最小にする:
//! - 状態は atomic の static だけ。ヒープも std のスレッドローカルも使わない
//!   （`&SetImeString` の文字列だけは、プロセスのヒープから直に借りてすぐ返す）
//! - panic は FFI の境界を越えさせない（境界の関数は値を返すだけ）
//! - メールスロットは最初に書くときに開き、失敗したら次の機会にまた開く

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};

use newmayu_ipc::{
    CAPS_LOCK, COMMAND_MESSAGE_NAME, COMMAND_NOTIFY_NAME, COMMAND_RECENTER, COMMAND_SET_IME_STATUS,
    COMMAND_SET_IME_STRING, Header, IME_COMPOSING, IME_OPEN, IME_STRING_PIPE_NAME, KANA_LOCK, Kind,
    MAILSLOT_NAME, MAX_NAME, MAX_SIZE, NUM_LOCK, SCROLL_LOCK, SHOW_MAXIMIZED, SHOW_MDI,
    SHOW_MINIMIZED, SYNC_SHARE_NAME, SYNC_SHARE_SIZE, read_correct_kana_lock, read_notify_command,
    read_sync_share, write_command, write_focus, write_lock,
};
use windows::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, HINSTANCE, HWND, INVALID_HANDLE_VALUE,
    LPARAM, LRESULT, POINTL, RECT, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{
    FILE_MAP_READ, GetProcessHeap, HEAP_FLAGS, HeapAlloc, HeapFree, MapViewOfFile, OpenFileMappingW,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Controls::RichEdit::EM_EXLINEFROMCHAR;
use windows::Win32::UI::Controls::{EM_CHARFROMPOS, EM_LINEFROMCHAR, EM_LINESCROLL};
use windows::Win32::UI::Input::Ime::{
    CPS_COMPLETE, IMN_SETOPENSTATUS, ImmGetContext, ImmGetDescriptionW, ImmGetOpenStatus,
    ImmNotifyIME, ImmReleaseContext, ImmSetCompositionStringW, ImmSetOpenStatus, NI_COMPOSITIONSTR,
    SCS_SETSTR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, GetKeyboardLayout, VK_CAPITAL, VK_KANA, VK_NUMLOCK, VK_SCROLL,
};
use windows::Win32::UI::TextServices::{ITfContextComposition, ITfThreadMgr};
use windows::Win32::UI::WindowsAndMessaging::{
    CWPSTRUCT, CallNextHookEx, ES_MULTILINE, GWL_STYLE, GetClassNameW, GetClientRect, GetParent,
    GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId, HHOOK, MSG, PM_REMOVE,
    RegisterWindowMessageW, SendMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WA_INACTIVE,
    WH_CALLWNDPROC, WH_GETMESSAGE, WM_ACTIVATE, WM_ACTIVATEAPP, WM_COMMAND, WM_ENTERMENULOOP,
    WM_EXITMENULOOP, WM_IME_ENDCOMPOSITION, WM_IME_NOTIFY, WM_IME_STARTCOMPOSITION, WM_KEYDOWN,
    WM_KEYUP, WM_MOUSEACTIVATE, WM_NCACTIVATE, WM_SETFOCUS, WM_SYSCOMMAND, WM_SYSKEYDOWN,
    WM_SYSKEYUP,
};
use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, WS_EX_MDICHILD};
use windows::Win32::UI::WindowsAndMessaging::{
    SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SIZE_MAXIMIZED, SIZE_MINIMIZED, SIZE_RESTORED, WM_SIZE,
    WS_CHILD, WS_MAXIMIZEBOX,
};
use windows::core::{HRESULT, Interface, PCSTR, PCWSTR, w};

/// この DLL のモジュールハンドル。`SetWindowsHookExW` に渡す。
static MODULE: AtomicIsize = AtomicIsize::new(0);
/// 掛けたフック（本体プロセスの中だけで意味がある）。
static HOOK_GET_MESSAGE: AtomicIsize = AtomicIsize::new(0);
static HOOK_CALL_WND_PROC: AtomicIsize = AtomicIsize::new(0);

/// メールスロットの書き込みハンドル（プロセスごと）。0 = まだ開いていない。
static MAILSLOT: AtomicIsize = AtomicIsize::new(0);
/// このプロセスで最後に通知した IME の状態。
static IME_OPEN_STATE: AtomicBool = AtomicBool::new(false);
static IME_COMPOSING_STATE: AtomicBool = AtomicBool::new(false);
static IME_KNOWN: AtomicBool = AtomicBool::new(false);
/// TSF で前に見た変換の有無。これが変わったときだけ `IME_COMPOSING_STATE` を書き換えて通知する。
static TSF_COMPOSING: AtomicBool = AtomicBool::new(false);
/// msctf.dll の `TF_GetThreadMgr` の番地。0 = まだ見つけていない。
static TF_GET_THREAD_MGR: AtomicUsize = AtomicUsize::new(0);
/// デバッグ用: 送れなかった回数。
static SEND_FAILURES: AtomicU32 = AtomicU32::new(0);
/// このプロセスで最後に通知したフォーカス窓。
static FOCUS_HWND: AtomicIsize = AtomicIsize::new(0);
/// メニューを開いている（yamy は名前の列に `MENU` を足す）。
static IN_MENU: AtomicBool = AtomicBool::new(false);
/// 本体からの命令の登録メッセージ。0 = まだ登録していない。
static COMMAND_MESSAGE: AtomicU32 = AtomicU32::new(0);
/// 同期キーの共有メモリを写したアドレス。0 = まだ開いていない、-1 = 開けなかった。
static SYNC_VIEW: AtomicIsize = AtomicIsize::new(0);

/// OS が DLL を読み込むときに呼ぶ。モジュールハンドルを覚えるだけ。
#[unsafe(no_mangle)]
pub extern "system" fn DllMain(
    hinst: HINSTANCE,
    reason: u32,
    _reserved: *mut core::ffi::c_void,
) -> i32 {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        MODULE.store(hinst.0 as isize, Ordering::Relaxed);
    }
    1
}

/// 本体から呼ぶ: 2 本のフックを掛ける。成功で 0。
#[unsafe(no_mangle)]
pub extern "system" fn newmayu_hook_install() -> i32 {
    let module = HINSTANCE(MODULE.load(Ordering::Relaxed) as *mut _);
    // SAFETY: 関数は各フックの規約どおり。module はこの DLL のハンドル。
    let gm = unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(get_message_proc), Some(module), 0) };
    let Ok(gm) = gm else {
        return 1;
    };
    // SAFETY: 同上。
    let cw = unsafe { SetWindowsHookExW(WH_CALLWNDPROC, Some(call_wnd_proc), Some(module), 0) };
    let Ok(cw) = cw else {
        // SAFETY: 直前に掛けた有効なハンドル。
        let _ = unsafe { UnhookWindowsHookEx(gm) };
        return 2;
    };
    HOOK_GET_MESSAGE.store(gm.0 as isize, Ordering::Relaxed);
    HOOK_CALL_WND_PROC.store(cw.0 as isize, Ordering::Relaxed);
    0
}

/// 本体から呼ぶ: フックを外す。既に入っている他プロセスの DLL は、次のメッセージで外れる。
#[unsafe(no_mangle)]
pub extern "system" fn newmayu_hook_uninstall() -> i32 {
    for h in [&HOOK_GET_MESSAGE, &HOOK_CALL_WND_PROC] {
        let v = h.swap(0, Ordering::Relaxed);
        if v != 0 {
            // SAFETY: install で得た有効なハンドル。
            let _ = unsafe { UnhookWindowsHookEx(HHOOK(v as *mut _)) };
        }
    }
    0
}

/// `WH_GETMESSAGE`: スレッドがキューから取り出したメッセージ。
unsafe extern "system" fn get_message_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam.0 as u32 == PM_REMOVE.0 && lparam.0 != 0 {
        // SAFETY: WH_GETMESSAGE では lparam は MSG を指す。
        let msg = unsafe { &*(lparam.0 as *const MSG) };
        on_message(msg.hwnd, msg.message, msg.wParam, msg.lParam, 0);
        refresh_tsf_composition(msg.hwnd, 30);
        if msg.message == command_message() {
            match msg.wParam.0 {
                COMMAND_RECENTER => recenter(msg.hwnd),
                COMMAND_NOTIFY_NAME => notify_name(msg.hwnd, Kind::Name, 13),
                COMMAND_SET_IME_STATUS => set_ime_status(msg.hwnd, msg.lParam.0),
                COMMAND_SET_IME_STRING => set_ime_string(msg.hwnd, msg.lParam.0),
                _ => {}
            }
        }
    }
    // SAFETY: 引数はそのまま次のフックへ渡す。
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// `WH_CALLWNDPROC`: 窓プロシージャに送られたメッセージ。
unsafe extern "system" fn call_wnd_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        // SAFETY: WH_CALLWNDPROC では lparam は CWPSTRUCT を指す。
        let c = unsafe { &*(lparam.0 as *const CWPSTRUCT) };
        on_message(c.hwnd, c.message, c.wParam, c.lParam, CALL_WND_PROC);
    }
    // SAFETY: 引数はそのまま次のフックへ渡す。
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// `on_message` の `cause_base`: `WH_CALLWNDPROC` から。
const CALL_WND_PROC: u32 = 100;

/// 両フック共通。`cause_base` は通知のデバッグ番号の下駄（0 = GetMessage、100 = CallWndProc）。
/// 足す番号は 1〜17。`on_message` の外で直に使う 13・30 とも重ならない。
fn on_message(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, cause_base: u32) {
    match message {
        WM_IME_STARTCOMPOSITION => {
            IME_COMPOSING_STATE.store(true, Ordering::Relaxed);
            notify_ime(hwnd, cause_base + 1);
        }
        WM_IME_ENDCOMPOSITION => {
            IME_COMPOSING_STATE.store(false, Ordering::Relaxed);
            notify_ime(hwnd, cause_base + 2);
        }
        WM_IME_NOTIFY if wparam.0 as u32 == IMN_SETOPENSTATUS => {
            refresh_open_status(hwnd, cause_base + 3, true);
        }
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            let vk = wparam.0 as u16;
            let is_lock_key = [VK_CAPITAL, VK_NUMLOCK, VK_SCROLL, VK_KANA]
                .iter()
                .any(|k| k.0 == vk);
            refresh_open_status(hwnd, cause_base + 4, is_lock_key);
            if message == WM_KEYUP || message == WM_SYSKEYUP {
                check_sync(hwnd, lparam, cause_base + 12);
            }
        }
        WM_SETFOCUS => {
            IN_MENU.store(false, Ordering::Relaxed);
            if share().is_some_and(read_correct_kana_lock) {
                correct_kana_lock(hwnd);
            }
            notify_focus(false, cause_base + 6);
            refresh_open_status(hwnd, cause_base + 5, true);
        }
        WM_ACTIVATEAPP | WM_NCACTIVATE => {
            if wparam.0 != 0 {
                notify_focus(false, cause_base + 7);
            }
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xffff) as u32 != WA_INACTIVE {
                notify_focus(false, cause_base + 8);
                // 上位ワードが 0 でなければ最小化されている（yamy と同じく窓は選ばない）
                if cause_base == CALL_WND_PROC && (wparam.0 >> 16) & 0xffff != 0 {
                    notify_show(hwnd, Show::Minimized, false, cause_base + 17);
                }
            }
        }
        WM_MOUSEACTIVATE => notify_focus(false, cause_base + 9),
        WM_ENTERMENULOOP => {
            IN_MENU.store(true, Ordering::Relaxed);
            notify_focus(true, cause_base + 10);
        }
        WM_EXITMENULOOP => {
            IN_MENU.store(false, Ordering::Relaxed);
            notify_focus(true, cause_base + 11);
        }
        WM_COMMAND | WM_SYSCOMMAND => {
            if message == WM_SYSCOMMAND
                && cause_base == CALL_WND_PROC
                && let Some(show) = show_of_syscommand(wparam.0)
            {
                update_show(hwnd, show, cause_base + 15);
            }
            notify_command(hwnd, message, wparam, lparam, cause_base + 14)
        }
        WM_SIZE if cause_base == CALL_WND_PROC => {
            if let Some(show) = show_of_size(wparam.0) {
                update_show(hwnd, show, cause_base + 16);
            }
        }
        _ => {}
    }
}

/// 本体からの命令の登録メッセージ。
fn command_message() -> u32 {
    let m = COMMAND_MESSAGE.load(Ordering::Relaxed);
    if m != 0 {
        return m;
    }
    let mut name: [u16; 64] = [0; 64];
    for (i, u) in COMMAND_MESSAGE_NAME.encode_utf16().enumerate() {
        name[i] = u;
    }
    // SAFETY: name は NUL 終端の UTF-16。
    let m = unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) };
    COMMAND_MESSAGE.store(m, Ordering::Relaxed);
    m
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditKind {
    Edit,
    RichEdit,
}

/// クラス名から編集コントロールの種類を判定する。yamy の funcRecenter と同じく大文字小文字を区別しない。
fn edit_kind(class: &[u16]) -> Option<EditKind> {
    let starts_with = |prefix: &str| {
        let mut c = class.iter();
        prefix.encode_utf16().all(|p| {
            c.next().is_some_and(|&u| {
                let lower = if (0x41..=0x5a).contains(&u) {
                    u + 0x20
                } else {
                    u
                };
                lower == p
            })
        })
    };
    if class.len() == 4 && starts_with("edit") {
        Some(EditKind::Edit)
    } else if starts_with("richedit") {
        Some(EditKind::RichEdit)
    } else {
        None
    }
}

/// 窓へ送って結果を i32 で受ける。
fn edit_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> i32 {
    // SAFETY: 有効な窓ハンドル。lparam の指す先は呼ぶ側が送り終わるまで持つ。
    let r = unsafe { SendMessageW(hwnd, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))) };
    r.0 as i32
}

/// `&Recenter`: キャレット行が縦の中央に来るようスクロールする（yamy の hook.cpp の funcRecenter）。
/// RichEdit の `EM_CHARFROMPOS` はポインタを渡すので、対象のプロセスの中で送る。
fn recenter(hwnd: HWND) {
    let mut class = [0u16; 256];
    // SAFETY: 書き込み先はスタックの配列。
    let n = unsafe { GetClassNameW(hwnd, &mut class) };
    let Some(kind) = edit_kind(&class[..n.max(0) as usize]) else {
        return;
    };
    // SAFETY: 引数は値だけ。
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
    if style & ES_MULTILINE == 0 {
        return;
    }
    let mut rc = RECT::default();
    // SAFETY: 書き込み先はスタックの変数。
    let _ = unsafe { GetClientRect(hwnd, &mut rc) };
    let p = POINTL {
        x: (rc.right + rc.left) / 2,
        y: (rc.top + rc.bottom) / 2,
    };
    let line = match kind {
        EditKind::Edit => {
            let pos = ((p.y as u32 & 0xffff) << 16) | (p.x as u32 & 0xffff);
            let r = edit_message(hwnd, EM_CHARFROMPOS, 0, pos as isize);
            (r as u32 >> 16) as i32
        }
        EditKind::RichEdit => {
            let ci = edit_message(hwnd, EM_CHARFROMPOS, 0, &raw const p as isize);
            edit_message(hwnd, EM_EXLINEFROMCHAR, 0, ci as isize)
        }
    };
    let caret = edit_message(hwnd, EM_LINEFROMCHAR, usize::MAX, 0);
    edit_message(hwnd, EM_LINESCROLL, 0, (caret - line) as isize);
}

/// このスレッドのフォーカス窓が変わっていれば（`force` なら必ず）、名前の列を付けて通知する。
fn notify_focus(force: bool, cause: u32) {
    // SAFETY: 引数なし。呼び出しスレッドのフォーカス窓を返す。
    let hwnd = unsafe { GetFocus() };
    if hwnd.0.is_null() {
        return;
    }
    let prev = FOCUS_HWND.swap(hwnd.0 as isize, Ordering::Relaxed);
    if !force && prev == hwnd.0 as isize {
        return;
    }
    notify_name(hwnd, Kind::Focus, cause);
}

/// 窓の表示状態（yamy の `NotifyShow::Show`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Show {
    Normal,
    Maximized,
    Minimized,
}

/// `WM_SYSCOMMAND` の命令が表示状態を変えるものなら、変えた後の状態。
/// yamy と同じく、命令の値そのものか、それに 2 を足した値だけを見る。
fn show_of_syscommand(wparam: usize) -> Option<Show> {
    let c = u32::try_from(wparam).ok()?;
    let is = |sc: u32| c == sc || c == sc + 2;
    if is(SC_MAXIMIZE) {
        Some(Show::Maximized)
    } else if is(SC_MINIMIZE) {
        Some(Show::Minimized)
    } else if is(SC_RESTORE) {
        Some(Show::Normal)
    } else {
        None
    }
}

/// `WM_SIZE` の種類が示す表示状態。
fn show_of_size(wparam: usize) -> Option<Show> {
    let c = u32::try_from(wparam).ok()?;
    if c == SIZE_MAXIMIZED {
        Some(Show::Maximized)
    } else if c == SIZE_MINIMIZED {
        Some(Show::Minimized)
    } else if c == SIZE_RESTORED {
        Some(Show::Normal)
    } else {
        None
    }
}

/// 表示状態を知らせる窓なら、MDI 子窓の分か（yamy の `updateShow`）。最大化ボタンの無い窓は
/// 知らせない（yamy は最大化ボタンだけを見る）。子窓は MDI 子窓だけを知らせる。
fn notifies_show(style: u32, ex_style: u32) -> Option<bool> {
    if style & WS_MAXIMIZEBOX.0 == 0 {
        None
    } else if style & WS_CHILD.0 == 0 {
        Some(false)
    } else if ex_style & WS_EX_MDICHILD.0 != 0 {
        Some(true)
    } else {
        None
    }
}

/// 窓の表示状態が変わったら本体に知らせる（yamy の `updateShow`）。
fn update_show(hwnd: HWND, show: Show, cause: u32) {
    if hwnd.0.is_null() {
        return;
    }
    // SAFETY: 有効な窓ハンドル（無効なら 0 が返る）。
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    // SAFETY: 同上。
    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    if let Some(is_mdi) = notifies_show(style, ex_style) {
        notify_show(hwnd, show, is_mdi, cause);
    }
}

/// 窓の表示状態を送る（yamy の `notifyShow`）。
fn notify_show(hwnd: HWND, show: Show, is_mdi: bool, cause: u32) {
    let state = match show {
        Show::Normal => 0,
        Show::Maximized => SHOW_MAXIMIZED,
        Show::Minimized => SHOW_MINIMIZED,
    };
    let h = Header {
        kind: Kind::Show,
        cause,
        // SAFETY: 引数なし。
        thread_id: unsafe { GetCurrentThreadId() },
        hwnd: hwnd.0 as usize as u64,
        flags: if is_mdi { state | SHOW_MDI } else { state },
    };
    let mut buf = [0u8; MAX_SIZE];
    let n = write_lock(&mut buf, &h);
    send(&buf[..n]);
}

/// 窓の名前の列を送る（yamy の `notifyName`）。
fn notify_name(hwnd: HWND, kind: Kind, cause: u32) {
    let mut class = [0u8; MAX_NAME];
    let mut title = [0u8; MAX_NAME];
    let (cl, tl) = build_names(hwnd, &mut class, &mut title);
    let h = Header {
        kind,
        cause,
        // SAFETY: 引数なしの単純な API。
        thread_id: unsafe { GetCurrentThreadId() },
        hwnd: hwnd.0 as usize as u64,
        flags: 0,
    };
    let mut buf = [0u8; MAX_SIZE];
    let n = write_focus(&mut buf, &h, &class[..cl], &title[..tl]);
    send(&buf[..n]);
}

/// 窓の親を根までたどる深さの上限。
const MAX_DEPTH: usize = 32;

/// クラス名の列 `exeのフルパス:クラス:…:クラス` とタイトルの列を UTF-8 で作る。戻り値は各長さ。
/// 根（exe のフルパス）から順に `:` で繋ぎ、最後が `hwnd`。メニュー中は末尾に `MENU` を足す。
fn build_names(
    hwnd: HWND,
    class: &mut [u8; MAX_NAME],
    title: &mut [u8; MAX_NAME],
) -> (usize, usize) {
    // 親の列を集める（chain[0] = フォーカス窓）
    let mut chain = [HWND::default(); MAX_DEPTH];
    let mut n = 0;
    let mut h = hwnd;
    while !h.0.is_null() && n < MAX_DEPTH {
        chain[n] = h;
        n += 1;
        // SAFETY: h は有効な窓ハンドル（無効なら NULL が返る）。
        h = unsafe { GetParent(h) }.unwrap_or_default();
    }

    let mut cl = 0;
    let mut tl = 0;
    let mut wide = [0u16; 512];
    // SAFETY: 自プロセス（None）の実行ファイル名。wide は十分な長さ。
    let len = unsafe { GetModuleFileNameW(None, &mut wide) } as usize;
    cl = append_utf16(class, cl, &wide[..len.min(wide.len())], false);
    tl = append_utf16(title, tl, &wide[..len.min(wide.len())], false);

    for i in (0..n).rev() {
        let w = chain[i];
        cl = append_utf16(class, cl, &[b':' as u16], false);
        tl = append_utf16(title, tl, &[b':' as u16], false);
        // SAFETY: w は有効な窓ハンドル。wide は十分な長さ。
        let len = unsafe { GetClassNameW(w, &mut wide) } as usize;
        cl = append_utf16(class, cl, &wide[..len.min(wide.len())], false);
        // SAFETY: 同上。
        let len = unsafe { GetWindowTextW(w, &mut wide) } as usize;
        tl = append_utf16(title, tl, &wide[..len.min(wide.len())], true);
    }
    if IN_MENU.load(Ordering::Relaxed) {
        cl = append_utf16(class, cl, &[b':' as u16], false);
        tl = append_utf16(title, tl, &[b':' as u16], false);
        let menu: [u16; 4] = [b'M' as u16, b'E' as u16, b'N' as u16, b'U' as u16];
        cl = append_utf16(class, cl, &menu, false);
        tl = append_utf16(title, tl, &menu, false);
    }
    (cl, tl)
}

/// UTF-16 を UTF-8 にして `dst[at..]` に書き足す。入り切らない文字で止める。
/// `replace_control` なら制御文字は `?` にする（yamy と同じ）。戻り値は新しい長さ。
fn append_utf16(
    dst: &mut [u8; MAX_NAME],
    mut at: usize,
    src: &[u16],
    replace_control: bool,
) -> usize {
    for c in char::decode_utf16(src.iter().copied()) {
        let mut c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
        if replace_control && c.is_control() {
            c = '?';
        }
        let mut tmp = [0u8; 4];
        let s = c.encode_utf8(&mut tmp);
        if at + s.len() > dst.len() {
            break;
        }
        dst[at..at + s.len()].copy_from_slice(s.as_bytes());
        at += s.len();
    }
    at
}

/// このスレッドの TSF に変換があるかを見て、前と変わっていれば通知する。
/// TSF を使っていないスレッドでは何もしない（`WM_IME_*COMPOSITION` だけで取る）。
/// 見るのはフォーカス窓を持つスレッドだけ。メモ帳のように窓ごとにスレッドが分かれていると、
/// 変換の無いスレッドの結果で上書きしてしまうため。
fn refresh_tsf_composition(hwnd: HWND, cause: u32) {
    // SAFETY: 入力状態を読むだけ。
    let focus = unsafe { GetFocus() };
    // SAFETY: 同上。窓が無ければ 0 が返る。
    if focus.0.is_null()
        || unsafe { GetWindowThreadProcessId(focus, None) } != unsafe { GetCurrentThreadId() }
    {
        return;
    }
    let Some(composing) = tsf_composing() else {
        return;
    };
    if TSF_COMPOSING.swap(composing, Ordering::Relaxed) != composing {
        IME_COMPOSING_STATE.store(composing, Ordering::Relaxed);
        notify_ime(hwnd, cause);
    }
}

/// フォーカスのある文書の一番上のコンテキストに変換が 1 つでもあるか。
/// スレッドに TSF のスレッドマネージャが無ければ `None`。
fn tsf_composing() -> Option<bool> {
    type GetThreadMgr = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
    let mut addr = TF_GET_THREAD_MGR.load(Ordering::Relaxed);
    if addr == 0 {
        // msctf.dll が読み込まれていなければ、このプロセスは TSF を使っていない。こちらからは読み込まない
        // SAFETY: 読み込み済みのモジュールを名前で探すだけ。
        let module = unsafe { GetModuleHandleW(w!("msctf.dll")) }.ok()?;
        // SAFETY: 同上のモジュールから関数の番地を探すだけ。
        let proc = unsafe { GetProcAddress(module, PCSTR(c"TF_GetThreadMgr".as_ptr().cast())) }?;
        addr = proc as usize;
        TF_GET_THREAD_MGR.store(addr, Ordering::Relaxed);
    }
    // SAFETY: msctf.dll の TF_GetThreadMgr の番地で、型はドキュメントどおり。
    let get: GetThreadMgr = unsafe { std::mem::transmute::<usize, GetThreadMgr>(addr) };
    let mut raw = std::ptr::null_mut();
    // SAFETY: 出力先を渡すだけ。スレッドに無ければ null が入る。
    unsafe { get(&mut raw) }.ok().ok()?;
    if raw.is_null() {
        return None;
    }
    // SAFETY: TF_GetThreadMgr は参照を 1 つ足した ITfThreadMgr を返す。その参照をここで引き取る。
    let thread_mgr = unsafe { ITfThreadMgr::from_raw(raw) };
    Some(context_has_composition(&thread_mgr).unwrap_or(false))
}

fn context_has_composition(thread_mgr: &ITfThreadMgr) -> windows::core::Result<bool> {
    // SAFETY: どれもこのスレッドの TSF のオブジェクトを読むだけ。
    unsafe {
        let context = thread_mgr.GetFocus()?.GetTop()?;
        let compositions = context
            .cast::<ITfContextComposition>()?
            .EnumCompositions()?;
        let mut first = [None];
        let mut fetched = 0;
        compositions.Next(&mut first, &mut fetched)?;
        Ok(fetched > 0)
    }
}

/// `def option KL-`: IME を今と逆にして、すぐ元に戻す。これで `VK_KANA` の状態が正しくなる
/// （yamy の hook.cpp の `WM_SETFOCUS`）。
fn correct_kana_lock(hwnd: HWND) {
    // SAFETY: hwnd はメッセージの宛先。コンテキストは必ず返す。
    let himc = unsafe { ImmGetContext(hwnd) };
    if himc.0.is_null() {
        return;
    }
    // SAFETY: 直前に得た有効なコンテキスト。
    unsafe {
        let open = ImmGetOpenStatus(himc).as_bool();
        let _ = ImmSetOpenStatus(himc, !open);
        let _ = ImmSetOpenStatus(himc, open);
        let _ = ImmReleaseContext(hwnd, himc);
    }
}

/// `&SetImeStatus`: IME をオン・オフする（yamy の hook.cpp の funcSetImeStatus）。
/// `status` が 1 ならオン、0 ならオフ、負なら今と逆。
fn set_ime_status(hwnd: HWND, status: isize) {
    // SAFETY: hwnd はメッセージの宛先。コンテキストは必ず返す。
    let himc = unsafe { ImmGetContext(hwnd) };
    if himc.0.is_null() {
        return;
    }
    let open = if status < 0 {
        // SAFETY: 直前に得た有効なコンテキスト。
        !unsafe { ImmGetOpenStatus(himc) }.as_bool()
    } else {
        status != 0
    };
    // SAFETY: 同上。
    let _ = unsafe { ImmSetOpenStatus(himc, open) };
    // SAFETY: 同上。
    let _ = unsafe { ImmReleaseContext(hwnd, himc) };
}

/// `&SetImeString`: 本体のパイプから文字列を読み、IME の変換中の文字列として入れて確定する
/// （yamy の hook.cpp の funcSetImeString）。`size` は文字列のバイト数（UTF-16）。
fn set_ime_string(hwnd: HWND, size: isize) {
    let size = usize::try_from(size).unwrap_or(0);
    // SAFETY: プロセスの既定のヒープ。得た領域はこの関数の中で必ず返す。
    let Ok(heap) = (unsafe { GetProcessHeap() }) else {
        return;
    };
    // SAFETY: 同上。大きさ 0 を避ける。
    let p = unsafe { HeapAlloc(heap, HEAP_FLAGS(0), size.max(2)) } as *mut u8;
    if p.is_null() {
        return;
    }
    // SAFETY: 直前に得た size バイト以上の領域で、ほかに触る者は居ない。
    let buf = unsafe { std::slice::from_raw_parts_mut(p, size) };
    if let Some(len) = read_ime_string(buf) {
        compose_and_complete(hwnd, p, len);
    }
    // SAFETY: この関数で得た領域。buf はもう使わない。
    let _ = unsafe { HeapFree(heap, HEAP_FLAGS(0), Some(p as *const c_void)) };
}

/// 本体のパイプを開いて 1 回読む。読めたバイト数を返す。開けない・読めないなら `None`。
fn read_ime_string(buf: &mut [u8]) -> Option<u32> {
    let mut name: [u16; 64] = [0; 64];
    for (i, u) in IME_STRING_PIPE_NAME.encode_utf16().enumerate() {
        name[i] = u;
    }
    // SAFETY: name は NUL 終端の UTF-16。
    let h = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    let h = match h {
        Ok(h) if h != INVALID_HANDLE_VALUE => h,
        _ => return None,
    };
    let mut len = 0u32;
    // SAFETY: h は直前に開いた有効なハンドル。buf と len はこの呼び出しの間生きている。
    let read = unsafe { ReadFile(h, Some(buf), Some(&mut len), None) };
    // SAFETY: 同上。
    let _ = unsafe { CloseHandle(h) };
    read.ok().map(|()| len)
}

/// `text`（`len` バイトの UTF-16）を変換中の文字列にして確定する。IME がオフだったらオフに戻す。
fn compose_and_complete(hwnd: HWND, text: *const u8, len: u32) {
    // yamy と同じく、IME の説明文が "SKKIME" より後ろに並ぶときだけ長さを文字数で渡す
    let mut desc = [0u16; 256];
    // SAFETY: desc は 256 文字分の書き込み先。
    let desc_len = unsafe { ImmGetDescriptionW(GetKeyboardLayout(0), Some(&mut desc)) } as usize;
    let denom = if sorts_after_skkime(&desc[..desc_len.min(desc.len())]) {
        2
    } else {
        1
    };

    // SAFETY: hwnd はメッセージの宛先。コンテキストは必ず返す。
    let himc = unsafe { ImmGetContext(hwnd) };
    if himc.0.is_null() {
        return;
    }
    // SAFETY: 直前に得た有効なコンテキスト。text は len バイト以上の領域を指す。
    unsafe {
        let open = ImmGetOpenStatus(himc).as_bool();
        let _ = ImmSetCompositionStringW(
            himc,
            SCS_SETSTR,
            Some(text as *const c_void),
            len / denom,
            None,
            0,
        );
        let _ = ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_COMPLETE, 0);
        if !open {
            let _ = ImmSetOpenStatus(himc, false);
        }
        let _ = ImmReleaseContext(hwnd, himc);
    }
}

/// yamy の `_tcsncmp(ImeDesc, _T("SKKIME"), ImeDescLen) > 0`。`desc` の長さまでを比べる。
fn sorts_after_skkime(desc: &[u16]) -> bool {
    const SKKIME: &[u8] = b"SKKIME";
    for (i, &a) in desc.iter().enumerate() {
        let b = SKKIME.get(i).copied().unwrap_or(0) as u16;
        if a != b {
            return a > b;
        }
        if a == 0 {
            break;
        }
    }
    false
}

/// IME がオンかを問い直し、変わっていれば（`force` なら必ず）通知する。
fn refresh_open_status(hwnd: HWND, cause: u32, force: bool) {
    // SAFETY: hwnd はメッセージの宛先。コンテキストは必ず返す。
    let himc = unsafe { ImmGetContext(hwnd) };
    if himc.0.is_null() {
        return;
    }
    // SAFETY: 直前に得た有効なコンテキスト。
    let open = unsafe { ImmGetOpenStatus(himc) }.as_bool();
    // SAFETY: 同上。
    let _ = unsafe { ImmReleaseContext(hwnd, himc) };
    let prev = IME_OPEN_STATE.swap(open, Ordering::Relaxed);
    let known = IME_KNOWN.swap(true, Ordering::Relaxed);
    if force || !known || prev != open {
        notify_ime(hwnd, cause);
    }
}

/// IME の状態（覚えているもの）と、ロックキーの状態（`GetKeyState` のトグルビット）を送る。
fn notify_ime(hwnd: HWND, cause: u32) {
    let mut flags = 0;
    if IME_OPEN_STATE.load(Ordering::Relaxed) {
        flags |= IME_OPEN;
    }
    if IME_COMPOSING_STATE.load(Ordering::Relaxed) {
        flags |= IME_COMPOSING;
    }
    for (vk, flag) in [
        (VK_NUMLOCK, NUM_LOCK),
        (VK_CAPITAL, CAPS_LOCK),
        (VK_SCROLL, SCROLL_LOCK),
        (VK_KANA, KANA_LOCK),
    ] {
        // SAFETY: 呼び出しスレッドのキー状態を読むだけ。下位ビットがトグル状態。
        if unsafe { GetKeyState(vk.0 as i32) } & 1 != 0 {
            flags |= flag;
        }
    }
    let h = Header {
        kind: Kind::Lock,
        cause,
        // SAFETY: 引数なしの単純な API。
        thread_id: unsafe { GetCurrentThreadId() },
        hwnd: hwnd.0 as usize as u64,
        flags,
    };
    let mut buf = [0u8; MAX_SIZE];
    let n = write_lock(&mut buf, &h);
    send(&buf[..n]);
}

/// キー離しが同期キーなら本体に知らせる（yamy の `notifySync`）。
/// `lparam` のビット 16〜23 がスキャンコード、ビット 24 が拡張キー。
fn check_sync(hwnd: HWND, lparam: LPARAM, cause: u32) {
    let Some((scan, extended)) = sync_key() else {
        return;
    };
    if !is_sync_key(lparam.0 as u32, scan, extended) {
        return;
    }
    let h = Header {
        kind: Kind::Sync,
        cause,
        // SAFETY: 引数なし。
        thread_id: unsafe { GetCurrentThreadId() },
        hwnd: hwnd.0 as usize as u64,
        flags: 0,
    };
    let mut buf = [0u8; MAX_SIZE];
    let n = write_lock(&mut buf, &h);
    send(&buf[..n]);
}

/// キーのメッセージの `lparam`（ビット 16〜23 がスキャンコード、ビット 24 が拡張キー）が同期キーか。
fn is_sync_key(lparam: u32, scan: u32, extended: bool) -> bool {
    (lparam >> 16) & 0xff == scan && ((lparam >> 24) & 1 != 0) == extended
}

/// `&InvestigateCommand` の間なら、窓に届いた `WM_COMMAND` / `WM_SYSCOMMAND` を送る（yamy の `notifyCommand`）。
fn notify_command(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, cause: u32) {
    if !share().is_some_and(read_notify_command) {
        return;
    }
    let h = Header {
        kind: Kind::Command,
        cause,
        // SAFETY: 引数なし。
        thread_id: unsafe { GetCurrentThreadId() },
        hwnd: hwnd.0 as usize as u64,
        flags: message,
    };
    let mut buf = [0u8; MAX_SIZE];
    let n = write_command(&mut buf, &h, wparam.0 as u64, lparam.0 as u64);
    send(&buf[..n]);
}

/// 共有メモリにある同期キー。無ければ `None`。
fn sync_key() -> Option<(u32, bool)> {
    let (scan, extended) = read_sync_share(share()?);
    (scan != 0).then_some((scan, extended))
}

/// 本体の共有メモリ。開けなければ `None`。
fn share() -> Option<&'static [u8; SYNC_SHARE_SIZE]> {
    let mut v = SYNC_VIEW.load(Ordering::Relaxed);
    if v == 0 {
        v = open_sync_share();
        SYNC_VIEW.store(v, Ordering::Relaxed);
    }
    if v <= 0 {
        return None;
    }
    // SAFETY: v は MapViewOfFile が返した SYNC_SHARE_SIZE バイト以上の読める領域で、プロセスが終わるまで写したまま。
    // 本体が書き換えるのは u32 単位で、読む側は古い値か新しい値のどちらかを見る。
    Some(unsafe { &*(v as *const [u8; SYNC_SHARE_SIZE]) })
}

/// 本体の共有メモリを開いて写す。開けなければ -1。写しはプロセスが終わるまで持つ。
fn open_sync_share() -> isize {
    let mut name: [u16; 64] = [0; 64];
    for (i, u) in SYNC_SHARE_NAME.encode_utf16().enumerate() {
        name[i] = u;
    }
    // SAFETY: name は NUL 終端の UTF-16。
    let Ok(h) = (unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(name.as_ptr())) }) else {
        return -1;
    };
    // SAFETY: h は有効なファイルマッピング。
    let view = unsafe { MapViewOfFile(h, FILE_MAP_READ, 0, 0, SYNC_SHARE_SIZE) };
    if view.Value.is_null() {
        return -1;
    }
    view.Value as isize
}

/// メールスロットに 1 通知を書く。開いていなければ開く。失敗は数えるだけ。
fn send(bytes: &[u8]) {
    let mut h = MAILSLOT.load(Ordering::Relaxed);
    if h == 0 {
        h = open_mailslot();
        if h == 0 {
            SEND_FAILURES.fetch_add(1, Ordering::Relaxed);
            return;
        }
        MAILSLOT.store(h, Ordering::Relaxed);
    }
    // SAFETY: h は CreateFileW が返した有効なハンドル。
    if unsafe { WriteFile(HANDLE(h as *mut _), Some(bytes), None, None) }.is_err() {
        // 本体が居なくなった等。閉じて次に開き直す
        MAILSLOT.store(0, Ordering::Relaxed);
        // SAFETY: 同上。
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(HANDLE(h as *mut _)) };
        SEND_FAILURES.fetch_add(1, Ordering::Relaxed);
    }
}

/// 開けなければ 0。
fn open_mailslot() -> isize {
    let mut name: [u16; 64] = [0; 64];
    for (i, u) in MAILSLOT_NAME.encode_utf16().enumerate() {
        name[i] = u;
    }
    // SAFETY: name は NUL 終端の UTF-16。
    let h = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            GENERIC_WRITE.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    match h {
        Ok(h) if h != INVALID_HANDLE_VALUE => h.0 as isize,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(class: &str) -> Option<EditKind> {
        let u: Vec<u16> = class.encode_utf16().collect();
        edit_kind(&u)
    }

    #[test]
    fn syscommand_tells_the_show_state() {
        assert_eq!(show_of_syscommand(0xf030), Some(Show::Maximized));
        assert_eq!(show_of_syscommand(0xf032), Some(Show::Maximized));
        assert_eq!(show_of_syscommand(0xf020), Some(Show::Minimized));
        assert_eq!(show_of_syscommand(0xf022), Some(Show::Minimized));
        assert_eq!(show_of_syscommand(0xf120), Some(Show::Normal));
        assert_eq!(show_of_syscommand(0xf122), Some(Show::Normal));
        // 閉じる（SC_CLOSE）や、下位が 0・2 以外の値は見ない
        assert_eq!(show_of_syscommand(0xf060), None);
        assert_eq!(show_of_syscommand(0xf031), None);
    }

    #[test]
    fn size_tells_the_show_state() {
        assert_eq!(show_of_size(0), Some(Show::Normal));
        assert_eq!(show_of_size(1), Some(Show::Minimized));
        assert_eq!(show_of_size(2), Some(Show::Maximized));
        // ほかの窓が最大化・元に戻った知らせ（SIZE_MAXSHOW / SIZE_MAXHIDE）は見ない
        assert_eq!(show_of_size(3), None);
        assert_eq!(show_of_size(4), None);
    }

    #[test]
    fn only_a_window_with_a_maximize_box_notifies_show() {
        const MAXIMIZE_BOX: u32 = 0x0001_0000;
        const MINIMIZE_BOX: u32 = 0x0002_0000;
        const CHILD: u32 = 0x4000_0000;
        const MDI_CHILD: u32 = 0x0000_0040;
        assert_eq!(notifies_show(MAXIMIZE_BOX, 0), Some(false));
        assert_eq!(notifies_show(MAXIMIZE_BOX | MINIMIZE_BOX, 0), Some(false));
        assert_eq!(notifies_show(MINIMIZE_BOX, 0), None);
        // 子窓は MDI 子窓だけ
        assert_eq!(notifies_show(MAXIMIZE_BOX | CHILD, 0), None);
        assert_eq!(notifies_show(MAXIMIZE_BOX | CHILD, MDI_CHILD), Some(true));
        assert_eq!(notifies_show(CHILD, MDI_CHILD), None);
    }

    #[test]
    fn edit_kind_follows_class_name() {
        assert_eq!(kind("Edit"), Some(EditKind::Edit));
        assert_eq!(kind("EDIT"), Some(EditKind::Edit));
        assert_eq!(kind("RichEdit20W"), Some(EditKind::RichEdit));
        assert_eq!(kind("RICHEDIT"), Some(EditKind::RichEdit));
        assert_eq!(kind("Edit2"), None);
        assert_eq!(kind("Rich"), None);
        assert_eq!(kind("Button"), None);
        assert_eq!(kind(""), None);
    }

    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn append_utf16_writes_utf8() {
        let mut dst = [0u8; MAX_NAME];
        let n = append_utf16(&mut dst, 0, &utf16("メモ帳"), false);
        assert_eq!(&dst[..n], "メモ帳".as_bytes());
    }

    #[test]
    fn append_utf16_continues_from_the_given_length() {
        let mut dst = [0u8; MAX_NAME];
        let n = append_utf16(&mut dst, 0, &utf16("a"), false);
        let n = append_utf16(&mut dst, n, &utf16(":b"), false);
        assert_eq!(&dst[..n], b"a:b");
    }

    #[test]
    fn append_utf16_replaces_control_characters_in_titles() {
        let mut dst = [0u8; MAX_NAME];
        let n = append_utf16(&mut dst, 0, &utf16("a\tb"), true);
        assert_eq!(&dst[..n], b"a?b");
    }

    #[test]
    fn append_utf16_keeps_control_characters_in_class_names() {
        let mut dst = [0u8; MAX_NAME];
        let n = append_utf16(&mut dst, 0, &utf16("a\tb"), false);
        assert_eq!(&dst[..n], b"a\tb");
    }

    #[test]
    fn append_utf16_stops_before_a_character_that_does_not_fit() {
        let mut dst = [0u8; MAX_NAME];
        // 残り 2 バイトに 3 バイトの文字は入らない
        let n = append_utf16(&mut dst, MAX_NAME - 2, &utf16("あ"), false);
        assert_eq!(n, MAX_NAME - 2);
    }

    #[test]
    fn sorts_after_skkime_compares_like_tcsncmp() {
        // 説明文が空（長さ 0）なら比べるものが無い
        assert!(!sorts_after_skkime(&[]));
        assert!(!sorts_after_skkime(&utf16("SKKIME")));
        assert!(!sorts_after_skkime(&utf16("SKK")));
        assert!(!sorts_after_skkime(&utf16("Microsoft IME")));
        assert!(sorts_after_skkime(&utf16("SKKIME 1.5")));
        assert!(sorts_after_skkime(&utf16("日本語")));
    }

    #[test]
    fn key_up_of_the_sync_scan_code_is_the_sync_key() {
        // def sync = 0x7e
        assert!(is_sync_key(0xc07e_0001, 0x7e, false));
    }

    #[test]
    fn another_scan_code_is_not_the_sync_key() {
        assert!(!is_sync_key(0xc01e_0001, 0x7e, false));
    }

    #[test]
    fn extended_key_is_not_a_plain_sync_key() {
        assert!(!is_sync_key(0xc17e_0001, 0x7e, false));
    }

    #[test]
    fn extended_key_is_the_extended_sync_key() {
        // def sync = E0-0x7e
        assert!(is_sync_key(0xc17e_0001, 0x7e, true));
    }
}
