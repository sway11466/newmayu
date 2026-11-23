//! キーボードの絵の窓（doc/backlog.md feature-22。yamy に無い）。
//!
//! 物理キーボードの絵の上に、選んだキーマップでの割り当てを出す。何を出すかは [`crate::keyview`]、
//! キーの位置は [`crate::layout`] が決め、ここは描くだけ。
//!
//! 窓は専用のスレッドで作り、そこでメッセージループを回す（案内の窓と同じ。フックを処理する
//! メインスレッドを描画で止めないため）。閉じるとスレッドも終わり、次に開くときに立て直す。
//!
//! - 上: キーマップの選択、区画（真ん中の区画・テンキー）の有無。標準の部品
//! - 中: キーボードの絵。自前で描く
//! - 下: マウスを載せたキー・クリックしたキーの説明。項目ごとの欄に出す

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, COLOR_BTNFACE, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_TOP, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint,
    FillRect, GetSysColorBrush, HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect, PAINTSTRUCT, PS_SOLID,
    Rectangle, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HMENU,
    IDC_ARROW, IsDialogMessageW, IsIconic, LoadCursorW, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SendMessageW,
    SetForegroundWindow, SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_APP, WM_COMMAND, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEMOVE,
    WM_PAINT, WM_SETFONT, WNDCLASSW, WS_CAPTION, WS_CLIPCHILDREN, WS_MINIMIZEBOX, WS_OVERLAPPED,
    WS_SYSMENU,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::keyview::{self, CapScene, Detail, Shown, Tone};
use crate::layout::{self, Layout, Rect, Show};
use crate::log;
use crate::model::{Config, KeymapId};

// ---- 外からの窓口 ----

/// いま読み込まれている設定。メインスレッドが読み込むたびに置き、窓のスレッドが取り出す。
static CONFIG: Mutex<Option<Arc<Config>>> = Mutex::new(None);
/// 窓（無ければ 0）。
static VIEW_HWND: AtomicIsize = AtomicIsize::new(0);
/// 窓のスレッドが動いているか。
static RUNNING: AtomicBool = AtomicBool::new(false);

/// 設定が変わったので絵を作り直す。
const WM_REFRESH: u32 = WM_APP + 1;
/// 窓を前に出す。
const WM_SHOWME: u32 = WM_APP + 2;
/// `TrackMouseEvent` の離れた通知。
const WM_MOUSELEAVE: u32 = 0x02A3;

fn post(msg: u32) {
    let h = VIEW_HWND.load(Ordering::SeqCst);
    if h != 0 {
        // SAFETY: 窓へ知らせるだけ。窓が無くなっていれば失敗するだけ。
        let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), msg, WPARAM(0), LPARAM(0)) };
    }
}

/// 読み込んだ設定を知らせる。窓が出ていれば絵を作り直す。どのスレッドからでも呼べる。
pub fn set_config(config: &Config) {
    if let Ok(mut c) = CONFIG.lock() {
        *c = Some(Arc::new(config.clone()));
    }
    post(WM_REFRESH);
}

/// 窓を出す。出ていれば前に出す。どのスレッドからでも呼べる。
pub fn show() {
    if RUNNING.swap(true, Ordering::SeqCst) {
        post(WM_SHOWME);
        return;
    }
    thread::spawn(|| {
        if let Err(e) = ui_thread() {
            log!("キーボードの窓を出せない: {e}");
        }
        VIEW_HWND.store(0, Ordering::SeqCst);
        RUNNING.store(false, Ordering::SeqCst);
    });
}

fn current_config() -> Option<Arc<Config>> {
    CONFIG.lock().ok().and_then(|c| c.clone())
}

// ---- 大きさ（96 dpi でのピクセル） ----

/// 絵の長さの単位（文字キーの幅の 1/4）1 つ分。
const Q: i32 = 11;
const MARGIN: i32 = 12;
/// 上の部品の段の高さ。
const BAR_H: i32 = 24;
/// 絵と説明の間。
const GAP: i32 = 8;
/// 説明の段（欄）の高さ。
const DETAIL_H: i32 = 24;
/// 欄の名前と欄の間。
const FIELD_LABEL_GAP: i32 = 4;
/// 欄と次の欄の名前の間。
const FIELD_GAP: i32 = 10;
/// 欄の中の文字の左の余白。
const FIELD_PAD: i32 = 6;

const LABEL_W: i32 = 70;
const COMBO_W: i32 = 240;
const COMBO_DROP_H: i32 = 300;
const NAV_W: i32 = 150;
const NUMPAD_W: i32 = 90;
const BAR_GAP: i32 = 16;

fn scale(v: i32, dpi: u32) -> i32 {
    v * dpi as i32 / 96
}

/// 絵の左上（クライアント座標）。
fn picture_origin(dpi: u32) -> (i32, i32) {
    (scale(MARGIN, dpi), scale(MARGIN + BAR_H + MARGIN, dpi))
}

/// クライアント領域の大きさ。`size` は絵の大きさ（絵の長さの単位）。
pub fn client_size(size: (i32, i32), dpi: u32) -> (i32, i32) {
    let q = scale(Q, dpi);
    let (ox, oy) = picture_origin(dpi);
    let bar = scale(
        MARGIN + LABEL_W + COMBO_W + BAR_GAP + NAV_W + BAR_GAP + NUMPAD_W + MARGIN,
        dpi,
    );
    (
        (ox + size.0 * q + scale(MARGIN, dpi)).max(bar),
        oy + size.1 * q + scale(GAP + DETAIL_H + MARGIN, dpi),
    )
}

// ---- 描画 ----

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

const TEXT: COLORREF = rgb(26, 26, 26);
const TEXT_DIM: COLORREF = rgb(110, 110, 110);
const BORDER: COLORREF = rgb(160, 160, 160);
const BORDER_EMPH: COLORREF = rgb(0, 0, 0);
const FILL_PLAIN: COLORREF = rgb(255, 255, 255);
const FILL_OWN: COLORREF = rgb(207, 230, 255);
const BORDER_OWN: COLORREF = rgb(74, 144, 217);
const FILL_INHERITED: COLORREF = rgb(226, 226, 226);
const MARK: COLORREF = rgb(217, 115, 13);

/// マークの直径。
const MARK_PX: i32 = 10;

/// 説明の欄。名前、名前の幅、欄の幅（0 は残りを分ける割合で決める）、残りを分ける割合。
const FIELDS: [(&str, i32, i32, i32); 4] = [
    ("物理キー", 52, 44, 0),
    ("スキャンコード", 84, 92, 0),
    ("割り当て", 52, 0, 2),
    ("方式", 30, 0, 3),
];

/// 描くのに使うフォント。
pub struct Fonts {
    /// 部品、説明、割り当ての無いキーの刻印。
    ui: HFONT,
    /// 割り当てのあるキーの左上に小さく出す刻印。
    small: HFONT,
    /// 割り当て先のキーの名前。
    bold: HFONT,
}

impl Fonts {
    pub fn new(dpi: u32) -> Fonts {
        let make = |px: i32, weight: i32| {
            // SAFETY: フォント名は NUL 終端の定数。
            unsafe {
                CreateFontW(
                    -scale(px, dpi),
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    Default::default(),
                    Default::default(),
                    Default::default(),
                    0,
                    w!("Yu Gothic UI"),
                )
            }
        };
        Fonts {
            ui: make(12, 400),
            small: make(10, 400),
            bold: make(13, 700),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.ui, self.small, self.bold] {
            // SAFETY: CreateFontW が作ったもの。
            let _ = unsafe { DeleteObject(HGDIOBJ(f.0)) };
        }
    }
}

/// 描く内容。
pub struct Picture<'a> {
    pub scene: &'a [CapScene],
    /// 絵の大きさ（絵の長さの単位）。
    pub size: (i32, i32),
    pub dpi: u32,
    pub fonts: &'a Fonts,
    /// マウスが載っているキー。
    pub hot: Option<usize>,
    /// クリックで選んだキー。
    pub picked: Option<usize>,
    /// 下の欄に出す説明。どのキーも選ばれていなければ `None`（欄は空で出す）。
    pub detail: Option<&'a Detail>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// クライアント領域の全部を描く（背景、絵、説明）。
pub fn paint(dc: HDC, pic: &Picture) {
    let dpi = pic.dpi;
    let (cw, ch) = client_size(pic.size, dpi);
    let q = scale(Q, dpi);
    let (ox, oy) = picture_origin(dpi);
    // SAFETY: dc は呼び出し側が持つ有効な DC。作った GDI オブジェクトはここで選び直して消す。
    unsafe {
        let all = RECT {
            left: 0,
            top: 0,
            right: cw,
            bottom: ch,
        };
        FillRect(dc, &all, GetSysColorBrush(COLOR_BTNFACE));
        SetBkMode(dc, TRANSPARENT);
        for (i, cap) in pic.scene.iter().enumerate() {
            let emph = pic.hot == Some(i) || pic.picked == Some(i);
            paint_cap(dc, cap, pic.fonts, (ox, oy), q, dpi, emph);
        }
        let area = RECT {
            left: ox,
            top: oy + pic.size.1 * q + scale(GAP, dpi),
            right: cw - scale(MARGIN, dpi),
            bottom: oy + pic.size.1 * q + scale(GAP + DETAIL_H, dpi),
        };
        paint_detail(dc, pic.detail, pic.fonts, area, dpi);
    }
}

/// 説明の段。名前の付いた欄を横に並べる。欄の位置はキーを移っても変わらない。
///
/// # Safety
/// `dc` は有効な DC。
unsafe fn paint_detail(dc: HDC, detail: Option<&Detail>, fonts: &Fonts, area: RECT, dpi: u32) {
    let s = |v: i32| scale(v, dpi);
    let fixed: i32 = FIELDS
        .iter()
        .map(|(_, label, w, _)| label + FIELD_LABEL_GAP + w)
        .sum::<i32>()
        + FIELD_GAP * (FIELDS.len() as i32 - 1);
    let rest = (area.right - area.left - s(fixed)).max(0);
    let shares: i32 = FIELDS.iter().map(|f| f.3).sum();
    let values: [&str; 4] = match detail {
        Some(d) => [&d.legend, &d.scan, &d.assigned, &d.method],
        None => [""; 4],
    };
    let tone = detail.map_or(Tone::Plain, |d| d.tone);
    let line = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
    // SAFETY: 呼び出し側の約束で dc は有効。作ったペンとブラシは選び直してから消す。
    unsafe {
        let old = SelectObject(dc, HGDIOBJ(fonts.ui.0));
        let (top, bottom) = (area.top, area.bottom);
        let mut x = area.left;
        for (i, (name, label_w, w, share)) in FIELDS.iter().enumerate() {
            let mut label = RECT {
                left: x,
                top,
                right: x + s(*label_w),
                bottom,
            };
            SetTextColor(dc, TEXT_DIM);
            DrawTextW(dc, &mut wide(name), &mut label, line);
            x = label.right + s(FIELD_LABEL_GAP);
            let w = if *share == 0 {
                s(*w)
            } else {
                rest * share / shares
            };
            // 割り当てと方式の欄は、キーの絵と同じ色分けにする
            let (fill, border, text) = match (i >= 2, tone) {
                (true, Tone::Own) => (FILL_OWN, BORDER_OWN, TEXT),
                (true, Tone::Inherited) => (FILL_INHERITED, BORDER, TEXT_DIM),
                _ => (FILL_PLAIN, BORDER, TEXT),
            };
            let pen = CreatePen(PS_SOLID, 1, border);
            let brush = CreateSolidBrush(fill);
            let old_pen = SelectObject(dc, HGDIOBJ(pen.0));
            let old_brush = SelectObject(dc, HGDIOBJ(brush.0));
            let _ = Rectangle(dc, x, top, x + w, bottom);
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
            let _ = DeleteObject(HGDIOBJ(pen.0));
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let mut value = RECT {
                left: x + s(FIELD_PAD),
                top,
                right: x + w - s(FIELD_PAD),
                bottom,
            };
            // 空の文字列を DrawTextW に渡すと落ちる
            if !values[i].is_empty() {
                SetTextColor(dc, text);
                DrawTextW(dc, &mut wide(values[i]), &mut value, line);
            }
            x += w + s(FIELD_GAP);
        }
        SelectObject(dc, old);
    }
}

/// キー 1 つ。四角は隣と 1 ピクセルずつ空ける。
///
/// # Safety
/// `dc` は有効な DC。
unsafe fn paint_cap(
    dc: HDC,
    cap: &CapScene,
    fonts: &Fonts,
    (ox, oy): (i32, i32),
    q: i32,
    dpi: u32,
    emph: bool,
) {
    let (fill, border, text) = match cap.tone {
        Tone::Plain => (FILL_PLAIN, BORDER, TEXT),
        Tone::Own => (FILL_OWN, BORDER_OWN, TEXT),
        Tone::Inherited => (FILL_INHERITED, BORDER, TEXT_DIM),
    };
    let border = if emph { BORDER_EMPH } else { border };
    let px = |r: &Rect| RECT {
        left: ox + r.x * q + 1,
        top: oy + r.y * q + 1,
        right: ox + (r.x + r.w) * q - 1,
        bottom: oy + (r.y + r.h) * q - 1,
    };
    let main = px(&cap.rect);
    // SAFETY: 呼び出し側の約束で dc は有効。作ったペンとブラシは選び直してから消す。
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, border);
        let brush = CreateSolidBrush(fill);
        let old_pen = SelectObject(dc, HGDIOBJ(pen.0));
        let old_brush = SelectObject(dc, HGDIOBJ(brush.0));
        let _ = Rectangle(dc, main.left, main.top, main.right, main.bottom);
        if let Some(e) = &cap.extra {
            // 下の段にまたがる形（日本語配列の Enter）。2 つの四角を描き、間をつなぐ
            let e = px(e);
            let _ = Rectangle(dc, e.left, e.top, e.right, e.bottom);
            let line = CreateSolidBrush(border);
            let join = RECT {
                left: e.left,
                top: main.bottom - 1,
                right: e.right,
                bottom: e.top + 1,
            };
            FillRect(dc, &join, HBRUSH(line.0));
            let inner = RECT {
                left: e.left + 1,
                right: e.right - 1,
                ..join
            };
            FillRect(dc, &inner, HBRUSH(brush.0));
            let _ = DeleteObject(HGDIOBJ(line.0));
        }
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));

        let pad = scale(3, dpi);
        let inner = RECT {
            left: main.left + pad,
            top: main.top + pad,
            right: main.right - pad,
            bottom: main.bottom - pad,
        };
        // 中央に書く文字は、縁のすぐ内側まで使う
        let mut wide_rc = RECT {
            left: main.left + 1,
            right: main.right - 1,
            ..inner
        };
        let center = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
        match &cap.shown {
            Shown::Itself => {
                let old = SelectObject(dc, HGDIOBJ(fonts.ui.0));
                SetTextColor(dc, text);
                DrawTextW(dc, &mut wide(cap.legend), &mut wide_rc, center);
                SelectObject(dc, old);
            }
            Shown::Key(_) | Shown::Marked(_) => {
                // 左上に元の刻印を小さく、その下に割り当て
                let old = SelectObject(dc, HGDIOBJ(fonts.small.0));
                SetTextColor(dc, TEXT_DIM);
                let mut top = inner;
                DrawTextW(
                    dc,
                    &mut wide(cap.legend),
                    &mut top,
                    DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX,
                );
                let mut body = RECT {
                    top: inner.top + scale(10, dpi),
                    ..wide_rc
                };
                match &cap.shown {
                    Shown::Key(name) => {
                        SelectObject(dc, HGDIOBJ(fonts.bold.0));
                        SetTextColor(dc, text);
                        DrawTextW(dc, &mut wide(name), &mut body, center);
                    }
                    _ => {
                        let d = scale(MARK_PX, dpi);
                        let cx = (body.left + body.right) / 2;
                        let cy = (body.top + body.bottom) / 2;
                        let mark = CreateSolidBrush(MARK);
                        let mark_pen = CreatePen(PS_SOLID, 1, MARK);
                        let ob = SelectObject(dc, HGDIOBJ(mark.0));
                        let op = SelectObject(dc, HGDIOBJ(mark_pen.0));
                        let _ = Ellipse(dc, cx - d / 2, cy - d / 2, cx + d / 2, cy + d / 2);
                        SelectObject(dc, ob);
                        SelectObject(dc, op);
                        let _ = DeleteObject(HGDIOBJ(mark.0));
                        let _ = DeleteObject(HGDIOBJ(mark_pen.0));
                    }
                }
                SelectObject(dc, old);
            }
        }
    }
}

// ---- 窓 ----

const CLASS: PCWSTR = w!("newmayu_keyboard");
const STYLE: WINDOW_STYLE = WINDOW_STYLE(
    WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_CLIPCHILDREN.0,
);

const ID_COMBO: usize = 101;
const ID_NAV: usize = 102;
const ID_NUMPAD: usize = 103;

// 部品の形とメッセージ（Win32 の値。型の違う定数を混ぜないよう数で持つ）
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const CBS_DROPDOWNLIST: u32 = 0x3;
const CBS_HASSTRINGS: u32 = 0x200;
const BS_AUTOCHECKBOX: u32 = 0x3;
const SS_LEFT: u32 = 0x0;
const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_RESETCONTENT: u32 = 0x014B;
const CB_SETCURSEL: u32 = 0x014E;
const CBN_SELCHANGE: usize = 1;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const BN_CLICKED: usize = 0;

/// 窓のスレッドの状態。
struct View {
    dpi: u32,
    fonts: Fonts,
    label: HWND,
    combo: HWND,
    chk_nav: HWND,
    chk_numpad: HWND,
    config: Arc<Config>,
    /// 選べるキーマップ。コンボボックスの並びと同じ。
    ids: Vec<KeymapId>,
    selected: usize,
    show: Show,
    layout: Layout,
    scene: Vec<CapScene>,
    hot: Option<usize>,
    picked: Option<usize>,
}

impl View {
    fn rebuild(&mut self) {
        let keymap = self.ids.get(self.selected).copied().unwrap_or(KeymapId(0));
        self.scene = keyview::scene(&self.config, &self.layout, self.show, keymap);
        self.hot = None;
        self.picked = None;
    }

    fn names(&self) -> Vec<String> {
        self.ids
            .iter()
            .map(|id| self.config.keymap(*id).name.clone())
            .collect()
    }

    /// クライアント座標の点の下にあるキー。
    fn hit(&self, p: POINT) -> Option<usize> {
        let q = scale(Q, self.dpi);
        let (ox, oy) = picture_origin(self.dpi);
        keyview::hit(
            &self.scene,
            (p.x - ox).div_euclid(q),
            (p.y - oy).div_euclid(q),
        )
    }

    fn detail(&self) -> Option<Detail> {
        let cap = self.hot.or(self.picked).and_then(|i| self.scene.get(i))?;
        Some(keyview::detail(&self.config, cap))
    }
}

thread_local! {
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
}

/// 状態に触る。窓プロシージャが入れ子で呼ばれて借りられないとき・窓が無いときは `None`。
/// `f` の中では、窓プロシージャを呼び返す API（`SendMessageW`・`SetWindowPos` など）を呼ばない。
fn with_view<R>(f: impl FnOnce(&mut View) -> R) -> Option<R> {
    VIEW.with(|v| v.try_borrow_mut().ok()?.as_mut().map(f))
}

fn send(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: このスレッドで作った部品へ送る。
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(w)), Some(LPARAM(l))) }.0
}

fn invalidate(hwnd: HWND) {
    // SAFETY: このスレッドの窓。
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

fn child(parent: HWND, class: PCWSTR, text: PCWSTR, style: u32, id: usize) -> Result<HWND, String> {
    // SAFETY: 引数なし（自分のモジュール）。
    let hinstance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
    // SAFETY: 定義済みのクラス名。位置と大きさは place で決める。子窓の HMENU は部品の番号。
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            text,
            WINDOW_STYLE(WS_CHILD | WS_VISIBLE | style),
            0,
            0,
            0,
            0,
            Some(parent),
            Some(HMENU(id as *mut _)),
            Some(hinstance.into()),
            None,
        )
    }
    .map_err(|e| format!("部品を作れない: {e}"))
}

/// 部品にフォントを付け、並べ、窓の大きさを絵に合わせる。
fn place(hwnd: HWND) {
    let Some((dpi, font, parts, size)) = with_view(|v| {
        (
            v.dpi,
            v.fonts.ui,
            [v.label, v.combo, v.chk_nav, v.chk_numpad],
            v.layout.size(v.show),
        )
    }) else {
        return;
    };
    let [label, combo, chk_nav, chk_numpad] = parts;
    let s = |v: i32| scale(v, dpi);
    let mut x = MARGIN;
    for (part, w, y, h) in [
        (label, LABEL_W, MARGIN + 4, BAR_H - 4),
        (combo, COMBO_W, MARGIN, COMBO_DROP_H),
        (chk_nav, NAV_W, MARGIN, BAR_H),
        (chk_numpad, NUMPAD_W, MARGIN, BAR_H),
    ] {
        send(part, WM_SETFONT, font.0 as usize, 1);
        // SAFETY: このスレッドで作った部品。
        let _ = unsafe {
            SetWindowPos(
                part,
                None,
                s(x),
                s(y),
                s(w),
                s(h),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        x += w;
        if part != label {
            x += BAR_GAP;
        }
    }
    let (cw, ch) = client_size(size, dpi);
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: ch,
    };
    // SAFETY: rc は有効な RECT。このスレッドの窓。
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut rc, STYLE, false, WINDOW_EX_STYLE(0), dpi);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            rc.right - rc.left,
            rc.bottom - rc.top,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    invalidate(hwnd);
}

fn fill_combo(combo: HWND, names: &[String], selected: usize) {
    send(combo, CB_RESETCONTENT, 0, 0);
    for n in names {
        let s = HSTRING::from(n.as_str());
        send(combo, CB_ADDSTRING, 0, s.as_ptr() as isize);
    }
    send(combo, CB_SETCURSEL, selected, 0);
}

/// 読み込まれた設定に替える。同じ名前のキーマップがあれば選んだままにする。
fn refresh(hwnd: HWND) {
    let Some(config) = current_config() else {
        return;
    };
    let Some((combo, names, selected)) = with_view(|v| {
        let name = v
            .ids
            .get(v.selected)
            .map(|id| v.config.keymap(*id).name.clone());
        v.config = config;
        v.ids = keyview::selectable(&v.config);
        let names = v.names();
        v.selected = name
            .and_then(|n| names.iter().position(|x| *x == n))
            .unwrap_or(0);
        v.rebuild();
        (v.combo, names, v.selected)
    }) else {
        return;
    };
    fill_combo(combo, &names, selected);
    invalidate(hwnd);
}

fn ui_thread() -> Result<(), String> {
    let config = current_config().ok_or("設定がまだ読み込まれていない")?;
    // SAFETY: このスレッドで作る窓だけに効く。
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    // SAFETY: 引数なし（自分のモジュール）。
    let hinstance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
    // SAFETY: 標準の矢印カーソル。
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.map_err(|e| e.to_string())?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        hCursor: cursor,
        lpszClassName: CLASS,
        ..Default::default()
    };
    // SAFETY: class は有効な WNDCLASSW。二度目の登録は失敗するが、既存のクラスで窓は作れる。
    unsafe { RegisterClassW(&class) };
    // SAFETY: 登録済みのクラス名。大きさは place で決める。
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("キーボードの割り当て"),
            STYLE,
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
    .map_err(|e| format!("窓を作れない: {e}"))?;
    // SAFETY: 今作った窓。
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let tab = WS_TABSTOP;
    let label = child(hwnd, w!("STATIC"), w!("キーマップ"), SS_LEFT, 0)?;
    let combo = child(
        hwnd,
        w!("COMBOBOX"),
        w!(""),
        CBS_DROPDOWNLIST | CBS_HASSTRINGS | WS_VSCROLL | tab,
        ID_COMBO,
    )?;
    let chk_nav = child(
        hwnd,
        w!("BUTTON"),
        w!("矢印などの区画"),
        BS_AUTOCHECKBOX | tab,
        ID_NAV,
    )?;
    let chk_numpad = child(
        hwnd,
        w!("BUTTON"),
        w!("テンキー"),
        BS_AUTOCHECKBOX | tab,
        ID_NUMPAD,
    )?;
    let show = Show {
        nav: true,
        numpad: true,
    };
    send(chk_nav, BM_SETCHECK, 1, 0);
    send(chk_numpad, BM_SETCHECK, 1, 0);
    let mut view = View {
        dpi,
        fonts: Fonts::new(dpi),
        label,
        combo,
        chk_nav,
        chk_numpad,
        ids: keyview::selectable(&config),
        config,
        selected: 0,
        show,
        layout: layout::jis109(),
        scene: Vec::new(),
        hot: None,
        picked: None,
    };
    view.rebuild();
    let names = view.names();
    VIEW.with(|v| *v.borrow_mut() = Some(view));
    fill_combo(combo, &names, 0);
    place(hwnd);
    VIEW_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    // 立ち上げている間に設定が読み直されていたら、ここで追い付く
    refresh(hwnd);
    // SAFETY: 今作った窓。
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }

    let mut msg = MSG::default();
    // SAFETY: msg は有効な MSG。
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        // 部品の間の Tab などは窓に任せる
        // SAFETY: hwnd はこのスレッドで作った窓。msg は GetMessageW が埋めた MSG。
        if unsafe { IsDialogMessageW(hwnd, &msg) }.as_bool() {
            continue;
        }
        // SAFETY: GetMessageW が埋めた MSG。
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

fn point_of(lp: LPARAM) -> POINT {
    POINT {
        x: (lp.0 & 0xffff) as i16 as i32,
        y: ((lp.0 >> 16) & 0xffff) as i16 as i32,
    }
}

fn track_leave(hwnd: HWND) {
    let mut t = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    // SAFETY: t は cbSize を埋めた TRACKMOUSEEVENT。
    let _ = unsafe { TrackMouseEvent(&mut t) };
}

/// 裏で描いてから写す（マウスを動かすたびに描き直すので、ちらつかせない）。
fn on_paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: WM_PAINT の中。BeginPaint と EndPaint を対にし、作った DC とビットマップは消す。
    unsafe {
        let dc = BeginPaint(hwnd, &mut ps);
        with_view(|v| {
            let size = v.layout.size(v.show);
            let (cw, ch) = client_size(size, v.dpi);
            let detail = v.detail();
            let pic = Picture {
                scene: &v.scene,
                size,
                dpi: v.dpi,
                fonts: &v.fonts,
                hot: v.hot,
                picked: v.picked,
                detail: detail.as_ref(),
            };
            let mem = CreateCompatibleDC(Some(dc));
            let bmp = CreateCompatibleBitmap(dc, cw, ch);
            let old = SelectObject(mem, HGDIOBJ(bmp.0));
            paint(mem, &pic);
            let _ = BitBlt(dc, 0, 0, cw, ch, Some(mem), 0, 0, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem);
        });
        let _ = EndPaint(hwnd, &ps);
    }
}

fn on_command(hwnd: HWND, wp: WPARAM) {
    let id = wp.0 & 0xffff;
    let code = (wp.0 >> 16) & 0xffff;
    let Some((combo, chk_nav, chk_numpad)) = with_view(|v| (v.combo, v.chk_nav, v.chk_numpad))
    else {
        return;
    };
    match (id, code) {
        (ID_COMBO, CBN_SELCHANGE) => {
            let sel = send(combo, CB_GETCURSEL, 0, 0);
            with_view(|v| {
                if sel >= 0 && (sel as usize) < v.ids.len() {
                    v.selected = sel as usize;
                    v.rebuild();
                }
            });
            invalidate(hwnd);
        }
        (ID_NAV | ID_NUMPAD, BN_CLICKED) => {
            let show = Show {
                nav: send(chk_nav, BM_GETCHECK, 0, 0) == 1,
                numpad: send(chk_numpad, BM_GETCHECK, 0, 0) == 1,
            };
            with_view(|v| {
                v.show = show;
                v.rebuild();
            });
            place(hwnd);
        }
        _ => {}
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            on_paint(hwnd);
            return LRESULT(0);
        }
        // 背景は on_paint が全部描く
        WM_ERASEBKGND => return LRESULT(1),
        WM_COMMAND => {
            on_command(hwnd, wp);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let p = point_of(lp);
            let changed = with_view(|v| {
                let hot = v.hit(p);
                let changed = hot != v.hot;
                v.hot = hot;
                changed
            });
            if changed == Some(true) {
                track_leave(hwnd);
                invalidate(hwnd);
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_view(|v| v.hot = None);
            invalidate(hwnd);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let p = point_of(lp);
            with_view(|v| v.picked = v.hit(p));
            invalidate(hwnd);
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let dpi = (wp.0 & 0xffff) as u32;
            // SAFETY: WM_DPICHANGED の lParam は RECT へのポインタ。
            let suggested = unsafe { *(lp.0 as *const RECT) };
            // 部品が古いフォントを使い終わるまで、古いフォントは消さない
            let old = with_view(|v| {
                v.dpi = dpi;
                std::mem::replace(&mut v.fonts, Fonts::new(dpi))
            });
            // SAFETY: このスレッドの窓。位置だけ動かし、大きさは place が決める。
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    0,
                    0,
                    SWP_NOZORDER
                        | SWP_NOACTIVATE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
                )
            };
            place(hwnd);
            drop(old);
            return LRESULT(0);
        }
        WM_REFRESH => {
            refresh(hwnd);
            return LRESULT(0);
        }
        WM_SHOWME => {
            // SAFETY: このスレッドの窓。
            unsafe {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            VIEW_HWND.store(0, Ordering::SeqCst);
            VIEW.with(|v| {
                if let Ok(mut v) = v.try_borrow_mut() {
                    *v = None;
                }
            });
            // SAFETY: メッセージループを回しているスレッドから呼ぶ。
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: 既定の処理に渡す。
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}
