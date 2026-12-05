//! キーの割り当ての窓（doc/backlog.md feature-22・feature-23。yamy に無い）。
//!
//! 物理キーボードの絵の上に、選んだキーマップでの割り当てを出す。何を出すかは [`crate::keyview`]、
//! キーの位置は [`crate::layout`] が決め、ここは描くだけ。
//!
//! ページは 2 つ。「キー入替」は絵、「ショートカット」は表。
//! 「キー入替」では、絵のキーをクリックすると入替先を選ぶ状態になり、絵の別のキーをクリックするか、
//! 実際にキーを押すと、すぐに書き込む。同じキーなら入替を消す（表と書き込みは [`crate::keyedit`]）。
//!
//! 窓は専用のスレッドで作り、そこでメッセージループを回す（案内の窓と同じ。フックを処理する
//! メインスレッドを描画で止めないため）。閉じるとスレッドも終わり、次に開くときに立て直す。
//!
//! - 上: キーマップの選択、区画（真ん中の区画・テンキー）の有無。標準の部品
//! - 中: キーボードの絵。自前で描く
//! - 下: マウスを載せたキー・クリックしたキーの説明（項目ごとの欄）。案内の 1 行は絵のすぐ上

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, COLOR_BTNFACE, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_TOP, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, Ellipse,
    EndPaint, FillRect, GetSysColorBrush, HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect, PAINTSTRUCT,
    PS_INSIDEFRAME, PS_SOLID, Rectangle, SRCCOPY, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Controls::{
    NM_CUSTOMDRAW, NM_DBLCLK, NMHDR, TCIF_TEXT, TCITEMW, TCM_GETCURSEL, TCM_INSERTITEMW,
    TCN_SELCHANGE,
};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, IsWindowEnabled, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HMENU,
    IDC_ARROW, IsDialogMessageW, IsIconic, KillTimer, LoadCursorW, MSG, PostMessageW,
    PostQuitMessage, RegisterClassW, SW_HIDE, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOZORDER, SendMessageW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_APP, WM_COMMAND, WM_DESTROY,
    WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NOTIFY, WM_PAINT, WM_SETFONT,
    WM_TIMER, WNDCLASSW, WS_CAPTION, WS_CLIPCHILDREN, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use std::path::Path;

use crate::keyedit::{self, Ctx, Source, SwapMethod};
use crate::keytable::{Row, Tab};
use crate::keyview::{self, CapScene, Detail, Shown, Tone};
use crate::layout::{self, Layout, Rect, Show};
use crate::log;
use crate::model::{Config, Key, KeymapId};
use crate::recorder::{Outcome, Recorder};
use crate::scanmap::{self, Entry};
use crate::setting::Ini;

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

/// 読んでいる設定のファイル（最初に読む `.mayu` とシンボル）。表のページが読み直すのに使う。
static SOURCE: Mutex<Option<Arc<Source>>> = Mutex::new(None);

/// 読み込んだ設定を知らせる。窓が出ていれば絵と表を作り直す。どのスレッドからでも呼べる。
/// `root` は最初に読んだ `.mayu`（読めていなければ空）、`root_in_setting` はそれが設定に
/// 書いてあるパスか、`symbols` は `define` 済みのシンボル。
pub fn set_config(config: &Config, root: &Path, root_in_setting: bool, symbols: &[String]) {
    if let Ok(mut c) = CONFIG.lock() {
        *c = Some(Arc::new(config.clone()));
    }
    if let Ok(mut s) = SOURCE.lock() {
        *s = Some(Arc::new(Source {
            root: root.to_path_buf(),
            root_in_setting,
            symbols: symbols.to_vec(),
        }));
    }
    post(WM_REFRESH);
}

fn current_source() -> Option<Arc<Source>> {
    SOURCE.lock().ok().and_then(|s| s.clone())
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

const COMBO_W: i32 = 240;
const COMBO_DROP_H: i32 = 300;
const METHOD_W: i32 = 250;
/// 「キー入替の行も出す」の幅。
const SWAPS_W: i32 = 180;
/// キーボードの種類を選ぶ欄の幅。
const KBD_W: i32 = 240;
/// キーボードの段（種類と区画）の高さ。下の間も含む。
const KBD_ROW: i32 = BAR_H + GAP;
const NAV_W: i32 = 150;
const NUMPAD_W: i32 = 90;
const BAR_GAP: i32 = 16;

fn scale(v: i32, dpi: u32) -> i32 {
    v * dpi as i32 / 96
}

/// 一番上の、ページを切り替えるタブの段の高さ。
const TAB_H: i32 = 26;
/// ボタンの幅（「アプリを追加」も同じ）と、表のページの下に並ぶボタンの間。
const BUTTON_W: i32 = 96;
const BUTTON_GAP: i32 = 8;

/// 案内の 1 行の高さ（右の端に方式の欄を置くので、上の部品の段と同じ）。
const GUIDE_H: i32 = BAR_H;
/// 上の部品と絵の間、絵と説明の段の間。真ん中に区切りの線を引く。
const DETAIL_GAP: i32 = 28;
/// 絵の下の端から、ボタンの上の端まで（説明の段）。
const BELOW: i32 = DETAIL_GAP + DETAIL_H + GAP;
/// 絵の上の端から、その上の区切りの間の下の端まで（案内の行）。
const ABOVE: i32 = GUIDE_H + GAP;

/// 絵の左上（クライアント座標）。「ショートカット」の表も左の端はここに揃える。
fn picture_origin(dpi: u32) -> (i32, i32) {
    (
        scale(MARGIN, dpi),
        scale(
            MARGIN + TAB_H + GAP + KBD_ROW + BAR_H + DETAIL_GAP + ABOVE,
            dpi,
        ),
    )
}

/// 区切りの線を引く。`y` は、線を真ん中に引く [`DETAIL_GAP`] の間の上の端。
///
/// # Safety
/// `dc` は有効な DC。
unsafe fn paint_rule(dc: HDC, y: i32, cw: i32, dpi: u32) {
    let y = y + scale(DETAIL_GAP / 2, dpi);
    let rule = RECT {
        left: scale(MARGIN, dpi),
        top: y,
        right: cw - scale(MARGIN, dpi),
        bottom: y + 1,
    };
    // SAFETY: 呼び出し側の約束で dc は有効。作ったブラシは消す。
    unsafe {
        let brush = CreateSolidBrush(BORDER_DIM);
        FillRect(dc, &rule, HBRUSH(brush.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

/// クライアント領域の大きさ。`size` は絵の大きさ（絵の長さの単位）。
pub fn client_size(size: (i32, i32), dpi: u32) -> (i32, i32) {
    let q = scale(Q, dpi);
    let (ox, oy) = picture_origin(dpi);
    let bar = scale(
        MARGIN + COMBO_W + BAR_GAP + BUTTON_W + BAR_GAP + NAV_W + BAR_GAP + NUMPAD_W + MARGIN,
        dpi,
    );
    (
        (ox + size.0 * q + scale(MARGIN, dpi)).max(bar),
        oy + size.1 * q + scale(BELOW + DETAIL_H + MARGIN, dpi),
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
const FILL_REGISTRY: COLORREF = rgb(214, 240, 214);
const BORDER_REGISTRY: COLORREF = rgb(76, 160, 76);
/// 押せない間の、説明の欄。
const FILL_DIM: COLORREF = rgb(240, 240, 240);
const BORDER_DIM: COLORREF = rgb(200, 200, 200);
const MARK: COLORREF = rgb(217, 115, 13);
/// 入れ替えるキー（入替先を選んでいる間）。
const FILL_SOURCE: COLORREF = rgb(255, 224, 178);
const BORDER_SOURCE: COLORREF = rgb(217, 115, 13);
/// 入替先の候補。
const BORDER_TARGET: COLORREF = rgb(20, 90, 200);
/// 案内の行の、いまの手順。
const STEP_NOW: COLORREF = rgb(190, 90, 0);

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
    /// 入替先を選んでいる（`picked` が入れ替えるキー）。
    pub choosing: bool,
    /// 入替を書いている。絵を薄くする。
    pub busy: bool,
    /// 絵のすぐ上に出す案内。
    pub guide: &'a Guide,
}

/// 絵のすぐ上に出す案内。手順 2 つと、いまどちらか。
#[derive(Debug, PartialEq, Eq)]
pub struct Guide {
    /// 手順の文。
    pub steps: [String; 2],
    /// いまの手順（0 か 1）。
    pub now: usize,
    /// 後ろに小さく添える文。
    pub hint: String,
}

/// キーの目立たせ方。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Emph {
    None,
    /// マウスが載っている・選んでいる。
    Hot,
    /// 入れ替えるキー（入替先を選んでいる間）。
    Source,
    /// 入替先の候補（入替先を選んでいる間に、マウスが載っている）。
    Target,
    /// 入替を書いている間。どのキーも薄くする。
    Busy,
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
            let emph = if pic.busy {
                Emph::Busy
            } else if pic.choosing && pic.picked == Some(i) {
                Emph::Source
            } else if pic.hot == Some(i) {
                if pic.choosing {
                    Emph::Target
                } else {
                    Emph::Hot
                }
            } else if pic.picked == Some(i) {
                Emph::Hot
            } else {
                Emph::None
            };
            paint_cap(dc, cap, pic.fonts, (ox, oy), q, dpi, emph);
        }
        let area = RECT {
            left: ox,
            top: oy + pic.size.1 * q + scale(DETAIL_GAP, dpi),
            right: cw - scale(MARGIN, dpi),
            bottom: oy + pic.size.1 * q + scale(DETAIL_GAP + DETAIL_H, dpi),
        };
        // 上の部品と絵の間、絵と説明の間の、区切りの線
        paint_rule(dc, oy - scale(ABOVE + DETAIL_GAP, dpi), cw, dpi);
        paint_rule(dc, oy + pic.size.1 * q, cw, dpi);
        // 入替先を選んでいる間は、入れ替えるキーの物理キーとスキャンコードだけを出し、残りは薄くする
        paint_detail(
            dc,
            pic.detail,
            pic.fonts,
            area,
            dpi,
            pic.choosing || pic.busy,
        );
        // 案内の行は、絵のすぐ上
        let line = RECT {
            top: oy - scale(ABOVE, dpi),
            bottom: oy - scale(GAP, dpi),
            // 右の端は方式の欄
            right: area.right - scale(METHOD_W + BAR_GAP, dpi),
            ..area
        };
        paint_guide(dc, pic.guide, pic.fonts, line);
    }
}

/// 案内の行。手順を「① … → ② …」と並べ、いまの手順を太字と色で目立たせる。
///
/// # Safety
/// `dc` は有効な DC。
unsafe fn paint_guide(dc: HDC, guide: &Guide, fonts: &Fonts, line: RECT) {
    let flags = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
    let marks = ["① ", "② "];
    let mut parts: Vec<(String, HFONT, COLORREF)> = Vec::new();
    for (i, step) in guide.steps.iter().enumerate() {
        if i > 0 {
            parts.push(("　→　".to_string(), fonts.ui, TEXT_DIM));
        }
        let (font, color) = if i == guide.now {
            (fonts.bold, STEP_NOW)
        } else {
            (fonts.ui, TEXT_DIM)
        };
        parts.push((format!("{}{step}", marks[i]), font, color));
    }
    if !guide.hint.is_empty() {
        parts.push((format!("　{}", guide.hint), fonts.ui, TEXT_DIM));
    }
    // SAFETY: 呼び出し側の約束で dc は有効。選んだフォントは最後に戻す。
    unsafe {
        let old = SelectObject(dc, HGDIOBJ(fonts.ui.0));
        let mut x = line.left;
        for (text, font, color) in parts {
            if x >= line.right {
                break;
            }
            SelectObject(dc, HGDIOBJ(font.0));
            SetTextColor(dc, color);
            let mut size = RECT::default();
            DrawTextW(dc, &mut wide(&text), &mut size, flags | DT_CALCRECT);
            let mut rc = RECT {
                left: x,
                right: (x + size.right).min(line.right),
                ..line
            };
            DrawTextW(dc, &mut wide(&text), &mut rc, flags | DT_END_ELLIPSIS);
            x += size.right;
        }
        SelectObject(dc, old);
    }
}

/// 説明の段。名前の付いた欄を横に並べる。欄の位置はキーを移っても変わらない。
///
/// # Safety
/// `dc` は有効な DC。
unsafe fn paint_detail(
    dc: HDC,
    detail: Option<&Detail>,
    fonts: &Fonts,
    area: RECT,
    dpi: u32,
    dim: bool,
) {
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
            // 薄くするのは、割り当てと方式の欄
            let dim = dim && i >= 2;
            SetTextColor(dc, if dim { BORDER_DIM } else { TEXT_DIM });
            DrawTextW(dc, &mut wide(name), &mut label, line);
            x = label.right + s(FIELD_LABEL_GAP);
            let w = if *share == 0 {
                s(*w)
            } else {
                rest * share / shares
            };
            // 割り当てと方式の欄は、キーの絵と同じ色分けにする
            let (fill, border, text) = match (i >= 2, tone) {
                _ if dim => (FILL_DIM, BORDER_DIM, TEXT_DIM),
                (true, Tone::Own) => (FILL_OWN, BORDER_OWN, TEXT),
                (true, Tone::Inherited) => (FILL_INHERITED, BORDER, TEXT_DIM),
                (true, Tone::Registry) => (FILL_REGISTRY, BORDER_REGISTRY, TEXT),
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
            if !values[i].is_empty() && !dim {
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
    emph: Emph,
) {
    let (fill, border, text) = match cap.tone {
        Tone::Plain => (FILL_PLAIN, BORDER, TEXT),
        Tone::Own => (FILL_OWN, BORDER_OWN, TEXT),
        Tone::Inherited => (FILL_INHERITED, BORDER, TEXT_DIM),
        Tone::Registry => (FILL_REGISTRY, BORDER_REGISTRY, TEXT),
    };
    let (fill, border, width) = match emph {
        Emph::None => (fill, border, 1),
        Emph::Hot => (fill, BORDER_EMPH, 1),
        Emph::Source => (FILL_SOURCE, BORDER_SOURCE, scale(3, dpi)),
        Emph::Target => (fill, BORDER_TARGET, scale(3, dpi)),
        Emph::Busy => (FILL_DIM, BORDER_DIM, 1),
    };
    let text = if emph == Emph::Busy { BORDER_DIM } else { text };
    let px = |r: &Rect| RECT {
        left: ox + r.x * q + 1,
        top: oy + r.y * q + 1,
        right: ox + (r.x + r.w) * q - 1,
        bottom: oy + (r.y + r.h) * q - 1,
    };
    let main = px(&cap.rect);
    // SAFETY: 呼び出し側の約束で dc は有効。作ったペンとブラシは選び直してから消す。
    unsafe {
        // 太い枠は、四角の内側に描く
        let pen = CreatePen(PS_INSIDEFRAME, width, border);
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
                SetTextColor(
                    dc,
                    if emph == Emph::Busy {
                        BORDER_DIM
                    } else {
                        TEXT_DIM
                    },
                );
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
const ID_METHOD: usize = 104;
const ID_KBD: usize = 105;
const ID_SWAPS: usize = 106;
/// 新しく足す入替の方式。コンボボックスの並びと同じ。
const METHODS: [(PCWSTR, SwapMethod); 3] = [
    (w!("def subst で入れ替える"), SwapMethod::Subst),
    (w!("キーマップの中で入れ替える"), SwapMethod::Keymap),
    (
        w!("レジストリで入れ替える（再起動で反映）"),
        SwapMethod::Registry,
    ),
];
/// ページを切り替えるタブ（キー入替・ショートカット）。
const ID_TAB: usize = 110;
const TAB_NAMES: [PCWSTR; 2] = [w!("キー入替"), w!("ショートカット")];
/// 入替先を選んでいる間の、長押しを見るタイマー。
const TIMER_ID: usize = 1;
/// 入替を書いた後、読み直した設定が届かないときに絵を戻すタイマー。
const TIMER_BUSY: usize = 2;
/// 表のページの部品と、両方のページに出す「アプリを追加」。
const ID_LIST: usize = 201;
const ID_ADD: usize = 202;
const ID_EDIT: usize = 203;
const ID_DELETE: usize = 204;
const ID_APP: usize = 205;
/// [`BUTTONS`] の中の「アプリを追加」。
const APP_BUTTON: usize = 3;
const BUTTONS: [(usize, PCWSTR); 4] = [
    (ID_ADD, w!("追加(&A)...")),
    (ID_EDIT, w!("編集(&E)...")),
    (ID_DELETE, w!("削除(&D)")),
    (ID_APP, w!("アプリを追加(&N)...")),
];

// 部品の形とメッセージ（Win32 の値。型の違う定数を混ぜないよう数で持つ）
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const CBS_DROPDOWNLIST: u32 = 0x3;
const CBS_HASSTRINGS: u32 = 0x200;
const BS_AUTOCHECKBOX: u32 = 0x3;
const WS_BORDER: u32 = 0x0080_0000;
const LVS_REPORT: u32 = 0x1;
const LVS_SINGLESEL: u32 = 0x4;
const LVS_SHOWSELALWAYS: u32 = 0x8;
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
    combo: HWND,
    /// 新しく足す入替の方式を選ぶ欄。全体（Global）の「キー入替」でだけ出す。
    method: HWND,
    /// キーボードの種類を選ぶ欄。並びは [`layout::all`]。選んだ種類は `yamy.ini` に覚える。
    kbd: HWND,
    /// 「ショートカット」の表に、キー入替の形の行も出すかのチェックボックス。
    chk_swaps: HWND,
    /// レジストリの Scancode Map の入替。絵を作り直すたびに読む。
    registry: Vec<Entry>,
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
    /// ページを切り替えるタブ。
    tabs: HWND,
    /// 出しているページ。0 はキー入替（絵）、1 はショートカット（表）。
    tab: usize,
    /// 入替先を選んでいる間の、押したキーの記録。入れ替えるキーは `picked`。
    pending: Option<Recorder>,
    /// 入替を書いている・読み直した設定を待っている。その間は絵を薄くして、押せなくする
    /// （書く前の絵が一度出ないように）。
    busy: bool,
    /// 表のページの表と、下のボタン。[`APP_BUTTON`] の「アプリを追加」は両方のページで上に出す。
    list: HWND,
    buttons: [HWND; 4],
    /// 表に出している行。
    rows: Vec<Row>,
    /// 次に設定が読み直されたときに選ぶキーマップ名（アプリを足した直後）。
    want: Option<String>,
}

/// ページの表の種類。
fn table_tab(tab: usize) -> Tab {
    if tab == 0 { Tab::Swap } else { Tab::Shortcut }
}

/// クリックやキーの結果、窓がすること。
#[derive(Debug, PartialEq, Eq)]
enum Act {
    Nothing,
    /// 入替先を選び始める。
    Start,
    /// 選ぶのをやめる。
    Cancel,
    /// 入替を決める（入れ替える物理キー, 入替先の物理キー。同じなら入替を消す）。
    Swap(Key, Key),
}

/// 絵をクリックした。`hit` はクリックした所のキー（[`CapScene`] の添字）。
/// `pending` は入替先を選んでいる間の記録、`picked` は入れ替えるキー。
fn click(
    pending: &mut Option<Recorder>,
    picked: &mut Option<usize>,
    scene: &[CapScene],
    hit: Option<usize>,
) -> Act {
    match (pending.take(), *picked, hit) {
        (Some(_), Some(from), Some(to)) => {
            *picked = None;
            Act::Swap(scene[from].key, scene[to].key)
        }
        (Some(_), _, _) => {
            *picked = None;
            Act::Cancel
        }
        (None, _, Some(i)) => {
            *picked = Some(i);
            // 押した物理キーを知りたいので、`def subst` は当てない
            *pending = Some(Recorder::new(true, false));
            Act::Start
        }
        (None, _, None) => {
            *picked = None;
            Act::Nothing
        }
    }
}

/// 入替先を選んでいる間に、キーを渡した結果。
fn settle(
    pending: &mut Option<Recorder>,
    picked: &mut Option<usize>,
    scene: &[CapScene],
    outcome: Outcome,
) -> Act {
    match outcome {
        Outcome::Nothing => Act::Nothing,
        Outcome::Changed => {
            let to = pending
                .take()
                .and_then(|r| r.strokes().first().map(|s| s.key));
            let from = picked.take().and_then(|i| scene.get(i));
            match (from, to) {
                (Some(from), Some(to)) => Act::Swap(from.key, to),
                _ => Act::Cancel,
            }
        }
        Outcome::Confirm | Outcome::Cancel => {
            *pending = None;
            *picked = None;
            Act::Cancel
        }
    }
}

/// 絵のすぐ上に出す案内。`busy` は書いている間、`source` は入替先を選んでいる間の、入れ替えるキー。
fn guide(busy: bool, source: Option<&CapScene>) -> Guide {
    if busy {
        return Guide {
            steps: [
                "入れ替えるキーをクリック".to_string(),
                "入替先のキーを選ぶ".to_string(),
            ],
            now: usize::MAX,
            hint: "書き込んでいる…".to_string(),
        };
    }
    match source {
        Some(cap) => Guide {
            steps: [
                format!("入れ替えるキー: 「{}」", cap.legend),
                "入替先のキーをクリックするか、押す".to_string(),
            ],
            now: 1,
            hint: "（同じキーで消す。Esc の長押しでやめる）".to_string(),
        },
        None => Guide {
            steps: [
                "入れ替えるキーをクリック".to_string(),
                "入替先のキーを選ぶ".to_string(),
            ],
            now: 0,
            hint: String::new(),
        },
    }
}

impl View {
    fn rebuild(&mut self) {
        let keymap = self.ids.get(self.selected).copied().unwrap_or(KeymapId(0));
        self.scene = keyview::scene(&self.config, &self.layout, self.show, keymap);
        // レジストリの入替を重ねる（Windows が先に入れ替えるので、`.mayu` の割り当てより前に効く）
        self.registry = keyedit::read_scanmap();
        for cap in &mut self.scene {
            if let Some(e) = scanmap::find(&self.registry, cap.key) {
                cap.shown = Shown::Key(match e.to {
                    Some(to) => self.config.key_name(to),
                    None => "無効".to_string(),
                });
                cap.tone = Tone::Registry;
            }
        }
        self.hot = None;
        self.picked = None;
        if self.pending.take().is_some() {
            keyedit::stop_capture();
        }
    }

    /// 選んでいるキーマップ。
    fn keymap_id(&self) -> KeymapId {
        self.ids.get(self.selected).copied().unwrap_or(KeymapId(0))
    }

    /// 絵をクリックした。
    fn click(&mut self, p: POINT) -> Act {
        if self.tab != 0 || self.busy {
            return Act::Nothing;
        }
        let hit = self.hit(p);
        click(&mut self.pending, &mut self.picked, &self.scene, hit)
    }

    /// 入替先を選んでいる間に、キーを渡した結果。
    fn settle(&mut self, outcome: Outcome) -> Act {
        settle(&mut self.pending, &mut self.picked, &self.scene, outcome)
    }

    /// 絵のすぐ上に出す案内。
    fn guide(&self) -> Guide {
        let source = self
            .pending
            .as_ref()
            .and(self.picked)
            .and_then(|i| self.scene.get(i));
        guide(self.busy, source)
    }

    /// 選んでいるキーマップの名前。
    fn scope(&self) -> String {
        let id = self.ids.get(self.selected).copied().unwrap_or(KeymapId(0));
        self.config.keymap(id).name.clone()
    }

    fn names(&self) -> Vec<String> {
        self.ids
            .iter()
            .map(|id| self.config.keymap(*id).name.clone())
            .collect()
    }

    /// クライアント座標の点の下にあるキー。
    fn hit(&self, p: POINT) -> Option<usize> {
        if self.tab != 0 || self.busy {
            return None;
        }
        let q = scale(Q, self.dpi);
        let (ox, oy) = picture_origin(self.dpi);
        keyview::hit(
            &self.scene,
            (p.x - ox).div_euclid(q),
            (p.y - oy).div_euclid(q),
        )
    }

    fn detail(&self) -> Option<Detail> {
        // 入替先を選んでいる間は、入れ替えるキーに固定する
        let shown = if self.pending.is_some() {
            self.picked
        } else {
            self.hot.or(self.picked)
        };
        let cap = shown.and_then(|i| self.scene.get(i))?;
        let mut detail = keyview::detail(&self.config, cap);
        if cap.tone == Tone::Registry {
            detail.method =
                "レジストリ（Windows が入れ替える。書き換えは再起動で反映）".to_string();
        }
        Some(detail)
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

/// 描き直す。入替先を選んでいる間は、絵のほかの部品を押せなくする（灰色になる）。
/// 方式の欄だけは、入替先を選んでいる間も変えられる（書いている間は押せない）。
fn invalidate(hwnd: HWND) {
    if let Some((parts, method, choosing, busy)) = with_view(|v| {
        (
            [
                v.tabs,
                v.combo,
                v.kbd,
                v.buttons[APP_BUTTON],
                v.chk_nav,
                v.chk_numpad,
            ],
            v.method,
            v.pending.is_some(),
            v.busy,
        )
    }) {
        let set = |part: HWND, off: bool| {
            // SAFETY: このスレッドで作った部品。
            unsafe {
                if IsWindowEnabled(part).as_bool() == off {
                    let _ = EnableWindow(part, !off);
                }
            }
        };
        for part in parts {
            set(part, choosing || busy);
        }
        set(method, busy);
    }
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
    let Some((dpi, font, parts, size, tabs, list, buttons, tab, method, global)) = with_view(|v| {
        (
            v.dpi,
            v.fonts.ui,
            [v.combo, v.chk_nav, v.chk_numpad, v.kbd, v.chk_swaps],
            v.layout.size(v.show),
            v.tabs,
            v.list,
            v.buttons,
            v.tab,
            v.method,
            v.keymap_id() == KeymapId(0),
        )
    }) else {
        return;
    };
    let [combo, chk_nav, chk_numpad, kbd, chk_swaps] = parts;
    let s = |v: i32| scale(v, dpi);
    // 位置と大きさはピクセル
    let put = |part: HWND, x: i32, y: i32, w: i32, h: i32, visible: bool| {
        send(part, WM_SETFONT, font.0 as usize, 1);
        // SAFETY: このスレッドで作った部品。
        unsafe {
            let _ = SetWindowPos(part, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = ShowWindow(part, if visible { SW_SHOW } else { SW_HIDE });
        }
    };
    put(tabs, 0, s(MARGIN), client_size(size, dpi).0, s(TAB_H), true);
    // 「キー入替」は、タブのすぐ下にキーボードの段（種類と区画）、その下に対象の段。
    // 「ショートカット」にキーボードの段は無く、対象の段がタブのすぐ下に来る
    let top = MARGIN + TAB_H + GAP;
    let swap = tab == 0;
    let mut x = MARGIN;
    for (part, w, h) in [
        (kbd, KBD_W, COMBO_DROP_H),
        (chk_nav, NAV_W, BAR_H),
        (chk_numpad, NUMPAD_W, BAR_H),
    ] {
        put(part, s(x), s(top), s(w), s(h), swap);
        x += w + BAR_GAP;
    }
    let target = if swap { top + KBD_ROW } else { top };
    let mut x = MARGIN;
    for (part, w, h) in [
        (combo, COMBO_W, COMBO_DROP_H),
        // 「アプリを追加」は、キーマップを選ぶ欄の横に置く
        (buttons[APP_BUTTON], BUTTON_W, BAR_H),
    ] {
        put(part, s(x), s(target), s(w), s(h), true);
        x += w + BAR_GAP;
    }
    // 「ショートカット」では、その横に「キー入替の行も出す」
    put(chk_swaps, s(x), s(target), s(SWAPS_W), s(BAR_H), !swap);
    let (cw, ch) = client_size(size, dpi);
    // 方式の欄は、案内の行の右の端に置く
    put(
        method,
        cw - s(MARGIN + METHOD_W),
        picture_origin(dpi).1 - s(ABOVE),
        s(METHOD_W),
        s(COMBO_DROP_H),
        tab == 0 && global,
    );
    // 「ショートカット」の表は、絵と説明の所に置く。「キー入替」に表は無い
    let (ox, oy) = picture_origin(dpi);
    let list_w = cw - 2 * s(MARGIN);
    let below = oy + size.1 * s(Q) + s(BELOW);
    // 表は、対象の段の下の区切りのすぐ下から置く
    let list_y = s(top + BAR_H + DETAIL_GAP);
    put(list, ox, list_y, list_w, below - s(GAP) - list_y, tab != 0);
    keyedit::size_columns(list, list_w);
    // 「キー入替」では、追加・編集・削除は絵のクリックでするのでボタンを出さない
    let mut x = ox;
    for (i, b) in buttons.into_iter().enumerate() {
        if i == APP_BUTTON {
            continue;
        }
        put(b, x, below, s(BUTTON_W), s(DETAIL_H), tab != 0);
        x += s(BUTTON_W + BUTTON_GAP);
    }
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
        let name = v.want.take().or_else(|| {
            v.ids
                .get(v.selected)
                .map(|id| v.config.keymap(*id).name.clone())
        });
        v.config = config;
        v.ids = keyview::selectable(&v.config);
        let names = v.names();
        v.selected = name
            .and_then(|n| names.iter().position(|x| *x == n))
            .unwrap_or(0);
        v.rebuild();
        v.busy = false;
        (v.combo, names, v.selected)
    }) else {
        return;
    };
    fill_combo(combo, &names, selected);
    reload_table(hwnd);
}

/// 表の行を、いまのファイルから作り直す。
fn reload_table(hwnd: HWND) {
    let Some((tab, scope, list, chk_swaps)) =
        with_view(|v| (table_tab(v.tab), v.scope(), v.list, v.chk_swaps))
    else {
        return;
    };
    let swaps = send(chk_swaps, BM_GETCHECK, 0, 0) == 1;
    let rows = match current_source() {
        Some(source) => keyedit::table(&source, &scope, tab, swaps).unwrap_or_else(|e| {
            log!("キーの割り当ての表を作れない: {e}");
            Vec::new()
        }),
        _ => Vec::new(),
    };
    with_view(|v| v.rows = rows.clone());
    keyedit::fill(list, &rows);
    invalidate(hwnd);
}

/// 表のページのボタン。
fn table_command(hwnd: HWND, id: usize) {
    let Some((tab, scope, list, rows)) =
        with_view(|v| (table_tab(v.tab), v.scope(), v.list, v.rows.clone()))
    else {
        return;
    };
    let Some(source) = current_source() else {
        return;
    };
    let swaps = with_view(|v| v.chk_swaps).is_some_and(|c| send(c, BM_GETCHECK, 0, 0) == 1);
    let ctx = Ctx {
        owner: hwnd,
        source: &source,
        scope: &scope,
        tab,
        swaps,
    };
    let row = keyedit::selected(list).and_then(|i| rows.get(i));
    match (id, row) {
        (ID_ADD, _) => ctx.add(),
        (ID_EDIT, Some(r)) => ctx.edit(r),
        (ID_DELETE, Some(r)) => ctx.delete(r),
        (ID_APP, _) => {
            if let Some(name) = ctx.add_app() {
                with_view(|v| v.want = Some(name));
            }
        }
        _ => {}
    }
}

/// 書いている間の薄い絵をやめて、絵を作り直す。
fn end_busy(hwnd: HWND) {
    // SAFETY: このスレッドの窓。
    let _ = unsafe { KillTimer(Some(hwnd), TIMER_BUSY) };
    with_view(|v| {
        v.busy = false;
        v.rebuild();
    });
    invalidate(hwnd);
}

/// クリックやキーの結果を実行する。[`with_view`] の外で呼ぶ（ダイアログを出すので）。
fn perform(hwnd: HWND, act: Act) {
    match act {
        Act::Nothing => return,
        Act::Start => {
            keyedit::start_capture(hwnd);
            // SAFETY: このスレッドの窓。
            unsafe { SetTimer(Some(hwnd), TIMER_ID, 50, None) };
        }
        Act::Cancel | Act::Swap(..) => {
            keyedit::stop_capture();
            // SAFETY: このスレッドの窓。
            let _ = unsafe { KillTimer(Some(hwnd), TIMER_ID) };
        }
    }
    invalidate(hwnd);
    if let Act::Swap(from, to) = act
        && let Some((scope, method)) = with_view(|v| (v.scope(), v.method))
        && let Some(source) = current_source()
    {
        let sel = send(method, CB_GETCURSEL, 0, 0).max(0) as usize;
        let method = METHODS.get(sel).map_or(SwapMethod::Subst, |m| m.1);
        // 書いている間は絵を薄くする。書く前の絵が出ないよう、先に描いておく
        with_view(|v| v.busy = true);
        invalidate(hwnd);
        // SAFETY: このスレッドの窓。
        let _ = unsafe { UpdateWindow(hwnd) };
        let reloading = Ctx {
            owner: hwnd,
            source: &source,
            scope: &scope,
            tab: Tab::Swap,
            swaps: false,
        }
        .swap(from, to, method);
        if reloading {
            // 読み直した設定が届いたら（`refresh`）絵を作り直す。届かないときのために時間でも戻す
            // SAFETY: このスレッドの窓。
            unsafe { SetTimer(Some(hwnd), TIMER_BUSY, 5000, None) };
        } else {
            // レジストリの入替・何も書かなかったときは再読込が起きないので、ここで絵を作り直す
            end_busy(hwnd);
        }
    }
}

fn ui_thread() -> Result<(), String> {
    let config = current_config().ok_or("設定がまだ読み込まれていない")?;
    keyedit::init_controls();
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
            w!("キーの割り当て"),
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
    let tabs = child(hwnd, w!("SysTabControl32"), w!(""), tab, ID_TAB)?;
    for (i, name) in TAB_NAMES.into_iter().enumerate() {
        let item = TCITEMW {
            mask: TCIF_TEXT,
            pszText: PWSTR(name.as_ptr() as *mut u16),
            ..Default::default()
        };
        send(tabs, TCM_INSERTITEMW, i, &item as *const _ as isize);
    }
    let combo = child(
        hwnd,
        w!("COMBOBOX"),
        w!(""),
        CBS_DROPDOWNLIST | CBS_HASSTRINGS | WS_VSCROLL | tab,
        ID_COMBO,
    )?;
    let kbd = child(
        hwnd,
        w!("COMBOBOX"),
        w!(""),
        CBS_DROPDOWNLIST | CBS_HASSTRINGS | WS_VSCROLL | tab,
        ID_KBD,
    )?;
    let layouts = layout::all();
    for l in &layouts {
        send(
            kbd,
            CB_ADDSTRING,
            0,
            HSTRING::from(l.name).as_ptr() as isize,
        );
    }
    // 前に選んだ種類を覚えていればそれ。無ければ、`.mayu` が英語配列用（`USE104`）なら英語 104
    let use104 = current_source().is_some_and(|s| s.symbols.iter().any(|x| x == "USE104"));
    let saved = Ini::beside_exe().ok().and_then(|i| i.keyboard_layout());
    let kbd_index = layout::initial(saved.as_deref(), use104);
    send(kbd, CB_SETCURSEL, kbd_index, 0);
    let chk_swaps = child(
        hwnd,
        w!("BUTTON"),
        w!("キー入替の行も出す"),
        BS_AUTOCHECKBOX | tab,
        ID_SWAPS,
    )?;
    // 前に選んだ状態を覚えていればそれ。無ければ出す
    let show_swaps = Ini::beside_exe()
        .ok()
        .and_then(|i| i.show_swap_rows())
        .unwrap_or(true);
    send(chk_swaps, BM_SETCHECK, usize::from(show_swaps), 0);
    let method = child(
        hwnd,
        w!("COMBOBOX"),
        w!(""),
        CBS_DROPDOWNLIST | CBS_HASSTRINGS | WS_VSCROLL | tab,
        ID_METHOD,
    )?;
    for (name, _) in METHODS {
        send(method, CB_ADDSTRING, 0, name.as_ptr() as isize);
    }
    send(method, CB_SETCURSEL, 0, 0);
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
    let list = child(
        hwnd,
        w!("SysListView32"),
        w!(""),
        LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | WS_BORDER | tab,
        ID_LIST,
    )?;
    keyedit::init_list(list);
    let mut buttons = [HWND::default(); 4];
    for (i, (id, name)) in BUTTONS.into_iter().enumerate() {
        buttons[i] = child(hwnd, w!("BUTTON"), name, tab, id)?;
    }
    let show = Show {
        nav: true,
        numpad: true,
    };
    send(chk_nav, BM_SETCHECK, 1, 0);
    send(chk_numpad, BM_SETCHECK, 1, 0);
    let mut view = View {
        dpi,
        fonts: Fonts::new(dpi),
        combo,
        method,
        kbd,
        chk_swaps,
        registry: Vec::new(),
        chk_nav,
        chk_numpad,
        ids: keyview::selectable(&config),
        config,
        selected: 0,
        show,
        layout: layouts[kbd_index].clone(),
        scene: Vec::new(),
        hot: None,
        picked: None,
        tabs,
        tab: 0,
        pending: None,
        busy: false,
        list,
        buttons,
        rows: Vec::new(),
        want: None,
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
            if v.tab != 0 {
                // 「ショートカット」。部品の無い所を塗り、対象の段の下に区切りの線を引く
                let all = RECT {
                    left: 0,
                    top: 0,
                    right: cw,
                    bottom: ch,
                };
                FillRect(dc, &all, GetSysColorBrush(COLOR_BTNFACE));
                let y = scale(MARGIN + TAB_H + GAP + BAR_H, v.dpi);
                paint_rule(dc, y, cw, v.dpi);
                return;
            }
            let detail = v.detail();
            let guide = v.guide();
            let pic = Picture {
                scene: &v.scene,
                size,
                dpi: v.dpi,
                fonts: &v.fonts,
                hot: v.hot,
                picked: v.picked,
                detail: detail.as_ref(),
                choosing: v.pending.is_some(),
                busy: v.busy,
                guide: &guide,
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
            place(hwnd);
            reload_table(hwnd);
        }
        (ID_ADD | ID_EDIT | ID_DELETE | ID_APP, BN_CLICKED) => table_command(hwnd, id),
        (ID_SWAPS, BN_CLICKED) => {
            // 選んだ状態を覚えておく
            if let Some(chk) = with_view(|v| v.chk_swaps)
                && let Ok(ini) = Ini::beside_exe()
            {
                ini.set_show_swap_rows(send(chk, BM_GETCHECK, 0, 0) == 1);
            }
            reload_table(hwnd);
        }
        (ID_KBD, CBN_SELCHANGE) => {
            let Some(kbd) = with_view(|v| v.kbd) else {
                return;
            };
            let sel = send(kbd, CB_GETCURSEL, 0, 0).max(0) as usize;
            if let Some(layout) = layout::all().into_iter().nth(sel) {
                // 選んだ種類を覚えておく（次に窓を開いたときも同じ絵にする）
                if let Ok(ini) = Ini::beside_exe() {
                    ini.set_keyboard_layout(layout.id);
                }
                with_view(|v| {
                    v.layout = layout;
                    v.rebuild();
                });
                place(hwnd);
            }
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
        WM_NOTIFY => {
            // SAFETY: WM_NOTIFY の lParam は NMHDR を指す。
            let nm = unsafe { &*(lp.0 as *const NMHDR) };
            if nm.idFrom == ID_TAB && nm.code == TCN_SELCHANGE {
                let sel = send(nm.hwndFrom, TCM_GETCURSEL, 0, 0).max(0) as usize;
                with_view(|v| {
                    v.tab = sel;
                    v.rebuild();
                });
                place(hwnd);
                reload_table(hwnd);
                return LRESULT(0);
            }
            if nm.idFrom == ID_LIST && nm.code == NM_DBLCLK {
                table_command(hwnd, ID_EDIT);
                return LRESULT(0);
            }
            if nm.idFrom == ID_LIST && nm.code == NM_CUSTOMDRAW {
                return keyedit::custom_draw(lp, |i| {
                    with_view(|v| v.rows.get(i).map(|r| (r.own, r.editable))).flatten()
                });
            }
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
            let act = with_view(|v| v.click(p)).unwrap_or(Act::Nothing);
            invalidate(hwnd);
            perform(hwnd, act);
            return LRESULT(0);
        }
        keyedit::WM_CAPTURE => {
            let input = keyedit::captured(wp, lp);
            // SAFETY: 引数なし。
            let now = unsafe { GetTickCount64() };
            let act = with_view(|v| {
                let config = v.config.clone();
                let keymap = config.keymap(v.keymap_id());
                let outcome = v.pending.as_mut()?.feed(&config, keymap, input, now);
                Some(v.settle(outcome))
            })
            .flatten()
            .unwrap_or(Act::Nothing);
            perform(hwnd, act);
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_BUSY => {
            end_busy(hwnd);
            return LRESULT(0);
        }
        WM_TIMER => {
            // SAFETY: 引数なし。
            let now = unsafe { GetTickCount64() };
            let act = with_view(|v| {
                let outcome = v.pending.as_mut()?.tick(now);
                Some(v.settle(outcome))
            })
            .flatten()
            // 選んでいなければタイマーは要らない
            .unwrap_or(Act::Cancel);
            perform(hwnd, act);
            return LRESULT(0);
        }
        // ほかの窓に移ったら、選ぶのをやめる（キーを取ったままにしない）
        WM_ACTIVATE if wp.0 & 0xffff == 0 => {
            let was = with_view(|v| {
                let was = v.pending.take().is_some();
                if was {
                    v.picked = None;
                }
                was
            });
            if was == Some(true) {
                perform(hwnd, Act::Cancel);
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parser::load_str;
    use crate::engine::Input;

    const A: Key = Key::plain(0x1e);
    const B: Key = Key::plain(0x30);
    const H: Key = Key::plain(0x23);

    fn cap(key: Key, legend: &'static str) -> CapScene {
        CapScene {
            rect: Rect::new(0, 0, 4, 4),
            extra: None,
            key,
            legend,
            shown: Shown::Itself,
            origin: None,
            tone: Tone::Plain,
        }
    }

    /// 絵のキー。添字 0 が A、1 が B。
    fn scene() -> Vec<CapScene> {
        vec![cap(A, "A"), cap(B, "B")]
    }

    /// 入替先を選んでいる間の記録。
    fn recorder() -> Option<Recorder> {
        Some(Recorder::new(true, false))
    }

    /// H を押した記録。
    fn recorder_with_h() -> Option<Recorder> {
        let config = load_str("def key H = 0x23", "t", Path::new(".")).unwrap();
        let mut r = Recorder::new(true, false);
        r.feed(&config, config.keymap(KeymapId(0)), Input::down(H), 0);
        Some(r)
    }

    #[test]
    fn clicking_a_key_starts_choosing_its_target() {
        let (mut pending, mut picked) = (None, None);
        let act = click(&mut pending, &mut picked, &scene(), Some(0));
        assert_eq!(act, Act::Start);
        assert_eq!(picked, Some(0));
        assert!(pending.is_some());
    }

    #[test]
    fn clicking_outside_the_keys_does_nothing() {
        let (mut pending, mut picked) = (None, Some(0));
        let act = click(&mut pending, &mut picked, &scene(), None);
        assert_eq!(act, Act::Nothing);
        assert_eq!(picked, None);
        assert!(pending.is_none());
    }

    #[test]
    fn clicking_another_key_while_choosing_swaps_the_two() {
        let (mut pending, mut picked) = (recorder(), Some(0));
        let act = click(&mut pending, &mut picked, &scene(), Some(1));
        assert_eq!(act, Act::Swap(A, B));
        assert_eq!(picked, None);
        assert!(pending.is_none());
    }

    #[test]
    fn clicking_the_same_key_while_choosing_swaps_it_with_itself() {
        // 同じキーへの入替は、入替を消す合図
        let (mut pending, mut picked) = (recorder(), Some(0));
        let act = click(&mut pending, &mut picked, &scene(), Some(0));
        assert_eq!(act, Act::Swap(A, A));
    }

    #[test]
    fn clicking_outside_the_keys_while_choosing_cancels() {
        let (mut pending, mut picked) = (recorder(), Some(0));
        let act = click(&mut pending, &mut picked, &scene(), None);
        assert_eq!(act, Act::Cancel);
        assert_eq!(picked, None);
        assert!(pending.is_none());
    }

    #[test]
    fn a_pressed_key_while_choosing_is_the_target() {
        let (mut pending, mut picked) = (recorder_with_h(), Some(0));
        let act = settle(&mut pending, &mut picked, &scene(), Outcome::Changed);
        assert_eq!(act, Act::Swap(A, H));
        assert_eq!(picked, None);
        assert!(pending.is_none());
    }

    #[test]
    fn a_change_without_a_recorded_key_cancels() {
        let (mut pending, mut picked) = (recorder(), Some(0));
        let act = settle(&mut pending, &mut picked, &scene(), Outcome::Changed);
        assert_eq!(act, Act::Cancel);
    }

    #[test]
    fn a_long_press_of_escape_cancels_choosing() {
        let (mut pending, mut picked) = (recorder(), Some(0));
        let act = settle(&mut pending, &mut picked, &scene(), Outcome::Cancel);
        assert_eq!(act, Act::Cancel);
        assert_eq!(picked, None);
        assert!(pending.is_none());
    }

    #[test]
    fn a_long_press_of_enter_cancels_choosing() {
        let (mut pending, mut picked) = (recorder(), Some(0));
        let act = settle(&mut pending, &mut picked, &scene(), Outcome::Confirm);
        assert_eq!(act, Act::Cancel);
        assert_eq!(picked, None);
        assert!(pending.is_none());
    }

    #[test]
    fn a_key_that_changes_nothing_keeps_choosing() {
        let (mut pending, mut picked) = (recorder(), Some(0));
        let act = settle(&mut pending, &mut picked, &scene(), Outcome::Nothing);
        assert_eq!(act, Act::Nothing);
        assert_eq!(picked, Some(0));
        assert!(pending.is_some());
    }

    #[test]
    fn guide_starts_at_the_first_step() {
        assert_eq!(
            guide(false, None),
            Guide {
                steps: [
                    "入れ替えるキーをクリック".to_string(),
                    "入替先のキーを選ぶ".to_string()
                ],
                now: 0,
                hint: String::new(),
            }
        );
    }

    #[test]
    fn guide_names_the_key_while_choosing_its_target() {
        assert_eq!(
            guide(false, Some(&cap(A, "A"))),
            Guide {
                steps: [
                    "入れ替えるキー: 「A」".to_string(),
                    "入替先のキーをクリックするか、押す".to_string()
                ],
                now: 1,
                hint: "（同じキーで消す。Esc の長押しでやめる）".to_string(),
            }
        );
    }

    #[test]
    fn guide_shows_no_step_while_writing() {
        let g = guide(true, Some(&cap(A, "A")));
        assert_eq!(g.now, usize::MAX);
        assert_eq!(g.hint, "書き込んでいる…");
    }
}
