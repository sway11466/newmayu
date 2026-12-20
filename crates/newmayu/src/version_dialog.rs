//! バージョン情報のダイアログ（yamy の `dlgversion.cpp`）。
//!
//! 起動時に隠したまま作り、トレイの「バージョン」で出し、「閉じる」で隠す。
//! 形は yamy の `mayu.rc` の `IDD_DIALOG_version` と同じ。
//! 「最新バージョンのダウンロード」は [`HOMEPAGE`] をブラウザで開いて隠す。
//!
//! yamy に無いもの：新しい版の確認（[`crate::update`]）。
//! - 「更新を自動で確認する」のオン／オフを `yamy.ini` の `checkUpdate` に覚える
//! - 「更新を確認」で別のスレッドから調べ、結果をボタンの右に出す。新しい版があれば「更新」を出す
//! - 「更新」で新しい版に入れ替える（[`crate::update_os::start_update`]）

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, ICON_BIG, ICON_SMALL, IDI_APPLICATION, LoadIconW, MINMAXINFO, PostMessageW,
    SW_HIDE, SW_SHOW, SW_SHOWNORMAL, SendMessageW, SetForegroundWindow, ShowWindow, WM_APP,
    WM_CLOSE, WM_COMMAND, WM_GETMINMAXINFO, WM_INITDIALOG, WM_NCDESTROY, WM_SETICON, WM_SIZE,
};
use windows::core::{HSTRING, PCWSTR};

use crate::dialog::*;
use crate::setting::Ini;
use crate::update::{self, Check, Version};
use crate::update_os;

const IDC_BUTTON_DOWNLOAD: i32 = 1401;
const IDC_STATIC_MAYU_ICON: i32 = 1402;
const IDC_EDIT_BUILT_BY: i32 = 1403;
const IDC_CHECK_AUTO_UPDATE: i32 = 1404;
const IDC_BUTTON_CHECK_UPDATE: i32 = 1405;
const IDC_STATIC_UPDATE: i32 = 1406;
const IDC_BUTTON_UPDATE: i32 = 1407;

/// 「更新を確認」の結果が届いた。lparam は `Box<Check>` を指す。
const WM_UPDATE_CHECKED: u32 = WM_APP + 30;

const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
/// 入りきらない文の終わりを「...」にする。
const SS_ENDELLIPSIS: u32 = 0x4000;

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
/// yamy の「built by ユーザー名@コンピューター名」は出さない（作った人の環境を配布物に入れない）。
fn text(version: &str, at: &str, compiler: &str, module: &str) -> String {
    [
        &format!("newmayu {version}"),
        &format!("  {HOMEPAGE}"),
        "",
        "Copyright (C) 2026,",
        "  sway",
        "",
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

/// 「更新を確認」の右に出す、調べた結果の文。
fn status_text(result: &Check) -> String {
    match result {
        Check::Newer(v) => format!("新しい版 {} があります", v.to_text()),
        Check::Latest => "最新の版です".to_string(),
        Check::Failed(reason) => format!("確認できませんでした：{reason}"),
    }
}

/// 版。ログの見出し（[`crate::log_dialog::banner`]）もこれを使う。
/// yamy の「(UNICODE)」は付けない（newmayu は Unicode のビルドしか無く、見分ける意味が無い）。
pub(crate) fn version() -> String {
    let debug = if cfg!(debug_assertions) {
        " (DEBUG)"
    } else {
        ""
    };
    format!("{}{debug}", env!("CARGO_PKG_VERSION"))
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
        (0, 0, 244, 212),
        "バージョン情報 - newmayu",
    );
    t.item(
        Class::Atom(BUTTON),
        "閉じる",
        IDOK,
        (136, 192, 50, 14),
        BS_DEFPUSHBUTTON | WS_TABSTOP,
    )
    .item(
        Class::Atom(BUTTON),
        "最新バージョンのダウンロード(&D)",
        IDC_BUTTON_DOWNLOAD,
        (32, 192, 100, 14),
        BS_PUSHBUTTON | WS_TABSTOP,
    )
    .item(
        Class::Atom(BUTTON),
        "更新を自動で確認する(&A)",
        IDC_CHECK_AUTO_UPDATE,
        (32, 156, 204, 10),
        BS_AUTOCHECKBOX | WS_TABSTOP,
    )
    .item(
        Class::Atom(BUTTON),
        "更新を確認(&C)",
        IDC_BUTTON_CHECK_UPDATE,
        (32, 172, 60, 14),
        BS_PUSHBUTTON | WS_TABSTOP,
    )
    .item(
        Class::Atom(STATIC),
        "",
        IDC_STATIC_UPDATE,
        (96, 174, 86, 10),
        SS_LEFT | SS_ENDELLIPSIS,
    )
    .item(
        Class::Atom(BUTTON),
        "更新(&U)",
        IDC_BUTTON_UPDATE,
        (186, 172, 50, 14),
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

/// 「更新を確認」: 別のスレッドで調べ、結果を [`WM_UPDATE_CHECKED`] で受け取る。
fn start_check(dlg: HWND) {
    if let Some(button) = item(dlg, IDC_BUTTON_CHECK_UPDATE) {
        // SAFETY: ダイアログの子。調べ終わるまで押せなくする。
        let _ = unsafe { EnableWindow(button, false) };
    }
    if let Some(status) = item(dlg, IDC_STATIC_UPDATE) {
        set_text(status, "確認しています…");
    }
    show_item(dlg, IDC_BUTTON_UPDATE, false);
    let target = dlg.0 as isize;
    std::thread::spawn(move || {
        let result = match Version::parse(env!("CARGO_PKG_VERSION")) {
            Some(current) => update::check(update_os::fetch_releases(), &current),
            None => Check::Failed("今の版の番号が読めない".to_string()),
        };
        let raw = Box::into_raw(Box::new(result));
        // SAFETY: 届けば受け取った側が Box に戻す。届かなければここで戻す。
        unsafe {
            if PostMessageW(
                Some(HWND(target as *mut _)),
                WM_UPDATE_CHECKED,
                WPARAM(0),
                LPARAM(raw as isize),
            )
            .is_err()
            {
                drop(Box::from_raw(raw));
            }
        }
    });
}

/// 調べた結果を出す。
fn show_check(dlg: HWND, result: &Check) {
    if let Some(status) = item(dlg, IDC_STATIC_UPDATE) {
        set_text(status, &status_text(result));
    }
    show_item(dlg, IDC_BUTTON_UPDATE, matches!(result, Check::Newer(_)));
    if let Some(button) = item(dlg, IDC_BUTTON_CHECK_UPDATE) {
        // SAFETY: ダイアログの子。
        let _ = unsafe { EnableWindow(button, true) };
    }
}

fn show_item(dlg: HWND, id: i32, on: bool) {
    if let Some(h) = item(dlg, id) {
        // SAFETY: ダイアログの子。
        let _ = unsafe { ShowWindow(h, if on { SW_SHOW } else { SW_HIDE }) };
    }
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
                        env!("NEWMAYU_BUILT_AT"),
                        env!("NEWMAYU_COMPILER"),
                        &module_path(),
                    ),
                );
            }
            if let Some(chk) = item(dlg, IDC_CHECK_AUTO_UPDATE) {
                let on = Ini::beside_exe().is_ok_and(|ini| ini.check_update());
                send(chk, BM_SETCHECK, usize::from(on), 0);
            }
            show_item(dlg, IDC_BUTTON_UPDATE, false);
            let mut layout = Box::new(Layout::new(dlg));
            use Origin::*;
            layout.add(dlg, IDC_STATIC_MAYU_ICON, Near, Near, Near, Near);
            layout.add(dlg, IDC_EDIT_BUILT_BY, Near, Near, Far, Far);
            layout.add(dlg, IDC_CHECK_AUTO_UPDATE, Near, Far, Far, Far);
            layout.add(dlg, IDC_BUTTON_CHECK_UPDATE, Near, Far, Near, Far);
            layout.add(dlg, IDC_STATIC_UPDATE, Near, Far, Far, Far);
            layout.add(dlg, IDC_BUTTON_UPDATE, Far, Far, Far, Far);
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
            IDC_CHECK_AUTO_UPDATE => {
                if let (Some(chk), Ok(ini)) = (item(dlg, IDC_CHECK_AUTO_UPDATE), Ini::beside_exe())
                {
                    ini.set_check_update(send(chk, BM_GETCHECK, 0, 0) == 1);
                }
                1
            }
            IDC_BUTTON_CHECK_UPDATE => {
                start_check(dlg);
                1
            }
            IDC_BUTTON_UPDATE => {
                // 失敗したときは通知とログで知らせる（update_os::start_update）
                if let Some(status) = item(dlg, IDC_STATIC_UPDATE) {
                    set_text(status, "更新しています…");
                }
                show_item(dlg, IDC_BUTTON_UPDATE, false);
                update_os::start_update();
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
        WM_UPDATE_CHECKED => {
            // SAFETY: start_check が Box::into_raw で渡したもの。受け取るのは 1 回だけ。
            let result = unsafe { Box::from_raw(l.0 as *mut Check) };
            show_check(dlg, &result);
            1
        }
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
    fn version_has_no_unicode_mark() {
        assert!(!version().contains("UNICODE"));
    }

    #[test]
    fn status_text_shows_newer_version() {
        let found = Check::Newer(Version::parse("0.3.0").unwrap());
        assert_eq!(status_text(&found), "新しい版 0.3.0 があります");
    }

    #[test]
    fn status_text_says_latest() {
        assert_eq!(status_text(&Check::Latest), "最新の版です");
    }

    #[test]
    fn status_text_shows_failure_reason() {
        let failed = Check::Failed("つながらない".to_string());
        assert_eq!(status_text(&failed), "確認できませんでした：つながらない");
    }

    #[test]
    fn text_follows_the_layout_of_yamy() {
        let t = text(
            "0.2.0",
            "Dec  6 2026 12:00:00",
            "rustc 1.90.0",
            r"C:\newmayu\newmayu.exe",
        );
        let lines: Vec<&str> = t.split("\r\n").collect();
        assert_eq!(lines[0], "newmayu 0.2.0");
        assert_eq!(lines[1], format!("  {HOMEPAGE}"));
        assert_eq!(lines[3..5], ["Copyright (C) 2026,", "  sway"]);
        assert_eq!(lines[6..8], ["  Dec  6 2026 12:00:00", "  rustc 1.90.0"]);
        assert_eq!(lines[9], r"  C:\newmayu\newmayu.exe");
        assert_eq!(lines[11], "This program derived from");
        assert_eq!(lines[12], "  YAMY");
        assert_eq!(lines[16], "  窓使いの憂鬱");
        assert_eq!(lines.len(), 20);
        assert!(!t.contains("built by"));
    }
}
