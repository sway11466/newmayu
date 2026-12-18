//! バージョン情報のダイアログ（yamy の `dlgversion.cpp`）。
//!
//! 起動時に隠したまま作り、トレイの「バージョン」で出し、「閉じる」で隠す。
//! 形は yamy の `mayu.rc` の `IDD_DIALOG_version` と同じ。
//! 「最新バージョンのダウンロード」は [`HOMEPAGE`] をブラウザで開いて隠す。

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, ICON_BIG, ICON_SMALL, IDI_APPLICATION, LoadIconW, MINMAXINFO, SW_HIDE, SW_SHOW,
    SW_SHOWNORMAL, SendMessageW, SetForegroundWindow, ShowWindow, WM_CLOSE, WM_COMMAND,
    WM_GETMINMAXINFO, WM_INITDIALOG, WM_NCDESTROY, WM_SETICON, WM_SIZE,
};
use windows::core::{HSTRING, PCWSTR};

use crate::dialog::*;

const IDC_BUTTON_DOWNLOAD: i32 = 1401;
const IDC_STATIC_MAYU_ICON: i32 = 1402;
const IDC_EDIT_BUILT_BY: i32 = 1403;

/// newmayu の配布元。画面に出し、「最新バージョンのダウンロード」で開く。
pub const HOMEPAGE: &str = "https://github.com/sway11466/newmayu";

const STM_SETICON: u32 = 0x170;
/// exe のアイコン（res/newmayu.rc）。
const ICON_MAYU: usize = 1;

/// ダイアログの窓（無ければ 0）。
static HWND_VERSION: AtomicIsize = AtomicIsize::new(0);

fn dlg() -> Option<HWND> {
    match HWND_VERSION.load(Ordering::SeqCst) {
        0 => None,
        h => Some(HWND(h as *mut _)),
    }
}

/// 画面に出す文面（yamy の `IDS_version` の並び）。
fn text(version: &str, who: &str, at: &str, compiler: &str, module: &str) -> String {
    [
        &format!("newmayu {version}"),
        &format!("  {HOMEPAGE}"),
        "",
        "Copyright (C) 2026,",
        "  sway",
        "",
        &format!("built by {who}"),
        &format!("  {at}"),
        &format!("  {compiler}"),
        "",
        &format!("  {module}"),
        "",
        "This program derived from",
        "  YAMY",
        "    http://yamy.sourceforge.jp/",
        "  Copyright (C) 2009,",
        "    KOBAYASHI Yoshiaki <gimy@users.sourceforge.jp>",
        "  窓使いの憂鬱",
        "    http://mayu.sourceforge.net/",
        "  Copyright (C) 1999-2005,",
        "    TAGA Nayuta <nayuta@users.sourceforge.net>",
    ]
    .join("\r\n")
}

/// 版。ログの見出し（[`crate::log_dialog::banner`]）もこれを使う。
pub(crate) fn version() -> String {
    let debug = if cfg!(debug_assertions) {
        " (DEBUG)"
    } else {
        ""
    };
    format!("{}{debug} (UNICODE)", env!("CARGO_PKG_VERSION"))
}

/// 自分の exe のパス。ログの見出しもこれを使う。
pub(crate) fn module_path() -> String {
    let mut buf = [0u16; 260 * 4];
    // SAFETY: 書き込み先は配列。自分のモジュール。
    let n = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// ダイアログを隠したまま作る。メッセージループを回すスレッドで呼ぶ。
pub fn create() -> Result<(), String> {
    let mut t = Template::new(
        DS_CENTERMOUSE | WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME,
        (0, 0, 244, 180),
        "バージョン情報 - newmayu",
    );
    t.item(
        Class::Atom(BUTTON),
        "閉じる",
        IDOK,
        (136, 160, 50, 14),
        BS_DEFPUSHBUTTON | WS_TABSTOP,
    )
    .item(
        Class::Atom(BUTTON),
        "最新バージョンのダウンロード(&D)",
        IDC_BUTTON_DOWNLOAD,
        (32, 160, 100, 14),
        BS_PUSHBUTTON | WS_TABSTOP,
    )
    .item(
        Class::Atom(STATIC),
        "",
        IDC_STATIC_MAYU_ICON,
        (8, 20, 20, 20),
        SS_ICON,
    )
    .item(
        Class::Atom(EDIT),
        "",
        IDC_EDIT_BUILT_BY,
        (32, 8, 204, 144),
        ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | WS_TABSTOP,
    );
    let hwnd = t
        .create(version_proc, LPARAM(0))
        .ok_or("バージョン情報のダイアログを作れない")?;
    HWND_VERSION.store(hwnd.0 as isize, Ordering::SeqCst);
    Ok(())
}

/// ダイアログを壊す。
pub fn destroy() {
    if let Some(h) = dlg() {
        HWND_VERSION.store(0, Ordering::SeqCst);
        // SAFETY: create で作った窓。作ったスレッドから呼ぶ。
        let _ = unsafe { DestroyWindow(h) };
    }
}

/// メッセージループの `IsDialogMessage` に渡す窓。
pub fn hwnd() -> Option<HWND> {
    dlg()
}

/// トレイの「バージョン」: 出して前に持ってくる（yamy と同じ）。
pub fn show() {
    if let Some(h) = dlg() {
        // SAFETY: ダイアログの窓。
        unsafe {
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
        }
    }
}

fn send(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: hwnd はダイアログかその子。
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(w)), Some(LPARAM(l))) }.0
}

fn hide(dlg: HWND) {
    // SAFETY: ダイアログの窓。閉じても隠すだけ。
    let _ = unsafe { ShowWindow(dlg, SW_HIDE) };
}

unsafe extern "system" fn version_proc(dlg: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            // SAFETY: 標準アイコン（`IDI_APPLICATION`）。
            if let Ok(icon) = unsafe { LoadIconW(None, IDI_APPLICATION) } {
                send(dlg, WM_SETICON, ICON_SMALL as usize, icon.0 as isize);
                send(dlg, WM_SETICON, ICON_BIG as usize, icon.0 as isize);
            }
            // SAFETY: 自分のモジュールのリソース。無ければ失敗して、欄は空のまま。
            let own = unsafe { GetModuleHandleW(None) }.ok().and_then(|h| {
                unsafe { LoadIconW(Some(h.into()), PCWSTR(ICON_MAYU as *const u16)) }.ok()
            });
            if let (Some(icon), Some(h)) = (own, item(dlg, IDC_STATIC_MAYU_ICON)) {
                send(h, STM_SETICON, icon.0 as usize, 0);
            }
            if let Some(edit) = item(dlg, IDC_EDIT_BUILT_BY) {
                set_text(
                    edit,
                    &text(
                        &version(),
                        env!("NEWMAYU_BUILT_WHO"),
                        env!("NEWMAYU_BUILT_AT"),
                        env!("NEWMAYU_COMPILER"),
                        &module_path(),
                    ),
                );
            }
            let mut layout = Box::new(Layout::new(dlg));
            use Origin::*;
            layout.add(dlg, IDC_STATIC_MAYU_ICON, Near, Near, Near, Near);
            layout.add(dlg, IDC_EDIT_BUILT_BY, Near, Near, Far, Far);
            layout.add(dlg, IDC_BUTTON_DOWNLOAD, Center, Far, Center, Far);
            layout.add(dlg, IDOK, Center, Far, Center, Far);
            set_state(dlg, layout);
            1
        }
        WM_COMMAND => match loword(w) {
            IDOK => {
                hide(dlg);
                1
            }
            IDC_BUTTON_DOWNLOAD => {
                // SAFETY: 文字列は呼んでいる間生きている。
                unsafe {
                    ShellExecuteW(
                        None,
                        PCWSTR::null(),
                        &HSTRING::from(HOMEPAGE),
                        PCWSTR::null(),
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    )
                };
                hide(dlg);
                1
            }
            _ => 0,
        },
        WM_SIZE => {
            if let Some(layout) = state::<Layout>(dlg) {
                layout.resize((l.0 & 0xFFFF) as i32, ((l.0 >> 16) & 0xFFFF) as i32);
            }
            1
        }
        WM_GETMINMAXINFO => {
            if let Some(layout) = state::<Layout>(dlg) {
                // SAFETY: WM_GETMINMAXINFO の lparam は MINMAXINFO を指す。
                layout.limit(unsafe { &mut *(l.0 as *mut MINMAXINFO) });
            }
            1
        }
        WM_CLOSE => {
            hide(dlg);
            1
        }
        WM_NCDESTROY => {
            drop_state::<Layout>(dlg);
            0
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_follows_the_layout_of_yamy() {
        let t = text(
            "0.2.0 (UNICODE)",
            "me@pc",
            "Dec  6 2026 12:00:00",
            "rustc 1.90.0",
            r"C:\newmayu\newmayu.exe",
        );
        let lines: Vec<&str> = t.split("\r\n").collect();
        assert_eq!(lines[0], "newmayu 0.2.0 (UNICODE)");
        assert_eq!(lines[1], format!("  {HOMEPAGE}"));
        assert_eq!(lines[3..5], ["Copyright (C) 2026,", "  sway"]);
        assert_eq!(
            lines[6..9],
            ["built by me@pc", "  Dec  6 2026 12:00:00", "  rustc 1.90.0"]
        );
        assert_eq!(lines[10], r"  C:\newmayu\newmayu.exe");
        assert_eq!(lines[12], "This program derived from");
        assert_eq!(lines[13], "  YAMY");
        assert_eq!(lines[17], "  窓使いの憂鬱");
        assert_eq!(lines.len(), 21);
    }
}
