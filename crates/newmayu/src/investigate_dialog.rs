//! 調査ダイアログ（yamy の `dlginvestigate.cpp`・`focus.cpp`・`target.cpp`）。
//!
//! 起動時に隠したまま作り、トレイの「調査」と `&MayuDialog(Investigate, …)` で出し、「閉じる」で隠す。
//! 形は yamy の `mayu.rc` の `IDD_DIALOG_investigate` と同じ。結果はログ（ログダイアログ）に出す。
//! - ウィンドウの調査: 欄のカーソルを窓までドラッグすると、その窓のクラス名とタイトルを出す
//! - スキャンコードの調査: 欄にフォーカスがある間、押したキーを OS へ出さず、スキャンコードとキー名を出す
//!   （[`log_mode`]）
//! - 仮想キーの調査: 欄で押したキーの仮想キーを `&VK( … )` の形で出す
//!
//! ダイアログを動かすと、ログダイアログがすぐ下に付いてくる。

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, COLOR_WINDOW, EndPaint, GetStockObject, GetWindowDC, HBRUSH, InvalidateRect,
    NULL_BRUSH, PAINTSTRUCT, PtInRect, R2_XORPEN, Rectangle, ReleaseDC, SelectObject, SetROP2,
    UpdateWindow, WHITE_PEN,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, SetFocus,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateCaret, DLGC_WANTALLKEYS, DefWindowProcW, DestroyCaret,
    DestroyWindow, DrawIcon, EnumChildWindows, EnumWindows, GWLP_USERDATA, GetClientRect,
    GetCursorPos, GetDesktopWindow, GetParent, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    HCURSOR, HICON, HideCaret, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_CROSS, IDC_IBEAM,
    IDI_APPLICATION, IsWindowVisible, LoadCursorW, LoadIconW, MoveWindow, PostMessageW,
    RegisterClassW, SHOW_WINDOW_CMD, SM_CXICON, SM_CYICON, SW_HIDE, SW_RESTORE, SW_SHOW,
    SW_SHOWDEFAULT, SW_SHOWMAXIMIZED, SW_SHOWNORMAL, SendMessageW, SetCaretPos, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, ShowCaret, ShowWindow, WM_APP, WM_CHAR, WM_CLOSE,
    WM_COMMAND, WM_DEADCHAR, WM_GETDLGCODE, WM_INITDIALOG, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOVE, WM_PAINT, WM_SETFOCUS, WM_SETICON,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::dialog::*;
use crate::model::ShowCommand;
use crate::{investigate, log, log_dialog};

const IDC_CUSTOM_SCANCODE: i32 = 1301;
const IDC_CUSTOM_VKEY: i32 = 1302;
const IDC_CUSTOM_TARGET: i32 = 1303;
const IDC_STATIC: i32 = -1;

/// キーを入れる欄がフォーカスを得た・失った。wparam は得たなら 1、lparam は欄の窓。
const WM_APP_NOTIFY_FOCUS: u32 = WM_APP + 20;
/// キーを入れる欄にキーが届いた。wparam・lparam は `WM_KEYDOWN` などのもの。
const WM_APP_NOTIFY_VKEY: u32 = WM_APP + 21;
/// ドラッグ中のカーソルの下の窓が変わった。lparam はその窓。
const WM_APP_TARGET_NOTIFY: u32 = WM_APP + 22;
/// `&MayuDialog(Investigate, …)`。wparam は `SW_*`。
const WM_INVESTIGATE_SHOW: u32 = WM_APP + 23;

/// 的のカーソル（res/newmayu.rc）。
const CURSOR_TARGET: usize = 4;

/// ダイアログの窓（無ければ 0）。
static HWND_INVESTIGATE: AtomicIsize = AtomicIsize::new(0);
/// スキャンコードの調査の欄にフォーカスがある。
static LOG_MODE: AtomicBool = AtomicBool::new(false);

fn dlg() -> Option<HWND> {
    match HWND_INVESTIGATE.load(Ordering::SeqCst) {
        0 => None,
        h => Some(HWND(h as *mut _)),
    }
}

/// スキャンコードの調査中か（yamy の `m_isLogMode`）。この間、キーは OS へ出さずログに出す。
pub fn log_mode() -> bool {
    LOG_MODE.load(Ordering::Relaxed)
}

/// ダイアログを隠したまま作る。メッセージループを回すスレッドで呼ぶ。
pub fn create() -> Result<(), String> {
    register_classes()?;
    let mut t = Template::new(
        DS_MODALFRAME | DS_CENTERMOUSE | WS_POPUP | WS_CAPTION | WS_SYSMENU,
        (0, 0, 298, 51),
        "調査 - newmayu",
    );
    let group = BS_GROUPBOX;
    t.item_ex(
        Class::Name("mayuFocus"),
        "scancode",
        IDC_CUSTOM_SCANCODE,
        (88, 18, 20, 20),
        WS_TABSTOP,
        WS_EX_CLIENTEDGE,
    )
    .item(
        Class::Atom(STATIC),
        "←この中で調べたいキーを入力してください",
        IDC_STATIC,
        (112, 16, 44, 27),
        SS_LEFT,
    )
    .item(
        Class::Atom(BUTTON),
        "仮想キーの調査(&V)",
        IDC_STATIC,
        (164, 4, 76, 44),
        group,
    )
    .item_ex(
        Class::Name("mayuFocus"),
        "vkey",
        IDC_CUSTOM_VKEY,
        (168, 18, 20, 20),
        WS_TABSTOP,
        WS_EX_CLIENTEDGE,
    )
    .item(
        Class::Atom(STATIC),
        "←この中で調べたいキーを入力してください",
        IDC_STATIC,
        (192, 16, 44, 27),
        SS_LEFT,
    )
    .item(
        Class::Atom(BUTTON),
        "閉じる",
        IDOK,
        (244, 32, 50, 14),
        BS_DEFPUSHBUTTON | WS_TABSTOP,
    )
    .item(
        Class::Atom(BUTTON),
        "ウィンドウの調査(&W)",
        IDC_STATIC,
        (4, 4, 76, 44),
        group,
    )
    .item_ex(
        Class::Name("mayuTarget"),
        "",
        IDC_CUSTOM_TARGET,
        (8, 18, 20, 20),
        0,
        WS_EX_CLIENTEDGE,
    )
    .item(
        Class::Atom(STATIC),
        "←を調べたいウィンドウまでドラッグしてください",
        IDC_STATIC,
        (32, 17, 44, 27),
        SS_LEFT,
    )
    .item(
        Class::Atom(BUTTON),
        "スキャンコードの調査(&S)",
        IDC_STATIC,
        (84, 4, 76, 44),
        group,
    );
    t.create(investigate_proc, LPARAM(0))
        .ok_or("調査ダイアログを作れない")?;
    Ok(())
}

/// ダイアログを壊す。
pub fn destroy() {
    LOG_MODE.store(false, Ordering::Relaxed);
    if let Some(h) = dlg() {
        HWND_INVESTIGATE.store(0, Ordering::SeqCst);
        // SAFETY: create で作った窓。作ったスレッドから呼ぶ。
        let _ = unsafe { DestroyWindow(h) };
    }
}

/// メッセージループの `IsDialogMessage` に渡す窓。
pub fn hwnd() -> Option<HWND> {
    dlg()
}

/// トレイの「調査」: ログダイアログと一緒に出し、ログをすぐ下に並べる（yamy と同じ）。
pub fn show() {
    let Some(h) = dlg() else {
        return;
    };
    let log = log_dialog::hwnd();
    // SAFETY: どれもこのスレッドで作ったダイアログの窓。
    unsafe {
        if let Some(l) = log {
            let _ = ShowWindow(l, SW_SHOW);
        }
        let _ = ShowWindow(h, SW_SHOW);
        if let Some(l) = log {
            let (rc1, rc2) = (window_rect(h), window_rect(l));
            let _ = MoveWindow(
                l,
                rc1.left,
                rc1.bottom,
                rc1.right - rc1.left,
                rc2.bottom - rc2.top,
                true,
            );
            let _ = SetForegroundWindow(l);
        }
        let _ = SetForegroundWindow(h);
    }
}

/// `&MayuDialog(Investigate, 出し方)`。どのスレッドからでも呼べる。
pub fn post_show(s: ShowCommand) {
    if let Some(h) = dlg() {
        let sw = crate::window::show_command(s);
        // SAFETY: ダイアログの窓へ知らせるだけ。
        let _ = unsafe {
            PostMessageW(
                Some(h),
                WM_INVESTIGATE_SHOW,
                WPARAM(sw.0 as usize),
                LPARAM(0),
            )
        };
    }
}

fn window_rect(hwnd: HWND) -> RECT {
    let mut rc = RECT::default();
    // SAFETY: rc は書ける RECT。窓が無ければ失敗して 0 のまま。
    let _ = unsafe { GetWindowRect(hwnd, &mut rc) };
    rc
}

fn client_rect(hwnd: HWND) -> RECT {
    let mut rc = RECT::default();
    // SAFETY: rc は書ける RECT。
    let _ = unsafe { GetClientRect(hwnd, &mut rc) };
    rc
}

fn send(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: hwnd はダイアログかその子。
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(w)), Some(LPARAM(l))) }.0
}

/// 親（ダイアログ）へ知らせる。
fn notify_parent(hwnd: HWND, msg: u32, w: usize, l: isize) {
    // SAFETY: 窓ハンドルを渡すだけ。
    if let Ok(parent) = unsafe { GetParent(hwnd) } {
        send(parent, msg, w, l);
    }
}

/// 欄の窓クラス（yamy の `Register_focus`・`Register_target`）を登録する。
fn register_classes() -> Result<(), String> {
    // SAFETY: 引数なし（自分のモジュール）。
    let hinstance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
    let background = HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _);
    for (name, proc, cursor) in [
        (
            w!("mayuFocus"),
            focus_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            IDC_IBEAM,
        ),
        (w!("mayuTarget"), target_proc, IDC_ARROW),
    ] {
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proc),
            hInstance: hinstance.into(),
            // SAFETY: 標準のカーソル。
            hCursor: unsafe { LoadCursorW(None, cursor) }.unwrap_or_default(),
            hbrBackground: background,
            lpszClassName: name,
            ..Default::default()
        };
        // SAFETY: class は有効な WNDCLASSW。同じ名前を二度登録すると 0 が返るが、
        // その場合も既存のクラスで窓は作れる。
        unsafe { RegisterClassW(&class) };
    }
    Ok(())
}

// ---- キーを入れる欄（yamy の focus.cpp） ----

unsafe extern "system" fn focus_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            notify_parent(hwnd, WM_APP_NOTIFY_VKEY, w.0, l.0);
            LRESULT(0)
        }
        WM_CHAR | WM_DEADCHAR => LRESULT(0),
        WM_LBUTTONDOWN => {
            // SAFETY: 自分の窓。
            let _ = unsafe { SetFocus(Some(hwnd)) };
            LRESULT(0)
        }
        WM_SETFOCUS => {
            let rc = client_rect(hwnd);
            // SAFETY: 自分の窓にキャレットを出す。
            unsafe {
                let _ = CreateCaret(hwnd, None, 2, rc.bottom / 2);
                let _ = ShowCaret(Some(hwnd));
                let _ = SetCaretPos(rc.right / 2, rc.bottom / 4);
            }
            notify_parent(hwnd, WM_APP_NOTIFY_FOCUS, 1, hwnd.0 as isize);
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            // SAFETY: WM_SETFOCUS で出したキャレット。
            unsafe {
                let _ = HideCaret(Some(hwnd));
                let _ = DestroyCaret();
            }
            notify_parent(hwnd, WM_APP_NOTIFY_FOCUS, 0, hwnd.0 as isize);
            LRESULT(0)
        }
        WM_GETDLGCODE => LRESULT(DLGC_WANTALLKEYS as isize),
        // SAFETY: 引数はそのまま既定の処理へ。
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

// ---- 窓までドラッグする欄（yamy の target.cpp） ----

/// 的のカーソル。リソースに無ければ十字。
fn target_cursor() -> HCURSOR {
    // SAFETY: 自分のモジュールのリソース。無ければ失敗する。
    let own = unsafe { GetModuleHandleW(None) }.ok().and_then(|h| {
        unsafe { LoadCursorW(Some(h.into()), PCWSTR(CURSOR_TARGET as *const u16)) }.ok()
    });
    // SAFETY: 標準のカーソル。
    own.or_else(|| unsafe { LoadCursorW(None, IDC_CROSS) }.ok())
        .unwrap_or_default()
}

/// 窓の枠を反転する。もう一度呼ぶと元に戻る。
fn invert_frame(hwnd: HWND) {
    // SAFETY: 窓の DC を借りて描き、必ず返す。選び直したペンとブラシは元に戻す。
    unsafe {
        let hdc = GetWindowDC(Some(hwnd));
        if hdc.is_invalid() {
            return;
        }
        let rop2 = SetROP2(hdc, R2_XORPEN);
        if rop2 != 0 {
            let rc = window_rect(hwnd);
            let (width, height) = (rc.right - rc.left, rc.bottom - rc.top);
            let pen = SelectObject(hdc, GetStockObject(WHITE_PEN));
            let brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            for i in 0..3 {
                let _ = Rectangle(hdc, i, i, width - i, height - i);
            }
            SelectObject(hdc, pen);
            SelectObject(hdc, brush);
            SetROP2(hdc, windows::Win32::Graphics::Gdi::R2_MODE(rop2));
        }
        ReleaseDC(Some(hwnd), hdc);
    }
}

/// カーソルの下の窓を探すときの持ち回り。
struct PointWindow {
    p: POINT,
    hwnd: HWND,
    rc: RECT,
}

fn visible(hwnd: HWND) -> bool {
    // SAFETY: 窓ハンドルを渡すだけ。
    unsafe { IsWindowVisible(hwnd) }.as_bool()
}

/// `inner` が `outer` に収まっているか（yamy の `isRectInRect`）。
fn rect_in_rect(inner: &RECT, outer: &RECT) -> bool {
    outer.left <= inner.left
        && inner.right <= outer.right
        && outer.top <= inner.top
        && inner.bottom <= outer.bottom
}

/// 点を含む、見えている最初のトップレベルの窓で止まる。
unsafe extern "system" fn window_from_point(hwnd: HWND, l: LPARAM) -> BOOL {
    if visible(hwnd) {
        // SAFETY: lparam は under_cursor の PointWindow を指す。
        let pw = unsafe { &mut *(l.0 as *mut PointWindow) };
        let rc = window_rect(hwnd);
        // SAFETY: rc と p は有効。
        if unsafe { PtInRect(&rc, pw.p) }.as_bool() {
            pw.hwnd = hwnd;
            pw.rc = rc;
            return BOOL(0);
        }
    }
    BOOL(1)
}

/// 点を含む、見えている子の窓のうち、いまの窓の枠に収まるものに狭めていく。
unsafe extern "system" fn child_window_from_point(hwnd: HWND, l: LPARAM) -> BOOL {
    if visible(hwnd) {
        // SAFETY: lparam は under_cursor の PointWindow を指す。
        let pw = unsafe { &mut *(l.0 as *mut PointWindow) };
        let rc = window_rect(hwnd);
        // SAFETY: rc と p は有効。
        if unsafe { PtInRect(&rc, pw.p) }.as_bool() && rect_in_rect(&rc, &pw.rc) {
            pw.hwnd = hwnd;
            pw.rc = rc;
        }
    }
    BOOL(1)
}

/// カーソルの下の窓（いちばん内側の子まで）。
fn under_cursor() -> HWND {
    let mut pw = PointWindow {
        p: POINT::default(),
        hwnd: HWND::default(),
        // SAFETY: 引数なし。
        rc: window_rect(unsafe { GetDesktopWindow() }),
    };
    let l = LPARAM(&mut pw as *mut PointWindow as isize);
    // SAFETY: コールバックは呼んでいる間だけ pw を触る。
    unsafe {
        let _ = GetCursorPos(&mut pw.p);
        let _ = EnumWindows(Some(window_from_point), l);
        loop {
            let parent = pw.hwnd;
            if !EnumChildWindows(Some(pw.hwnd), Some(child_window_from_point), l).as_bool() {
                break;
            }
            if parent == pw.hwnd {
                break;
            }
        }
    }
    pw.hwnd
}

/// ドラッグ中に枠を反転している窓（無ければ 0）。欄の `GWLP_USERDATA` に置く。
fn pre_hwnd(hwnd: HWND) -> HWND {
    // SAFETY: 自分の窓。
    HWND(unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut _)
}

fn set_pre_hwnd(hwnd: HWND, pre: HWND) {
    // SAFETY: 自分の窓。
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, pre.0 as isize) };
}

fn repaint(hwnd: HWND) {
    // SAFETY: 自分の窓。
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, true);
        let _ = UpdateWindow(hwnd);
    }
}

unsafe extern "system" fn target_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: 引数なし。
    let dragging = unsafe { GetCapture() } == hwnd;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: 自分の窓。BeginPaint と EndPaint は対にする。
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                // ドラッグ中は、カーソルを持ち出したので欄は空にする
                if !dragging {
                    let rc = client_rect(hwnd);
                    let _ = DrawIcon(
                        hdc,
                        (rc.right - GetSystemMetrics(SM_CXICON)) / 2,
                        (rc.bottom - GetSystemMetrics(SM_CYICON)) / 2,
                        HICON(target_cursor().0),
                    );
                }
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if dragging {
                let now = under_cursor();
                let pre = pre_hwnd(hwnd);
                if now != pre {
                    if !pre.0.is_null() {
                        invert_frame(pre);
                    }
                    set_pre_hwnd(hwnd, now);
                    invert_frame(now);
                    notify_parent(hwnd, WM_APP_TARGET_NOTIFY, 0, now.0 as isize);
                }
                // SAFETY: カーソルを替えるだけ。
                unsafe { SetCursor(Some(target_cursor())) };
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            // SAFETY: 自分の窓がマウスを捕まえる。
            unsafe {
                SetCapture(hwnd);
                SetCursor(Some(target_cursor()));
            }
            repaint(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let pre = pre_hwnd(hwnd);
            if !pre.0.is_null() {
                invert_frame(pre);
            }
            set_pre_hwnd(hwnd, HWND::default());
            // SAFETY: WM_LBUTTONDOWN で捕まえたマウスを放す。
            let _ = unsafe { ReleaseCapture() };
            repaint(hwnd);
            LRESULT(0)
        }
        // SAFETY: 引数はそのまま既定の処理へ。
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

// ---- ダイアログ ----

unsafe extern "system" fn investigate_proc(dlg: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            // ここから先の WM_MOVE でログダイアログを動かす（作っている途中の WM_MOVE では動かさない。yamy と同じ）
            HWND_INVESTIGATE.store(dlg.0 as isize, Ordering::SeqCst);
            // SAFETY: 標準アイコン（`IDI_APPLICATION`）。
            if let Ok(icon) = unsafe { LoadIconW(None, IDI_APPLICATION) } {
                send(dlg, WM_SETICON, ICON_SMALL as usize, icon.0 as isize);
                send(dlg, WM_SETICON, ICON_BIG as usize, icon.0 as isize);
            }
            1
        }
        WM_MOVE => {
            // ログダイアログをすぐ下に付ける
            if HWND_INVESTIGATE.load(Ordering::SeqCst) == dlg.0 as isize
                && let Some(log) = log_dialog::hwnd()
            {
                let (rc1, rc2) = (window_rect(dlg), window_rect(log));
                // SAFETY: このスレッドで作ったダイアログの窓。
                let _ = unsafe {
                    MoveWindow(
                        log,
                        rc1.left,
                        rc1.bottom,
                        rc2.right - rc2.left,
                        rc2.bottom - rc2.top,
                        true,
                    )
                };
            }
            1
        }
        WM_COMMAND => {
            if loword(w) == IDOK {
                // SAFETY: ダイアログの窓。
                let _ = unsafe { ShowWindow(dlg, SW_HIDE) };
                1
            } else {
                0
            }
        }
        WM_CLOSE => {
            // SAFETY: ダイアログの窓。閉じても隠すだけ（yamy と同じ）。
            let _ = unsafe { ShowWindow(dlg, SW_HIDE) };
            1
        }
        WM_APP_NOTIFY_FOCUS => {
            if item(dlg, IDC_CUSTOM_SCANCODE).is_some_and(|h| h.0 as isize == l.0) {
                LOG_MODE.store(w.0 != 0, Ordering::Relaxed);
            }
            1
        }
        WM_APP_TARGET_NOTIFY => {
            investigate::identify_target(HWND(l.0 as *mut _));
            1
        }
        WM_APP_NOTIFY_VKEY => {
            let extended = l.0 & (1 << 24) != 0;
            let up = l.0 & (1 << 31) != 0;
            log!("{}", investigate::vkey_line(w.0 as u32, extended, up));
            1
        }
        WM_INVESTIGATE_SHOW => {
            let sw = SHOW_WINDOW_CMD(w.0 as i32);
            // SAFETY: ダイアログの窓。
            unsafe {
                let _ = ShowWindow(dlg, sw);
                if [
                    SW_SHOWNORMAL,
                    SW_SHOWMAXIMIZED,
                    SW_SHOW,
                    SW_RESTORE,
                    SW_SHOWDEFAULT,
                ]
                .contains(&sw)
                {
                    let _ = SetForegroundWindow(dlg);
                }
            }
            1
        }
        _ => 0,
    }
}
