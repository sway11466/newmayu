//! キー入替とショートカットの編集の画面側（doc/backlog.md feature-23。yamy に無い）。
//!
//! 表の中身と書き換えは [`crate::keytable`] が決め、ここは Win32 の部品とファイルの読み書きをする。
//! 表のページはキーボードの絵の窓（[`crate::keyboard`]）の中に置く。
//!
//! - 表を出すとき・編集するときは、そのつど `.mayu` を読み直す（手で書き換えた後でも行番号がずれない）
//! - 編集はファイルに書き、読み込めることを確かめてから本体に再読込させる。読み込めなければ元に戻す
//! - キーの記録中は、本体のフックがキーを [`capture`] に渡し、エンジンには流さない
//! - レジストリの Scancode Map（[`crate::scanmap`]）は、読むのはそのまま、書くのは管理者の権限で
//!   `reg.exe` を動かす（権限の確認が出る）。書いた入替は Windows の再起動で効く

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{COLORREF, CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY, RegGetValueW};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Controls::{
    ICC_LISTVIEW_CLASSES, ICC_TAB_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, LVCF_FMT,
    LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCOLUMNW, LVIF_TEXT, LVITEMW, LVM_DELETEALLITEMS,
    LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETCOLUMNWIDTH,
    LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMTEXTW, LVNI_SELECTED, LVS_EX_FULLROWSELECT,
    NMLVCUSTOMDRAW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, GetKeyState, VK_RETURN};
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWLP_USERDATA, GetWindowTextW, GetWindowThreadProcessId, IDYES, IsWindowVisible,
    KillTimer, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_YESNO, MessageBoxW,
    PostMessageW, SW_HIDE, SendMessageW, SetTimer, SetWindowLongPtrW, ShowWindow, WM_ACTIVATE,
    WM_APP, WM_COMMAND, WM_INITDIALOG, WM_NCDESTROY, WM_TIMER,
};
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR};

use crate::config::parser::{self, Trace};
use crate::dialog::*;
use crate::engine::Input;
use crate::keytable::{self, Doc, EditError, Edits, Method, Row, Tab};
use crate::model::{BasicMod, Config, Edge, Key, KeymapId, LockState, ModState, ScanPrefix};
use crate::recorder::{Outcome, Recorder};
use crate::scanmap::{self, Entry};
use crate::srcedit::{self, Enc};
use crate::ui;

/// 読んでいる設定。最初に読む `.mayu` と、`define` 済みのシンボル。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub root: PathBuf,
    /// `root` が設定に書いてあるパスか（`include` を探す場所が変わる。`parser::load`）。
    pub root_in_setting: bool,
    pub symbols: Vec<String>,
}

/// いまのファイルを読み直したもの。
struct Fresh {
    config: Config,
    trace: Trace,
    files: HashMap<PathBuf, String>,
    root: PathBuf,
}

impl Fresh {
    fn load(source: &Source) -> Result<Fresh, String> {
        if source.root.as_os_str().is_empty() {
            return Err("設定が読み込まれていない".to_string());
        }
        let (config, trace) =
            parser::load_traced(&source.root, source.root_in_setting, &source.symbols)
                .map_err(|e| e.to_string())?;
        let mut files = HashMap::new();
        for path in std::iter::once(&source.root).chain(trace.iter().map(|s| &s.file)) {
            if !files.contains_key(path)
                && let Ok(bytes) = std::fs::read(path)
                && let Some((text, _)) = srcedit::decode(&bytes)
            {
                files.insert(path.clone(), text);
            }
        }
        Ok(Fresh {
            config,
            trace,
            files,
            root: source.root.clone(),
        })
    }

    fn doc(&self) -> Doc<'_> {
        Doc {
            config: &self.config,
            trace: &self.trace,
            files: &self.files,
            root: &self.root,
        }
    }

    fn scope(&self, name: &str) -> Option<KeymapId> {
        self.config
            .keymaps
            .iter()
            .position(|k| k.name == name)
            .map(KeymapId)
    }
}

/// 表の行。`scope` は対象のキーマップ名。
/// `swaps` なら、ショートカットの表にキー入替の形の行も出す。
pub fn table(source: &Source, scope: &str, tab: Tab, swaps: bool) -> Result<Vec<Row>, String> {
    let fresh = Fresh::load(source)?;
    let id = fresh
        .scope(scope)
        .ok_or_else(|| format!("キーマップ `{scope}` が無い"))?;
    Ok(keytable::rows_with(fresh.doc(), id, tab, swaps))
}

// ---- 表（リストビュー） ----

fn send(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: このスレッドで作った部品へ送る。
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(w)), Some(LPARAM(l))) }.0
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// リストビューとタブを使えるようにする。窓を作る前に呼ぶ。
pub fn init_controls() {
    let icc = INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_LISTVIEW_CLASSES | ICC_TAB_CLASSES,
    };
    // SAFETY: icc は有効な INITCOMMONCONTROLSEX。
    let _ = unsafe { InitCommonControlsEx(&icc) };
}

/// 列の名前と、幅の割合（合わせて 100）。
const COLUMNS: [(&str, i32); 4] = [("キー", 20), ("割り当て", 28), ("説明", 30), ("場所", 22)];

/// リストビューに列を作る。
pub fn init_list(list: HWND) {
    for (i, (name, _)) in COLUMNS.iter().enumerate() {
        let mut buf = wide(name);
        let col = LVCOLUMNW {
            mask: LVCF_FMT | LVCF_WIDTH | LVCF_TEXT,
            fmt: LVCFMT_LEFT,
            cx: 80,
            pszText: PWSTR(buf.as_mut_ptr()),
            ..Default::default()
        };
        send(list, LVM_INSERTCOLUMNW, i, &col as *const _ as isize);
    }
    send(
        list,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        LVS_EX_FULLROWSELECT as usize,
        LVS_EX_FULLROWSELECT as isize,
    );
}

/// 列の幅を、リストビューの幅 `width` に合わせる。
pub fn size_columns(list: HWND, width: i32) {
    // 縦のスクロールバーの分を空ける
    let width = (width - 24).max(100);
    for (i, (_, share)) in COLUMNS.iter().enumerate() {
        send(list, LVM_SETCOLUMNWIDTH, i, (width * share / 100) as isize);
    }
}

/// リストビューの中身を行に替える。
pub fn fill(list: HWND, rows: &[Row]) {
    send(list, LVM_DELETEALLITEMS, 0, 0);
    for (i, r) in rows.iter().enumerate() {
        let mut first = wide(&r.lhs);
        let item = LVITEMW {
            mask: LVIF_TEXT,
            iItem: i as i32,
            pszText: PWSTR(first.as_mut_ptr()),
            ..Default::default()
        };
        send(list, LVM_INSERTITEMW, 0, &item as *const _ as isize);
        let place = if r.own {
            r.place.clone()
        } else {
            format!("{}（引き継ぎ）", r.place)
        };
        for (sub, text) in [(1, &r.rhs), (2, &r.comment), (3, &place)] {
            let mut buf = wide(text);
            let item = LVITEMW {
                iSubItem: sub,
                pszText: PWSTR(buf.as_mut_ptr()),
                ..Default::default()
            };
            send(list, LVM_SETITEMTEXTW, i, &item as *const _ as isize);
        }
    }
}

/// 選ばれている行。
pub fn selected(list: HWND) -> Option<usize> {
    let i = send(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
    (i >= 0).then_some(i as usize)
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

/// 行の色分け（`NM_CUSTOMDRAW`）。引き継いだ行は薄い色、編集できない行は灰色の字。
/// `row` は行の（自分の行か, 編集できるか）。
pub fn custom_draw(lp: LPARAM, row: impl Fn(usize) -> Option<(bool, bool)>) -> LRESULT {
    const CDDS_PREPAINT: u32 = 0x1;
    const CDDS_ITEMPREPAINT: u32 = 0x10001;
    const CDRF_NOTIFYITEMDRAW: isize = 0x20;
    // SAFETY: リストビューの NM_CUSTOMDRAW の lParam は NMLVCUSTOMDRAW を指す。
    let cd = unsafe { &mut *(lp.0 as *mut NMLVCUSTOMDRAW) };
    match cd.nmcd.dwDrawStage.0 {
        CDDS_PREPAINT => LRESULT(CDRF_NOTIFYITEMDRAW),
        CDDS_ITEMPREPAINT => {
            if let Some((own, editable)) = row(cd.nmcd.dwItemSpec) {
                if !own {
                    cd.clrTextBk = rgb(236, 236, 236);
                }
                if !own || !editable {
                    cd.clrText = rgb(110, 110, 110);
                }
            }
            LRESULT(0)
        }
        _ => LRESULT(0),
    }
}

// ---- メッセージ ----

const TITLE: &str = "キーの割り当て - newmayu";

pub fn warn(owner: HWND, text: &str) {
    // SAFETY: 文字列は NUL 終端の UTF-16（HSTRING）。
    unsafe {
        MessageBoxW(
            Some(owner),
            &HSTRING::from(text),
            &HSTRING::from(TITLE),
            MB_OK | MB_ICONWARNING,
        );
    }
}

fn info(owner: HWND, text: &str) {
    // SAFETY: 文字列は NUL 終端の UTF-16（HSTRING）。
    unsafe {
        MessageBoxW(
            Some(owner),
            &HSTRING::from(text),
            &HSTRING::from(TITLE),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

fn ask(owner: HWND, text: &str) -> bool {
    // SAFETY: 文字列は NUL 終端の UTF-16（HSTRING）。
    let r = unsafe {
        MessageBoxW(
            Some(owner),
            &HSTRING::from(text),
            &HSTRING::from(TITLE),
            MB_YESNO | MB_ICONQUESTION,
        )
    };
    r == IDYES
}

// ---- ファイルへの書き込み ----

/// 書くファイル 1 つ（パス, 書く前の中身（無かったファイルは `None`）, 書く中身）。
type Planned<'a> = (&'a PathBuf, Option<Vec<u8>>, Vec<u8>);

/// 書き換えをファイルに書き、読み込めることを確かめてから本体に再読込させる。
/// 読み込めなければ元に戻す。
fn apply(source: &Source, edits: &Edits) -> Result<(), String> {
    let root_enc = std::fs::read(&source.root)
        .ok()
        .and_then(|b| srcedit::decode(&b))
        .map_or(Enc::Utf8, |(_, e)| e);
    // 書く前に全部のバイト列を作る（途中で失敗して半分だけ書かれるのを避ける）
    let mut plan = Vec::new();
    for (path, text) in edits {
        let before = std::fs::read(path).ok();
        let enc = before
            .as_deref()
            .and_then(srcedit::decode)
            .map_or(root_enc, |(_, e)| e);
        let Some(bytes) = srcedit::encode(text, enc) else {
            return Err(format!(
                "{}: このファイルの文字コード（Shift_JIS）で書けない文字がある",
                path.display()
            ));
        };
        plan.push((path, before, bytes));
    }
    let restore = |plan: &[Planned]| {
        for (path, before, _) in plan {
            let _ = match before {
                Some(b) => std::fs::write(path, b),
                None => std::fs::remove_file(path),
            };
        }
    };
    for (i, (path, _, bytes)) in plan.iter().enumerate() {
        if let Err(e) = std::fs::write(path, bytes) {
            restore(&plan[..=i]);
            return Err(format!("{}: 書けない: {e}", path.display()));
        }
    }
    if let Err(e) = parser::load_traced(&source.root, source.root_in_setting, &source.symbols) {
        restore(&plan);
        return Err(format!(
            "書き換えた設定が読み込めないので、元に戻した。\n{e}"
        ));
    }
    ui::post_reload();
    Ok(())
}

// ---- レジストリの Scancode Map ----

const SCANMAP_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Keyboard Layout";
const SCANMAP_VALUE: &str = "Scancode Map";

/// レジストリの Scancode Map の入替。値が無い・読めない・形が違うなら空。
pub fn read_scanmap() -> Vec<Entry> {
    let mut buf = vec![0u8; 4096];
    let mut size = buf.len() as u32;
    // SAFETY: 文字列は NUL 終端の UTF-16（HSTRING）。buf は書き込み先、size はその長さ。
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from(SCANMAP_KEY),
            &HSTRING::from(SCANMAP_VALUE),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if r.is_err() {
        return Vec::new();
    }
    scanmap::parse(&buf[..size as usize]).unwrap_or_default()
}

/// Scancode Map を書く。管理者の権限で `reg.exe` を動かし、書けたことを読み直して確かめる。
fn write_scanmap(owner: HWND, entries: &[Entry]) -> Result<(), String> {
    let key = format!(r"HKLM\{SCANMAP_KEY}");
    let params = if entries.is_empty() {
        format!(r#"delete "{key}" /v "{SCANMAP_VALUE}" /f"#)
    } else {
        let bytes = scanmap::build(entries).ok_or("レジストリに書けないキーがある")?;
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        format!(r#"add "{key}" /v "{SCANMAP_VALUE}" /t REG_BINARY /d {hex} /f"#)
    };
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let exe = HSTRING::from(format!(r"{root}\System32\reg.exe"));
    let params = HSTRING::from(params);
    let verb = HSTRING::from("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        hwnd: owner,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: info は cbSize を埋めた SHELLEXECUTEINFOW。文字列はこの関数の間生きている。
    if unsafe { ShellExecuteExW(&mut info) }.is_err() {
        return Err("レジストリに書かなかった（管理者の権限の確認が取り消された）。".to_string());
    }
    if !info.hProcess.is_invalid() {
        // SAFETY: ShellExecuteExW が返したプロセスのハンドル。待ってから閉じる。
        unsafe {
            WaitForSingleObject(info.hProcess, 30_000);
            let _ = CloseHandle(info.hProcess);
        }
    }
    if read_scanmap() != entries {
        return Err("レジストリに書けなかった。".to_string());
    }
    Ok(())
}

// ---- 表のボタン ----

/// 物理キー `from` のキー入替の行。全体なら `def subst` を先に探す。
fn swap_row(doc: Doc, id: KeymapId, from: Key) -> Option<Row> {
    let config = doc.config;
    let after = looked(config, from);
    let rows = keytable::rows(doc, id, Tab::Swap);
    let is = |r: &Row, key: Key| {
        keytable::parse_strokes(config, &r.lhs)
            .is_ok_and(|s| s == [keytable::Stroke::new(&[], key)])
    };
    let global = id == KeymapId(0);
    rows.iter()
        .find(|r| global && r.method == Method::Subst && is(r, from))
        .or_else(|| {
            rows.iter()
                .find(|r| r.method == Method::Keymap && is(r, after))
        })
        .cloned()
}

/// 絵から新しく足す入替の方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapMethod {
    /// `def subst`。全体だけ。
    Subst,
    /// キーマップの中の `key`。
    Keymap,
    /// レジストリの Scancode Map。全体だけ。
    Registry,
}

/// 絵で選んだ入替を、どこにどう書くか。
#[derive(Debug, PartialEq, Eq)]
enum SwapPlan {
    /// 何もしない（消せる入替が無いのに同じキーを選んだ。選ぶのをやめただけ）。
    Nothing,
    /// 書かずに、理由を出す。
    Refuse(&'static str),
    /// レジストリの Scancode Map を、この入替の並びにする。
    Registry(Vec<Entry>),
    /// `.mayu` を書き換える。
    Mayu(Result<Edits, EditError>),
}

const REGISTRY_ONLY_IN_GLOBAL: &str =
    "このキーはレジストリで入れ替わっている。全体（Global）を選んで変える。";
const NOT_WRITABLE_TO_REGISTRY: &str = "このキーはレジストリでは入れ替えられない。";
const NOT_EDITABLE: &str = "このキーの割り当ては、画面では変えられない。`.mayu` を直接編集する。";

/// 物理キー `from` を物理キー `to` に入れ替える（同じキーなら入替を消す）とき、どこにどう書くかを決める。
/// `id` は選んでいるキーマップ、`registry` はいまのレジストリの入替、`method` は新しく足すときの方式。
///
/// 既に入替があれば、それが書かれている方式のまま変える（レジストリ、`def subst`、キーマップの中の順に探す）。
/// 無ければ `method` の方式で足す（レジストリと `def subst` は全体だけ。アプリならキーマップの中）。
/// `.mayu` に書く入替先は、`def subst` を当てた後のキー（押して出るキー）。レジストリはキーそのまま。
fn plan_swap(
    doc: Doc,
    id: KeymapId,
    mut registry: Vec<Entry>,
    from: Key,
    to: Key,
    method: SwapMethod,
) -> SwapPlan {
    let config = doc.config;
    let global = id == KeymapId(0);
    let in_registry = scanmap::find(&registry, from).is_some();
    let row = swap_row(doc, id, from);
    if in_registry || (row.is_none() && global && method == SwapMethod::Registry) {
        if !global {
            return SwapPlan::Refuse(REGISTRY_ONLY_IN_GLOBAL);
        }
        if from == to {
            if !in_registry {
                return SwapPlan::Nothing;
            }
            scanmap::remove(&mut registry, from);
        } else if !scanmap::writable(from) || !scanmap::writable(to) {
            return SwapPlan::Refuse(NOT_WRITABLE_TO_REGISTRY);
        } else {
            scanmap::set(&mut registry, from, Some(to));
        }
        return SwapPlan::Registry(registry);
    }
    if from == to {
        // 消せる入替が無ければ、選ぶのをやめただけ
        return match row.filter(|r| r.own && r.editable) {
            Some(row) => SwapPlan::Mayu(keytable::remove(doc, &row)),
            None => SwapPlan::Nothing,
        };
    }
    let rhs = config.key_name(looked(config, to));
    SwapPlan::Mayu(match row {
        Some(row) if !row.editable => return SwapPlan::Refuse(NOT_EDITABLE),
        Some(row) => keytable::update(doc, id, Tab::Swap, &row, &rhs, &row.comment),
        None => {
            let (lhs, method) = if global && method != SwapMethod::Keymap {
                (config.key_name(from), Method::Subst)
            } else {
                (config.key_name(looked(config, from)), Method::Keymap)
            };
            keytable::add(doc, id, Tab::Swap, &lhs, &rhs, "", method, false)
        }
    })
}

/// ボタンを押したときの状況。
pub struct Ctx<'a> {
    pub owner: HWND,
    pub source: &'a Source,
    /// 対象のキーマップ名。
    pub scope: &'a str,
    pub tab: Tab,
    /// ショートカットの表に、キー入替の形の行も出している。
    pub swaps: bool,
}

const STALE: &str =
    "設定ファイルが、表を出した後に変わっている。トレイの「設定の再読込」をしてからやり直す。";

impl Ctx<'_> {
    fn fresh(&self) -> Option<(Fresh, KeymapId)> {
        let fresh = match Fresh::load(self.source) {
            Ok(f) => f,
            Err(e) => {
                warn(self.owner, &format!("設定を読めない。\n{e}"));
                return None;
            }
        };
        let Some(id) = fresh.scope(self.scope) else {
            warn(self.owner, STALE);
            return None;
        };
        Some((fresh, id))
    }

    /// 表の行が、いまのファイルでも同じか。
    fn still(&self, fresh: &Fresh, id: KeymapId, row: &Row) -> bool {
        let ok = keytable::rows_with(fresh.doc(), id, self.tab, self.swaps).contains(row);
        if !ok {
            warn(self.owner, STALE);
        }
        ok
    }

    fn finish(&self, result: Result<Edits, EditError>) -> bool {
        let edits = match result {
            Ok(e) => e,
            Err(EditError::Message(m)) => {
                warn(self.owner, &m);
                return false;
            }
            Err(EditError::Occupied { stroke, rhs }) => {
                warn(
                    self.owner,
                    &format!("`{stroke}` には `{rhs}` が割り当てられている。"),
                );
                return false;
            }
        };
        match apply(self.source, &edits) {
            Ok(()) => true,
            Err(e) => {
                warn(self.owner, &e);
                false
            }
        }
    }

    /// 絵で選んだキーの入替を、すぐに書く。`from` は入れ替える物理キー、`to` は入替先の物理キー。
    /// 同じキーなら、そのキーの入替を消す。
    ///
    /// どこにどう書くかは [`plan_swap`] が決める。
    ///
    /// `.mayu` を書いて本体に再読込を頼んだら真を返す（読み直した設定が、この後で届く）。
    pub fn swap(&self, from: Key, to: Key, method: SwapMethod) -> bool {
        let Some((fresh, id)) = self.fresh() else {
            return false;
        };
        match plan_swap(fresh.doc(), id, read_scanmap(), from, to, method) {
            SwapPlan::Nothing => false,
            SwapPlan::Refuse(reason) => {
                warn(self.owner, reason);
                false
            }
            SwapPlan::Registry(entries) => {
                match write_scanmap(self.owner, &entries) {
                    Ok(()) => info(
                        self.owner,
                        "レジストリに書いた。Windows を再起動すると効く。",
                    ),
                    Err(e) => warn(self.owner, &e),
                }
                false
            }
            SwapPlan::Mayu(result) => self.finish(result),
        }
    }

    /// 「追加」。
    pub fn add(&self) {
        let Some((fresh, id)) = self.fresh() else {
            return;
        };
        let global = id == KeymapId(0);
        let mut form = Form {
            lhs: String::new(),
            rhs: String::new(),
            comment: String::new(),
            method: if self.tab == Tab::Swap && global {
                Method::Subst
            } else {
                Method::Keymap
            },
            lhs_fixed: false,
            method_fixed: !(self.tab == Tab::Swap && global),
        };
        if !run_form(self.owner, &mut form, &fresh.config, id, self.tab) {
            return;
        }
        let add = |replace| {
            keytable::add(
                fresh.doc(),
                id,
                self.tab,
                &form.lhs,
                &form.rhs,
                &form.comment,
                form.method,
                replace,
            )
        };
        let mut result = add(false);
        if let Err(EditError::Occupied { stroke, rhs }) = &result {
            let text = format!(
                "`{stroke}` には `{rhs}` が割り当てられている。\n2 ストロークの入口に変えると、この割り当ては効かなくなる。\n変えるか?"
            );
            if !ask(self.owner, &text) {
                return;
            }
            result = add(true);
        }
        self.finish(result);
    }

    /// 「編集」。
    pub fn edit(&self, row: &Row) {
        let Some((fresh, id)) = self.fresh() else {
            return;
        };
        if !self.still(&fresh, id, row) {
            return;
        }
        if !row.editable {
            warn(
                self.owner,
                "この行は画面では編集できない（キーの並び以外の割り当て）。`.mayu` を直接編集する。",
            );
            return;
        }
        let mut form = Form {
            lhs: row.lhs.clone(),
            rhs: row.rhs.clone(),
            comment: row.comment.clone(),
            method: row.method,
            // キーを変えられるのは、ショートカットの自分の行
            lhs_fixed: !(self.tab == Tab::Shortcut && row.own),
            method_fixed: true,
        };
        if !run_form(self.owner, &mut form, &fresh.config, id, self.tab) {
            return;
        }
        self.finish(keytable::rekey(
            fresh.doc(),
            id,
            self.tab,
            row,
            &form.lhs,
            &form.rhs,
            &form.comment,
        ));
    }

    /// 「削除」。
    pub fn delete(&self, row: &Row) {
        let Some((fresh, id)) = self.fresh() else {
            return;
        };
        if !self.still(&fresh, id, row) {
            return;
        }
        if !row.own {
            warn(
                self.owner,
                &format!("引き継いだ行は消せない（{} に書かれている）。", row.place),
            );
            return;
        }
        if !row.editable {
            warn(
                self.owner,
                "この行は画面では消せない。`.mayu` を直接編集する。",
            );
            return;
        }
        if !ask(
            self.owner,
            &format!("`{}` → `{}` を消すか?", row.lhs, row.rhs),
        ) {
            return;
        }
        self.finish(keytable::remove(fresh.doc(), row));
    }

    /// 「アプリを追加」。足したら、そのキーマップ名を返す。
    pub fn add_app(&self) -> Option<String> {
        let (fresh, _) = self.fresh()?;
        let (name, exe) = pick_app(self.owner)?;
        let result = keytable::add_app(fresh.doc(), &name, &exe);
        if let Ok(edits) = &result
            && let Some((path, _)) = edits.iter().find(|(p, _)| !fresh.files.contains_key(p))
            && path.exists()
        {
            warn(self.owner, &format!("{} は既にある。", path.display()));
            return None;
        }
        self.finish(result).then(|| keytable::ident(&name))
    }
}

// ---- キーの記録の受け口 ----

/// 記録中のダイアログ（無ければ 0）。
static RECORDING: AtomicIsize = AtomicIsize::new(0);
/// 押したのをここで受けたキー。離したのもここで受ける（エンジンに離しだけが流れないように）。
static CAPTURED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// 記録中の窓へ届ける、キーの押し・離し。[`captured`] で読む。
pub const WM_CAPTURE: u32 = WM_APP + 20;

/// キーを `hwnd` に届け始める（[`WM_CAPTURE`]）。エンジンには流れなくなる。
pub fn start_capture(hwnd: HWND) {
    RECORDING.store(hwnd.0 as isize, Ordering::SeqCst);
}

/// キーを届けるのをやめる。押したままのキーの離しは、引き続きここで受けて捨てる。
pub fn stop_capture() {
    RECORDING.store(0, Ordering::SeqCst);
}

/// [`WM_CAPTURE`] の中身。
pub fn captured(w: WPARAM, l: LPARAM) -> Input {
    let key = unpack(w.0);
    if l.0 == 0 {
        Input::down(key)
    } else {
        Input::up(key)
    }
}

/// `def subst` を当てた後のキー（キーマップはこのキーで引かれる）。
pub fn looked(config: &Config, key: Key) -> Key {
    config
        .substitute(key, ModState::empty(), LockState::empty(), Edge::Down)
        .map_or(key, |s| s.to_key)
}

fn pack(key: Key) -> Option<usize> {
    let [c] = key.codes() else {
        return None;
    };
    let prefix = match c.prefix {
        ScanPrefix::None => 0,
        ScanPrefix::E0 => 1,
        ScanPrefix::E1 => 2,
    };
    Some(prefix << 8 | c.code as usize)
}

fn unpack(v: usize) -> Key {
    let prefix = match v >> 8 {
        1 => ScanPrefix::E0,
        2 => ScanPrefix::E1,
        _ => ScanPrefix::None,
    };
    Key::new(prefix, (v & 0xff) as u8)
}

/// 本体のフックから呼ぶ。記録中ならキーをダイアログへ渡して真を返す（呼び手はキーを流さない）。
pub fn capture(input: Input) -> bool {
    let Some(code) = pack(input.key) else {
        return false;
    };
    let h = RECORDING.load(Ordering::SeqCst);
    let Ok(mut captured) = CAPTURED.lock() else {
        return false;
    };
    let was_down = captured.contains(&code);
    match input.edge {
        Edge::Down if h == 0 => return false,
        Edge::Down => {
            if !was_down {
                captured.push(code);
            }
        }
        Edge::Up if !was_down => return false,
        Edge::Up => captured.retain(|c| *c != code),
    }
    if h != 0 {
        let up = (input.edge == Edge::Up) as isize;
        // SAFETY: 窓へ知らせるだけ。窓が無くなっていれば失敗する。
        let sent = unsafe {
            PostMessageW(
                Some(HWND(h as *mut _)),
                WM_CAPTURE,
                WPARAM(code),
                LPARAM(up),
            )
        };
        if sent.is_err() {
            RECORDING.store(0, Ordering::SeqCst);
        }
    }
    true
}

// ---- 編集のダイアログ ----

/// ダイアログの中身。
struct Form {
    lhs: String,
    rhs: String,
    comment: String,
    method: Method,
    /// 左辺は変えられない（既にある行の編集。ショートカットの自分の行は除く）。
    lhs_fixed: bool,
    /// 方式は変えられない。
    method_fixed: bool,
}

const IDC_LHS: i32 = 301;
const IDC_LHS_REC: i32 = 302;
const IDC_RHS: i32 = 303;
const IDC_RHS_REC: i32 = 304;
const IDC_COMMENT: i32 = 305;
const IDC_METHOD: i32 = 306;
const IDC_METHOD_LABEL: i32 = 307;
const IDC_STATUS: i32 = 308;
const IDC_CONFIRM: i32 = 309;
const IDC_ABORT: i32 = 310;
const IDC_CLEAR: i32 = 311;
const IDC_LHS_LIST: i32 = 312;
const IDC_RHS_LIST: i32 = 313;

const CBS_DROPDOWNLIST: u32 = 0x3;
const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const EM_SETREADONLY: u32 = 0x00CF;
const TIMER_ID: usize = 1;

/// 記録中の状態。
struct Recording {
    /// 記録している欄（`IDC_LHS` か `IDC_RHS`）。
    field: i32,
    recorder: Recorder,
    /// 取り消したときに戻す、記録を始める前の文字列。
    before: String,
}

struct FormState<'a> {
    form: &'a mut Form,
    config: &'a Config,
    scope: KeymapId,
    tab: Tab,
    recording: Option<Recording>,
}

fn run_form(owner: HWND, form: &mut Form, config: &Config, scope: KeymapId, tab: Tab) -> bool {
    let caption = match (tab, form.lhs_fixed) {
        (Tab::Swap, false) => "キー入替の追加",
        (Tab::Swap, true) => "キー入替の編集",
        (Tab::Shortcut, false) => "ショートカットの追加",
        (Tab::Shortcut, true) => "ショートカットの編集",
    };
    let mut t = Template::new(
        DS_CENTERMOUSE | WS_POPUP | WS_CAPTION | WS_SYSMENU,
        (0, 0, 296, 114),
        caption,
    );
    let label = SS_LEFT;
    let edit = ES_AUTOHSCROLL | WS_BORDER | WS_TABSTOP;
    let button = BS_PUSHBUTTON | WS_TABSTOP;
    t.item(Class::Atom(STATIC), "キー(&K):", -1, (7, 9, 42, 8), label)
        .item(Class::Atom(EDIT), "", IDC_LHS, (50, 7, 140, 12), edit)
        .item(
            Class::Atom(BUTTON),
            "記録",
            IDC_LHS_REC,
            (194, 6, 45, 14),
            button,
        )
        .item(
            Class::Atom(BUTTON),
            "一覧...",
            IDC_LHS_LIST,
            (243, 6, 46, 14),
            button,
        )
        .item(
            Class::Atom(STATIC),
            "割り当て(&A):",
            -1,
            (7, 27, 42, 8),
            label,
        )
        .item(Class::Atom(EDIT), "", IDC_RHS, (50, 25, 140, 12), edit)
        .item(
            Class::Atom(BUTTON),
            "記録",
            IDC_RHS_REC,
            (194, 24, 45, 14),
            button,
        )
        .item(
            Class::Atom(BUTTON),
            "一覧...",
            IDC_RHS_LIST,
            (243, 24, 46, 14),
            button,
        )
        .item(Class::Atom(STATIC), "説明(&D):", -1, (7, 45, 42, 8), label)
        .item(Class::Atom(EDIT), "", IDC_COMMENT, (50, 43, 239, 12), edit)
        .item(
            Class::Atom(STATIC),
            "方式(&M):",
            IDC_METHOD_LABEL,
            (7, 63, 42, 8),
            label,
        )
        .item(
            Class::Name("COMBOBOX"),
            "",
            IDC_METHOD,
            (50, 61, 239, 60),
            CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP,
        )
        .item(Class::Atom(STATIC), "", IDC_STATUS, (7, 80, 282, 8), label)
        .item(
            Class::Atom(BUTTON),
            "確定",
            IDC_CONFIRM,
            (7, 93, 36, 14),
            button,
        )
        .item(
            Class::Atom(BUTTON),
            "取消",
            IDC_ABORT,
            (46, 93, 36, 14),
            button,
        )
        .item(
            Class::Atom(BUTTON),
            "クリア",
            IDC_CLEAR,
            (85, 93, 36, 14),
            button,
        )
        .item(
            Class::Atom(BUTTON),
            "OK",
            IDOK,
            (196, 93, 44, 14),
            BS_DEFPUSHBUTTON | WS_TABSTOP,
        )
        .item(
            Class::Atom(BUTTON),
            "キャンセル",
            IDCANCEL,
            (244, 93, 45, 14),
            button,
        );
    let mut state = FormState {
        form,
        config,
        scope,
        tab,
        recording: None,
    };
    let r = t.run(
        Some(owner),
        form_proc,
        LPARAM(&mut state as *mut FormState as isize),
    );
    RECORDING.store(0, Ordering::SeqCst);
    r == 1
}

const IDLE: &str = "欄で Enter を押すか「記録」を押すと、押したキーが入る。「一覧」からも選べる。";
const BUSY: &str = "記録中。Enter の長押しで確定、Esc の長押しで取り消し。";

impl FormState<'_> {
    fn enable(&self, dlg: HWND) {
        let busy = self.recording.is_some();
        let set = |id: i32, on: bool| {
            if let Some(h) = item(dlg, id) {
                // SAFETY: ダイアログの子。
                let _ = unsafe { EnableWindow(h, on) };
            }
        };
        for id in [IDC_CONFIRM, IDC_ABORT, IDC_CLEAR] {
            set(id, busy);
        }
        set(IDC_LHS_REC, !busy && !self.form.lhs_fixed);
        set(IDC_RHS_REC, !busy);
        set(IDC_LHS_LIST, !busy && !self.form.lhs_fixed);
        set(IDC_RHS_LIST, !busy);
        set(IDC_METHOD, !busy && !self.form.method_fixed);
        if let Some(h) = item(dlg, IDC_STATUS) {
            set_text(h, if busy { BUSY } else { IDLE });
        }
    }

    fn method(&self, dlg: HWND) -> Method {
        match item(dlg, IDC_METHOD).map(|h| send(h, CB_GETCURSEL, 0, 0)) {
            Some(0) => Method::Subst,
            _ => Method::Keymap,
        }
    }

    fn start(&mut self, dlg: HWND, field: i32) {
        if self.recording.is_some() || (field == IDC_LHS && self.form.lhs_fixed) {
            return;
        }
        let Some(h) = item(dlg, field) else { return };
        // `def subst` の左辺は、置き換える前の物理キーで書く
        let subst =
            !(self.tab == Tab::Swap && field == IDC_LHS && self.method(dlg) == Method::Subst);
        self.recording = Some(Recording {
            field,
            recorder: Recorder::new(self.tab == Tab::Swap, subst),
            before: text(h),
        });
        if let Ok(mut c) = CAPTURED.lock() {
            c.clear();
        }
        RECORDING.store(dlg.0 as isize, Ordering::SeqCst);
        // SAFETY: dlg はこのダイアログ。
        unsafe { SetTimer(Some(dlg), TIMER_ID, 50, None) };
        self.enable(dlg);
    }

    /// 記録をやめる。`keep` でなければ欄を記録の前に戻す。
    fn stop(&mut self, dlg: HWND, keep: bool) {
        let Some(rec) = self.recording.take() else {
            return;
        };
        RECORDING.store(0, Ordering::SeqCst);
        // SAFETY: dlg はこのダイアログ。
        let _ = unsafe { KillTimer(Some(dlg), TIMER_ID) };
        if !keep && let Some(h) = item(dlg, rec.field) {
            set_text(h, &rec.before);
        }
        self.enable(dlg);
    }

    fn outcome(&mut self, dlg: HWND, outcome: Outcome) {
        match outcome {
            Outcome::Nothing => {}
            Outcome::Changed => self.show(dlg),
            Outcome::Confirm => self.stop(dlg, true),
            Outcome::Cancel => self.stop(dlg, false),
        }
    }

    /// 記録したキーを欄に出す。
    fn show(&self, dlg: HWND) {
        if let Some(rec) = &self.recording
            && let Some(h) = item(dlg, rec.field)
        {
            set_text(
                h,
                &keytable::strokes_text(self.config, rec.recorder.strokes()),
            );
        }
    }

    /// 「一覧」。選んだキーを欄の後ろに足す（キー入替では欄のキーと入れ替える）。
    fn pick(&mut self, dlg: HWND, field: i32) {
        if self.recording.is_some() || (field == IDC_LHS && self.form.lhs_fixed) {
            return;
        }
        let Some(h) = item(dlg, field) else { return };
        if let Some(stroke) = pick_key(dlg, self.config, self.tab == Tab::Swap) {
            let single = self.tab == Tab::Swap;
            set_text(h, &keytable::append_stroke(&text(h), &stroke, single));
        }
    }

    fn command(&mut self, dlg: HWND, id: i32) {
        match id {
            IDC_LHS_REC => self.start(dlg, IDC_LHS),
            IDC_RHS_REC => self.start(dlg, IDC_RHS),
            IDC_LHS_LIST => self.pick(dlg, IDC_LHS),
            IDC_RHS_LIST => self.pick(dlg, IDC_RHS),
            IDC_CONFIRM => self.stop(dlg, true),
            IDC_ABORT => self.stop(dlg, false),
            IDC_CLEAR => {
                if let Some(rec) = &mut self.recording {
                    rec.recorder.clear();
                }
                self.show(dlg);
            }
            IDOK => {
                // 欄で Enter を押したら記録を始める（OK ボタンを押したのではない）
                // マウスで OK を押したときは、欄にフォーカスが残っていても記録を始めない
                // SAFETY: 引数なし。キーの状態を聞くだけ。
                let (focus, enter) = unsafe { (GetFocus(), GetKeyState(VK_RETURN.0 as i32) < 0) };
                for field in [IDC_LHS, IDC_RHS] {
                    if enter
                        && self.recording.is_none()
                        && item(dlg, field) == Some(focus)
                        && !(field == IDC_LHS && self.form.lhs_fixed)
                    {
                        self.start(dlg, field);
                        return;
                    }
                }
                self.stop(dlg, true);
                let read = |id: i32| item(dlg, id).map(text).unwrap_or_default();
                self.form.lhs = read(IDC_LHS);
                self.form.rhs = read(IDC_RHS);
                self.form.comment = read(IDC_COMMENT);
                self.form.method = self.method(dlg);
                end(dlg, 1);
            }
            IDCANCEL => {
                self.stop(dlg, false);
                end(dlg, 0);
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn form_proc(dlg: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            // SAFETY: run_form が渡した FormState。ダイアログが閉じるまで生きている。
            unsafe { SetWindowLongPtrW(dlg, GWLP_USERDATA, l.0) };
            let Some(s) = state::<FormState>(dlg) else {
                return 0;
            };
            for (id, v) in [
                (IDC_LHS, &s.form.lhs),
                (IDC_RHS, &s.form.rhs),
                (IDC_COMMENT, &s.form.comment),
            ] {
                if let Some(h) = item(dlg, id) {
                    set_text(h, v);
                }
            }
            if s.form.lhs_fixed
                && let Some(h) = item(dlg, IDC_LHS)
            {
                send(h, EM_SETREADONLY, 1, 0);
            }
            if let Some(h) = item(dlg, IDC_METHOD) {
                for name in [
                    "def subst（キーマップを引く前に置き換える）",
                    "キーマップの中で置き換える",
                ] {
                    send(h, CB_ADDSTRING, 0, HSTRING::from(name).as_ptr() as isize);
                }
                send(
                    h,
                    CB_SETCURSEL,
                    (s.form.method == Method::Keymap) as usize,
                    0,
                );
            }
            if s.tab == Tab::Shortcut {
                for id in [IDC_METHOD, IDC_METHOD_LABEL] {
                    if let Some(h) = item(dlg, id) {
                        // SAFETY: ダイアログの子。
                        let _ = unsafe { ShowWindow(h, SW_HIDE) };
                    }
                }
            }
            s.enable(dlg);
            1
        }
        WM_COMMAND => {
            if let Some(s) = state::<FormState>(dlg) {
                s.command(dlg, loword(w));
            }
            1
        }
        WM_CAPTURE => {
            if let Some(s) = state::<FormState>(dlg) {
                let config = s.config;
                let keymap = config.keymap(s.scope);
                let key = unpack(w.0);
                let input = if l.0 == 0 {
                    Input::down(key)
                } else {
                    Input::up(key)
                };
                // SAFETY: 引数なし。
                let now = unsafe { GetTickCount64() };
                let outcome = s
                    .recording
                    .as_mut()
                    .map(|r| r.recorder.feed(config, keymap, input, now));
                if let Some(o) = outcome {
                    s.outcome(dlg, o);
                }
            }
            1
        }
        WM_TIMER => {
            if let Some(s) = state::<FormState>(dlg) {
                // SAFETY: 引数なし。
                let now = unsafe { GetTickCount64() };
                let outcome = s.recording.as_mut().map(|r| r.recorder.tick(now));
                if let Some(o) = outcome {
                    s.outcome(dlg, o);
                }
            }
            1
        }
        // ほかの窓に移ったら記録をやめる（キーを取ったままにしない）
        WM_ACTIVATE if loword(w) == 0 => {
            if let Some(s) = state::<FormState>(dlg) {
                s.stop(dlg, true);
            }
            0
        }
        WM_NCDESTROY => {
            RECORDING.store(0, Ordering::SeqCst);
            // SAFETY: 状態は run_form の持ち物なので、外すだけ。
            unsafe { SetWindowLongPtrW(dlg, GWLP_USERDATA, 0) };
            0
        }
        _ => 0,
    }
}

// ---- キーを一覧から選ぶダイアログ ----

const IDC_KEYS: i32 = 501;
/// 修飾のチェックボックス。番号は続き。
const IDC_KEY_MOD: i32 = 510;
const KEY_MODS: [(&str, BasicMod); 4] = [
    ("Ctrl (C-)", BasicMod::Control),
    ("Alt (A-)", BasicMod::Alt),
    ("Shift (S-)", BasicMod::Shift),
    ("Win (W-)", BasicMod::Windows),
];
const LB_SETCURSEL: u32 = 0x0186;
const WS_DISABLED: u32 = 0x0800_0000;
const BM_GETCHECK: u32 = 0x00F0;

struct KeyPick<'a> {
    config: &'a Config,
    /// 選んだ 1 打（`.mayu` の書き方）。
    chosen: Option<String>,
}

/// キーの一覧から 1 打を選ぶ。`bare` なら修飾は選ばせない（キー入替の欄）。
fn pick_key(owner: HWND, config: &Config, bare: bool) -> Option<String> {
    let mut pick = KeyPick {
        config,
        chosen: None,
    };
    let mut t = Template::new(
        DS_CENTERMOUSE | WS_POPUP | WS_CAPTION | WS_SYSMENU,
        (0, 0, 200, 190),
        "キーを選ぶ",
    );
    t.item(
        Class::Atom(STATIC),
        "一緒に押す修飾キー:",
        -1,
        (7, 7, 186, 8),
        SS_LEFT,
    );
    for (i, (name, _)) in KEY_MODS.iter().enumerate() {
        let style = BS_AUTOCHECKBOX | WS_TABSTOP | if bare { WS_DISABLED } else { 0 };
        t.item(
            Class::Atom(BUTTON),
            name,
            IDC_KEY_MOD + i as i32,
            (7 + (i as i16 % 2) * 93, 18 + (i as i16 / 2) * 12, 90, 10),
            style,
        );
    }
    t.item(
        Class::Atom(LISTBOX),
        "",
        IDC_KEYS,
        (7, 46, 186, 120),
        LBS_NOTIFY | WS_VSCROLL | WS_BORDER | WS_TABSTOP,
    )
    .item(
        Class::Atom(BUTTON),
        "OK",
        IDOK,
        (100, 169, 44, 14),
        BS_DEFPUSHBUTTON | WS_TABSTOP,
    )
    .item(
        Class::Atom(BUTTON),
        "キャンセル",
        IDCANCEL,
        (148, 169, 45, 14),
        BS_PUSHBUTTON | WS_TABSTOP,
    );
    t.run(
        Some(owner),
        key_pick_proc,
        LPARAM(&mut pick as *mut KeyPick as isize),
    );
    pick.chosen
}

unsafe extern "system" fn key_pick_proc(dlg: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            // SAFETY: pick_key が渡した KeyPick。ダイアログが閉じるまで生きている。
            unsafe { SetWindowLongPtrW(dlg, GWLP_USERDATA, l.0) };
            if let (Some(p), Some(list)) = (state::<KeyPick>(dlg), item(dlg, IDC_KEYS)) {
                // `def key` の順（キーボードの並びに近い）
                for (_, name) in &p.config.key_names {
                    let line = HSTRING::from(name.as_str());
                    send(list, LB_ADDSTRING, 0, line.as_ptr() as isize);
                }
                send(list, LB_SETCURSEL, 0, 0);
            }
            1
        }
        WM_COMMAND => {
            let id = loword(w);
            let code = (w.0 >> 16) & 0xffff;
            if id == IDOK || (id == IDC_KEYS && code == LBN_DBLCLK) {
                if let (Some(p), Some(list)) = (state::<KeyPick>(dlg), item(dlg, IDC_KEYS)) {
                    let i = send(list, LB_GETCURSEL, 0, 0);
                    let mods: Vec<BasicMod> = KEY_MODS
                        .iter()
                        .enumerate()
                        .filter(|(n, _)| {
                            item(dlg, IDC_KEY_MOD + *n as i32)
                                .is_some_and(|h| send(h, BM_GETCHECK, 0, 0) == 1)
                        })
                        .map(|(_, (_, m))| *m)
                        .collect();
                    p.chosen = p.config.key_names.get(i.max(0) as usize).map(|(key, _)| {
                        keytable::stroke_text(p.config, &keytable::Stroke::new(&mods, *key))
                    });
                }
                end(dlg, 1);
            } else if id == IDCANCEL {
                end(dlg, 0);
            }
            1
        }
        WM_NCDESTROY => {
            // SAFETY: 状態は pick_key の持ち物なので、外すだけ。
            unsafe { SetWindowLongPtrW(dlg, GWLP_USERDATA, 0) };
            0
        }
        _ => 0,
    }
}

// ---- アプリを選ぶダイアログ ----

const IDC_APPS: i32 = 401;
const LISTBOX: u16 = 0x83;
const LBS_NOTIFY: u32 = 0x1;
const LB_ADDSTRING: u32 = 0x0180;
const LB_GETCURSEL: u32 = 0x0188;
const LBN_DBLCLK: usize = 2;

/// 起動中の窓のアプリ（exe のファイル名, 窓の題）。同じ exe は最初の 1 つ。
fn running_apps() -> Vec<(String, String)> {
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam は下の EnumWindows に渡した Vec で、列挙の間生きている。
        let out = unsafe { &mut *(lparam.0 as *mut Vec<(String, String)>) };
        let mut buf = [0u16; 512];
        // SAFETY: 窓ハンドルは列挙で渡されたもの。buf は書き込み先。
        let (visible, n) = unsafe {
            (
                IsWindowVisible(hwnd).as_bool(),
                GetWindowTextW(hwnd, &mut buf),
            )
        };
        if !visible || n <= 0 {
            return BOOL::from(true);
        }
        let title = String::from_utf16_lossy(&buf[..n as usize]);
        let mut pid = 0u32;
        // SAFETY: pid は書き込み先。
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        // SAFETY: 引数なし。
        if pid == 0 || pid == unsafe { GetCurrentProcessId() } {
            return BOOL::from(true);
        }
        // SAFETY: pid のプロセスを、名前を聞くだけの権限で開く。開けたら閉じる。
        let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return BOOL::from(true);
        };
        let mut len = buf.len() as u32;
        // SAFETY: buf は書き込み先、len はその長さ。
        let ok = unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        };
        // SAFETY: OpenProcess が返したハンドル。
        let _ = unsafe { CloseHandle(process) };
        if ok.is_err() {
            return BOOL::from(true);
        }
        let path = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
        let Some(exe) = path.file_name().map(|f| f.to_string_lossy().into_owned()) else {
            return BOOL::from(true);
        };
        if !out.iter().any(|(e, _)| e.eq_ignore_ascii_case(&exe)) {
            out.push((exe, title));
        }
        BOOL::from(true)
    }
    let mut out: Vec<(String, String)> = Vec::new();
    // SAFETY: out はこの呼び出しの間生きている。
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut out as *mut Vec<_> as isize)) };
    out.sort_by_key(|(exe, _)| exe.to_ascii_lowercase());
    out
}

struct Pick {
    apps: Vec<(String, String)>,
    chosen: Option<usize>,
}

/// 起動中のアプリから選ぶ。返すのは（名前（exe 名から拡張子を除いたもの）, exe のファイル名）。
fn pick_app(owner: HWND) -> Option<(String, String)> {
    let mut pick = Pick {
        apps: running_apps(),
        chosen: None,
    };
    let mut t = Template::new(
        DS_CENTERMOUSE | WS_POPUP | WS_CAPTION | WS_SYSMENU,
        (0, 0, 280, 170),
        "アプリを追加",
    );
    t.item(
        Class::Atom(STATIC),
        "起動中のアプリから選ぶ。exe の名前でアプリを見分ける。",
        -1,
        (7, 7, 266, 8),
        SS_LEFT,
    )
    .item(
        Class::Atom(LISTBOX),
        "",
        IDC_APPS,
        (7, 19, 266, 125),
        LBS_NOTIFY | WS_VSCROLL | WS_BORDER | WS_TABSTOP,
    )
    .item(
        Class::Atom(BUTTON),
        "OK",
        IDOK,
        (180, 149, 44, 14),
        BS_DEFPUSHBUTTON | WS_TABSTOP,
    )
    .item(
        Class::Atom(BUTTON),
        "キャンセル",
        IDCANCEL,
        (228, 149, 45, 14),
        BS_PUSHBUTTON | WS_TABSTOP,
    );
    t.run(
        Some(owner),
        pick_proc,
        LPARAM(&mut pick as *mut Pick as isize),
    );
    let (exe, _) = pick.apps.get(pick.chosen?)?.clone();
    let name = PathBuf::from(&exe)
        .file_stem()
        .map_or_else(|| exe.clone(), |s| s.to_string_lossy().into_owned());
    Some((name, exe))
}

unsafe extern "system" fn pick_proc(dlg: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            // SAFETY: pick_app が渡した Pick。ダイアログが閉じるまで生きている。
            unsafe { SetWindowLongPtrW(dlg, GWLP_USERDATA, l.0) };
            if let (Some(p), Some(list)) = (state::<Pick>(dlg), item(dlg, IDC_APPS)) {
                for (exe, title) in &p.apps {
                    let line = HSTRING::from(format!("{exe}  —  {title}"));
                    send(list, LB_ADDSTRING, 0, line.as_ptr() as isize);
                }
            }
            1
        }
        WM_COMMAND => {
            let id = loword(w);
            let code = (w.0 >> 16) & 0xffff;
            if id == IDOK || (id == IDC_APPS && code == LBN_DBLCLK) {
                if let (Some(p), Some(list)) = (state::<Pick>(dlg), item(dlg, IDC_APPS)) {
                    let i = send(list, LB_GETCURSEL, 0, 0);
                    p.chosen = (i >= 0).then_some(i as usize);
                }
                end(dlg, 1);
            } else if id == IDCANCEL {
                end(dlg, 0);
            }
            1
        }
        WM_NCDESTROY => {
            // SAFETY: 状態は pick_app の持ち物なので、外すだけ。
            unsafe { SetWindowLongPtrW(dlg, GWLP_USERDATA, 0) };
            0
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_survives_pack_and_unpack() {
        let key = Key::e0(0x1d);
        assert_eq!(pack(key).map(unpack), Some(key));
    }

    #[test]
    fn a_key_of_two_scan_codes_is_not_captured() {
        let pause = Key::plain(0x1d).concat(Key::plain(0x45)).unwrap();
        assert_eq!(pack(pause), None);
    }

    // ---- 絵で選んだ入替の書き先（plan_swap） ----

    use std::path::Path;

    use crate::config::parser::load_str_traced;

    const KEYS: &str = "def key A = 0x1e
def key B = 0x30
def key H = 0x23
def key Pause = E1-0x1d 0x45
";
    const A: Key = Key::plain(0x1e);
    const B: Key = Key::plain(0x30);
    const H: Key = Key::plain(0x23);
    const GLOBAL: KeymapId = KeymapId(0);

    /// `def key Pause = E1-0x1d 0x45`（スキャンコードが 2 つ）。
    fn pause() -> Key {
        Key::new(ScanPrefix::E1, 0x1d)
            .concat(Key::plain(0x45))
            .unwrap()
    }

    /// 読み込んだ設定一式。
    struct Loaded {
        config: Config,
        trace: Trace,
        files: HashMap<PathBuf, String>,
        root: PathBuf,
    }

    impl Loaded {
        fn doc(&self) -> Doc<'_> {
            Doc {
                config: &self.config,
                trace: &self.trace,
                files: &self.files,
                root: &self.root,
            }
        }

        fn id(&self, name: &str) -> KeymapId {
            KeymapId(
                self.config
                    .keymaps
                    .iter()
                    .position(|k| k.name == name)
                    .unwrap(),
            )
        }
    }

    /// [`KEYS`] の後ろに `body` を続けた `t.mayu` を読む。
    fn loaded(body: &str) -> Loaded {
        reloaded(format!("{KEYS}{body}"))
    }

    fn reloaded(src: String) -> Loaded {
        let (config, trace) = load_str_traced(&src, "t.mayu", Path::new(".")).unwrap();
        Loaded {
            config,
            trace,
            files: HashMap::from([(PathBuf::from("t.mayu"), src)]),
            root: PathBuf::from("t.mayu"),
        }
    }

    /// `.mayu` を書き換えた後の、`scope` の「キー入替」の表（左辺, 右辺, 場所）。
    fn swaps_after(plan: SwapPlan, scope: &str) -> Vec<(String, String, String)> {
        let SwapPlan::Mayu(Ok(edits)) = plan else {
            panic!("`.mayu` を書き換えない: {plan:?}");
        };
        let [(_, text)] = edits.as_slice() else {
            panic!("{edits:?}");
        };
        let l = reloaded(text.clone());
        keytable::rows(l.doc(), l.id(scope), Tab::Swap)
            .into_iter()
            .map(|r| (r.lhs, r.rhs, r.place))
            .collect()
    }

    fn t(lhs: &str, rhs: &str, place: &str) -> (String, String, String) {
        (lhs.to_string(), rhs.to_string(), place.to_string())
    }

    const fn entry(from: Key, to: Key) -> Entry {
        Entry { from, to: Some(to) }
    }

    const APP: &str = "keymap Global
window App /app/ : Global
";

    #[test]
    fn a_new_swap_in_global_is_written_as_def_subst() {
        let l = loaded(APP);
        let plan = plan_swap(l.doc(), GLOBAL, vec![], A, B, SwapMethod::Subst);
        assert_eq!(swaps_after(plan, "Global"), [t("A", "B", "def subst")]);
    }

    #[test]
    fn a_new_swap_in_global_with_the_keymap_method_is_written_in_the_keymap() {
        let l = loaded(APP);
        let plan = plan_swap(l.doc(), GLOBAL, vec![], A, B, SwapMethod::Keymap);
        assert_eq!(swaps_after(plan, "Global"), [t("A", "B", "Global")]);
    }

    #[test]
    fn a_new_swap_in_an_app_is_written_in_its_keymap_whatever_the_method() {
        let l = loaded(APP);
        let plan = plan_swap(l.doc(), l.id("App"), vec![], A, B, SwapMethod::Subst);
        assert_eq!(swaps_after(plan, "App"), [t("A", "B", "App")]);
    }

    #[test]
    fn the_registry_method_in_an_app_is_written_in_its_keymap() {
        let l = loaded(APP);
        let plan = plan_swap(l.doc(), l.id("App"), vec![], A, B, SwapMethod::Registry);
        assert_eq!(swaps_after(plan, "App"), [t("A", "B", "App")]);
    }

    #[test]
    fn an_existing_def_subst_is_rewritten_whatever_the_method() {
        // def subst *A = *B
        let l = loaded("def subst *A = *B\nkeymap Global\n");
        let plan = plan_swap(l.doc(), GLOBAL, vec![], A, H, SwapMethod::Keymap);
        assert_eq!(swaps_after(plan, "Global"), [t("A", "H", "def subst")]);
    }

    #[test]
    fn an_existing_swap_in_the_keymap_is_rewritten_whatever_the_method() {
        // key *A = *B
        let l = loaded("keymap Global\n key *A = *B\n");
        let plan = plan_swap(l.doc(), GLOBAL, vec![], A, H, SwapMethod::Subst);
        assert_eq!(swaps_after(plan, "Global"), [t("A", "H", "Global")]);
    }

    #[test]
    fn the_same_key_removes_the_swap() {
        // def subst *A = *B
        let l = loaded("def subst *A = *B\nkeymap Global\n");
        let plan = plan_swap(l.doc(), GLOBAL, vec![], A, A, SwapMethod::Subst);
        assert_eq!(swaps_after(plan, "Global"), []);
    }

    #[test]
    fn the_same_key_without_a_swap_does_nothing() {
        let l = loaded(APP);
        let plan = plan_swap(l.doc(), GLOBAL, vec![], A, A, SwapMethod::Subst);
        assert_eq!(plan, SwapPlan::Nothing);
    }

    #[test]
    fn the_same_key_in_an_app_does_not_remove_the_def_subst() {
        // def subst *A = *B（アプリからは読み取り専用）
        let l = loaded(&format!("def subst *A = *B\n{APP}"));
        let plan = plan_swap(l.doc(), l.id("App"), vec![], A, A, SwapMethod::Keymap);
        assert_eq!(plan, SwapPlan::Nothing);
    }

    #[test]
    fn a_key_under_def_subst_is_swapped_in_an_app_as_the_key_after_def_subst() {
        // def subst *A = *B（アプリからは読み取り専用）。アプリで物理キー A を H にするには、B を H にする
        let l = loaded(&format!(
            "def subst *A = *B
{APP}"
        ));
        let plan = plan_swap(l.doc(), l.id("App"), vec![], A, H, SwapMethod::Keymap);
        assert_eq!(
            swaps_after(plan, "App"),
            [t("B", "H", "App"), t("A", "B", "def subst")]
        );
    }

    #[test]
    fn the_target_written_to_mayu_is_the_key_after_def_subst() {
        // def subst *B = *H: 物理キー B を押すと H が出る。A の入替先に物理キー B を選ぶと H と書く
        let l = loaded("def subst *B = *H\nkeymap Global\n");
        let plan = plan_swap(l.doc(), GLOBAL, vec![], A, B, SwapMethod::Keymap);
        assert_eq!(
            swaps_after(plan, "Global"),
            [t("A", "H", "Global"), t("B", "H", "def subst")]
        );
    }

    #[test]
    fn a_new_swap_with_the_registry_method_is_added_to_the_registry() {
        let l = loaded(APP);
        let plan = plan_swap(
            l.doc(),
            GLOBAL,
            vec![entry(H, A)],
            A,
            B,
            SwapMethod::Registry,
        );
        assert_eq!(plan, SwapPlan::Registry(vec![entry(H, A), entry(A, B)]));
    }

    #[test]
    fn a_swap_in_the_registry_is_changed_there_whatever_the_method() {
        let l = loaded(APP);
        let plan = plan_swap(l.doc(), GLOBAL, vec![entry(A, B)], A, H, SwapMethod::Subst);
        assert_eq!(plan, SwapPlan::Registry(vec![entry(A, H)]));
    }

    #[test]
    fn the_same_key_removes_the_swap_in_the_registry() {
        let l = loaded(APP);
        let plan = plan_swap(l.doc(), GLOBAL, vec![entry(A, B)], A, A, SwapMethod::Subst);
        assert_eq!(plan, SwapPlan::Registry(vec![]));
    }

    #[test]
    fn the_same_key_with_the_registry_method_and_no_swap_does_nothing() {
        let l = loaded(APP);
        let plan = plan_swap(l.doc(), GLOBAL, vec![], A, A, SwapMethod::Registry);
        assert_eq!(plan, SwapPlan::Nothing);
    }

    #[test]
    fn a_swap_in_the_registry_cannot_be_changed_from_an_app() {
        let l = loaded(APP);
        let plan = plan_swap(
            l.doc(),
            l.id("App"),
            vec![entry(A, B)],
            A,
            H,
            SwapMethod::Keymap,
        );
        assert_eq!(plan, SwapPlan::Refuse(REGISTRY_ONLY_IN_GLOBAL));
    }

    #[test]
    fn a_key_of_two_scan_codes_cannot_go_to_the_registry() {
        // def key Pause = E1-0x1d 0x45
        let l = loaded(APP);
        let plan = plan_swap(l.doc(), GLOBAL, vec![], A, pause(), SwapMethod::Registry);
        assert_eq!(plan, SwapPlan::Refuse(NOT_WRITABLE_TO_REGISTRY));
    }

    // ---- ファイルへの書き込み（apply。Medium） ----

    /// 一時フォルダに `name` の `.mayu` を書き、それを最初に読む設定にする。
    fn source_in_temp(tag: &str, name: &str, bytes: &[u8]) -> (PathBuf, Source) {
        let dir = std::env::temp_dir().join(format!("newmayu-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join(name);
        std::fs::write(&root, bytes).unwrap();
        let source = Source {
            root,
            root_in_setting: true,
            symbols: Vec::new(),
        };
        (dir, source)
    }

    #[test]
    fn apply_writes_the_edits_to_the_files() {
        let (dir, source) = source_in_temp("apply-write", "top.mayu", KEYS.as_bytes());
        let after = format!("{KEYS}key A = B\n");
        let r = apply(&source, &vec![(source.root.clone(), after.clone())]);
        let written = std::fs::read_to_string(&source.root);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(r, Ok(()));
        assert_eq!(written.unwrap(), after);
    }

    #[test]
    fn apply_restores_the_file_when_the_setting_cannot_be_read() {
        let (dir, source) = source_in_temp("apply-restore", "top.mayu", KEYS.as_bytes());
        // Z は def key に無い
        let r = apply(
            &source,
            &vec![(source.root.clone(), format!("{KEYS}key Z = B\n"))],
        );
        let written = std::fs::read_to_string(&source.root);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(r.unwrap_err().contains("元に戻した"));
        assert_eq!(written.unwrap(), KEYS);
    }

    #[test]
    fn apply_removes_a_new_file_when_the_setting_cannot_be_read() {
        let (dir, source) = source_in_temp("apply-new", "top.mayu", KEYS.as_bytes());
        let app = dir.join("app.mayu");
        // Z は def key に無い
        let r = apply(
            &source,
            &vec![
                (app.clone(), "key Z = B\n".to_string()),
                (source.root.clone(), format!("{KEYS}include \"app.mayu\"\n")),
            ],
        );
        let (exists, written) = (app.exists(), std::fs::read_to_string(&source.root));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(r.is_err());
        assert!(!exists);
        assert_eq!(written.unwrap(), KEYS);
    }

    #[test]
    fn apply_keeps_the_encoding_of_the_file() {
        // 「# あ」を Shift_JIS で書いたファイル
        let mut before = b"# \x82\xa0\n".to_vec();
        before.extend_from_slice(KEYS.as_bytes());
        let (dir, source) = source_in_temp("apply-sjis", "top.mayu", &before);
        let r = apply(
            &source,
            &vec![(source.root.clone(), format!("# あい\n{KEYS}"))],
        );
        let written = std::fs::read(&source.root);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(r, Ok(()));
        let mut after = b"# \x82\xa0\x82\xa2\n".to_vec();
        after.extend_from_slice(KEYS.as_bytes());
        assert_eq!(written.unwrap(), after);
    }

    #[test]
    fn apply_writes_nothing_when_a_character_is_not_in_the_encoding_of_the_file() {
        // 「# あ」を Shift_JIS で書いたファイルに、Shift_JIS に無い文字を書こうとする
        let mut before = b"# \x82\xa0\n".to_vec();
        before.extend_from_slice(KEYS.as_bytes());
        let (dir, source) = source_in_temp("apply-unencodable", "top.mayu", &before);
        let r = apply(
            &source,
            &vec![(source.root.clone(), format!("# \u{1F600}\n{KEYS}"))],
        );
        let written = std::fs::read(&source.root);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(r.unwrap_err().contains("書けない文字"));
        assert_eq!(written.unwrap(), before);
    }
}
