//! タッチパッドに指が触れているか（`T-` `TS-`。yamy の ts4mayu に当たる）。
//!
//! yamy は Synaptics / Cirque のドライバーに聞くが、newmayu は高精度タッチパッド
//! （Windows 標準のドライバーで動くタッチパッド）だけを Raw Input で読む。
//!
//! `def option sts4mayu` か `cts4mayu` がある設定を初めて読んだときに、メッセージ専用窓を持つ
//! スレッドを起こす。指が触れた・全部離れたの変わり目だけを、[`configure`] に渡された関数へ知らせる。

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_STATUS_SUCCESS, HidP_GetUsages, HidP_Input, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RID_INPUT, RIDEV_INPUTSINK, RIDI_PREPARSEDDATA, RIM_TYPEHID, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
    RegisterClassW, WINDOW_EX_STYLE, WM_INPUT, WNDCLASSW,
};
use windows::core::w;

/// HID の「デジタイザー」のページと、その中の「タッチパッド」「指先が触れている」。
const USAGE_PAGE_DIGITIZER: u16 = 0x0d;
const USAGE_TOUCH_PAD: u16 = 0x05;
const USAGE_TIP_SWITCH: u16 = 0x42;

/// `def option sts4mayu` / `cts4mayu`。
static ENABLED: AtomicBool = AtomicBool::new(false);
static START: Once = Once::new();

/// 触れているかを追う。変わり目だけを返す。
#[derive(Debug, Default)]
pub struct Tracker {
    touching: bool,
}

impl Tracker {
    pub const fn new() -> Self {
        Tracker { touching: false }
    }

    /// タッチパッドの報告 1 つ。`tip` は、その報告の中に触れている指があるか。
    /// 状態が変わったら、新しい状態を返す。
    pub fn feed(&mut self, tip: bool) -> Option<bool> {
        if self.touching == tip {
            return None;
        }
        self.touching = tip;
        Some(tip)
    }
}

/// 押されているボタンの一覧（HID の Usage）に、触れている指があるか。
pub fn has_tip(usages: &[u16]) -> bool {
    usages.contains(&USAGE_TIP_SWITCH)
}

/// 読み込んだ設定の `def option sts4mayu` / `cts4mayu` を効かせる。
/// `sink` は、指が触れた（true）・全部離れた（false）ときに、タッチパッドのスレッドから呼ばれる。
pub fn configure(enabled: bool, sink: fn(bool)) {
    ENABLED.store(enabled, Ordering::Relaxed);
    if enabled {
        START.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("touchpad".into())
                .spawn(move || run(sink));
        });
    }
}

thread_local! {
    static TRACKER: RefCell<Tracker> = const { RefCell::new(Tracker::new()) };
    /// このスレッドの知らせ先。
    static SINK: RefCell<Option<fn(bool)>> = const { RefCell::new(None) };
    /// 機器ごとの、報告の読み方（HID の preparsed data）。
    static PREPARSED: RefCell<HashMap<isize, Vec<u64>>> = RefCell::new(HashMap::new());
}

/// メッセージ専用窓を作り、タッチパッドの Raw Input を受け続ける。
fn run(sink: fn(bool)) {
    SINK.with(|s| *s.borrow_mut() = Some(sink));
    let class_name = w!("newmayu_touchpad");
    // SAFETY: 自プロセスのモジュールハンドル。
    let Ok(hinstance) = (unsafe { GetModuleHandleW(None) }) else {
        return;
    };
    let class = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: class_name,
        ..Default::default()
    };
    // SAFETY: class は有効な WNDCLASSW。
    unsafe { RegisterClassW(&class) };
    // SAFETY: 登録済みのクラス名。メッセージ専用窓。
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!(""),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinstance.into()),
            None,
        )
    };
    let Ok(hwnd) = hwnd else {
        crate::log!("タッチパッド: 窓を作れない");
        return;
    };
    // 前面でなくても受け取る
    let device = RAWINPUTDEVICE {
        usUsagePage: USAGE_PAGE_DIGITIZER,
        usUsage: USAGE_TOUCH_PAD,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    };
    // SAFETY: device は有効な RAWINPUTDEVICE。
    if unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }.is_err() {
        crate::log!("タッチパッド: Raw Input に登録できない");
        return;
    }
    let mut msg = MSG::default();
    // SAFETY: msg は有効な MSG。
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        // SAFETY: GetMessageW が埋めた MSG。
        unsafe { DispatchMessageW(&msg) };
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_INPUT && ENABLED.load(Ordering::Relaxed) {
        let changed = read_tip(HRAWINPUT(lparam.0 as *mut c_void))
            .and_then(|tip| TRACKER.with(|t| t.borrow_mut().feed(tip)));
        if let Some(touching) = changed {
            SINK.with(|s| {
                if let Some(sink) = *s.borrow() {
                    sink(touching);
                }
            });
        }
    }
    // SAFETY: 引数はそのまま既定の処理へ渡す（WM_INPUT の後始末も既定の処理がする）。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// `WM_INPUT` の中身から、触れている指があるかを読む。タッチパッドの報告でなければ `None`。
fn read_tip(handle: HRAWINPUT) -> Option<bool> {
    let header = size_of::<RAWINPUTHEADER>() as u32;
    let mut size = 0u32;
    // SAFETY: 大きさだけを聞く。
    unsafe { GetRawInputData(handle, RID_INPUT, None, &mut size, header) };
    if size == 0 {
        return None;
    }
    // RAWINPUT の境界に合うよう、u64 の列で持つ
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    // SAFETY: buf は size バイト以上ある。
    let got = unsafe {
        GetRawInputData(
            handle,
            RID_INPUT,
            Some(buf.as_mut_ptr().cast()),
            &mut size,
            header,
        )
    };
    if got == u32::MAX || got == 0 {
        return None;
    }
    // SAFETY: GetRawInputData が埋めた RAWINPUT。
    let raw = unsafe { &*buf.as_ptr().cast::<RAWINPUT>() };
    if raw.header.dwType != RIM_TYPEHID.0 {
        return None;
    }
    // SAFETY: dwType が HID なので、共用体は hid。
    let hid = unsafe { &raw.data.hid };
    let (report_size, count) = (hid.dwSizeHid as usize, hid.dwCount as usize);
    if report_size == 0 || count == 0 {
        return None;
    }
    // SAFETY: bRawData から dwSizeHid × dwCount バイトが続く（buf の中）。
    let reports = unsafe { std::slice::from_raw_parts(hid.bRawData.as_ptr(), report_size * count) };
    let device = raw.header.hDevice;
    PREPARSED.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = device.0 as isize;
        if let std::collections::hash_map::Entry::Vacant(slot) = cache.entry(key) {
            let mut size = 0u32;
            // SAFETY: 大きさだけを聞く。
            unsafe { GetRawInputDeviceInfoW(Some(device), RIDI_PREPARSEDDATA, None, &mut size) };
            if size == 0 {
                return None;
            }
            let mut data = vec![0u64; (size as usize).div_ceil(8)];
            // SAFETY: data は size バイト以上ある。
            let got = unsafe {
                GetRawInputDeviceInfoW(
                    Some(device),
                    RIDI_PREPARSEDDATA,
                    Some(data.as_mut_ptr().cast()),
                    &mut size,
                )
            };
            if got == u32::MAX || got == 0 {
                return None;
            }
            slot.insert(data);
        }
        let preparsed = PHIDP_PREPARSED_DATA(cache.get(&key)?.as_ptr() as isize);
        let mut tip = false;
        for report in reports.chunks_exact(report_size) {
            // HidP_GetUsages は書き換えない報告も &mut で受ける
            let mut report = report.to_vec();
            let mut usages = [0u16; 64];
            let mut len = usages.len() as u32;
            // SAFETY: usages は len 個ぶんある。report は 1 つの報告。
            let status = unsafe {
                HidP_GetUsages(
                    HidP_Input,
                    USAGE_PAGE_DIGITIZER,
                    Some(0),
                    usages.as_mut_ptr(),
                    &mut len,
                    preparsed,
                    &mut report,
                )
            };
            if status == HIDP_STATUS_SUCCESS {
                tip |= has_tip(&usages[..len as usize]);
            }
        }
        Some(tip)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_change_is_reported() {
        let mut t = Tracker::new();
        assert_eq!(t.feed(false), None);
        assert_eq!(t.feed(true), Some(true));
        assert_eq!(t.feed(true), None);
        assert_eq!(t.feed(false), Some(false));
        assert_eq!(t.feed(false), None);
    }

    #[test]
    fn a_finger_touches_when_the_tip_switch_is_on() {
        assert!(!has_tip(&[]));
        // 0x47 は「触れ方が確か」の印。指が触れているかではない
        assert!(!has_tip(&[0x47]));
        assert!(has_tip(&[0x47, 0x42]));
    }
}
