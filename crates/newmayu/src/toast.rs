//! Windows の通知（yamy に無い機能）。通知を出し、押されたボタンを受け取る。
//!
//! インストールしない exe（zip 版）からも出せるように、通知を出す前に HKCU に登録する
//! （`Software\Classes\AppUserModelId\newmayu` と `Software\Classes\CLSID\{…}\LocalServer32`）。
//! ボタンが押されると、Windows が COM で [`serve`] に渡した関数を呼ぶ。
//! newmayu が動いていなければ、Windows が `newmayu.exe --toast -Embedding` で起こす。

use std::sync::OnceLock;

use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoInitializeEx, CoRegisterClassObject,
    CoRevokeClassObject, IClassFactory, IClassFactory_Impl, REGCLS_MULTIPLEUSE,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
use windows::Win32::UI::Notifications::{
    INotificationActivationCallback, INotificationActivationCallback_Impl,
    NOTIFICATION_USER_INPUT_DATA,
};
use windows::core::{BOOL, GUID, HSTRING, IUnknown, Interface, PCWSTR, Ref, implement};

/// Windows が通知から newmayu を起こすときの引数（後ろに Windows が `-Embedding` を足す）。
pub const ACTIVATED_ARG: &str = "--toast";

/// 通知を出すアプリの名前（AppUserModelID）。
const AUMID: &str = "newmayu";
/// ボタンを受け取る COM のクラス。
const CLSID: GUID = GUID::from_u128(0xe1c28439_9361_4de0_8a2f_8319087177a2);

/// ボタンが押されたときに呼ぶ関数。引数はボタンの `arguments`（本文なら `launch`）。
pub type Handler = Box<dyn Fn(&str) + Send + Sync>;

static HANDLER: OnceLock<Handler> = OnceLock::new();

/// 通知を出す。同じ `tag` の通知が残っていれば置き換える。
pub fn show(xml: &str, tag: &str) -> Result<(), String> {
    register()?;
    // SAFETY: 引数は値だけ。すでに準備済みなら S_FALSE、別の形なら失敗するが、WinRT はどちらでも呼べる。
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let shown = || -> windows::core::Result<()> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml))?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        toast.SetTag(&HSTRING::from(tag))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?.Show(&toast)
    };
    shown().map_err(|e| format!("通知を出せない: {e}"))
}

/// ボタンを受け取り始める。押されると、COM のスレッドで `handler` を呼ぶ。
/// 呼んだスレッドを COM の MTA にするので、窓のスレッドからは呼ばない。
/// 返した [`Server`] を落とすと受け取りをやめる。
pub fn serve(handler: Handler) -> Result<Server, String> {
    HANDLER
        .set(handler)
        .map_err(|_| "通知のボタンの受け取りは一度だけ始める".to_string())?;
    // SAFETY: 引数は値だけ。
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(|e| format!("COM を準備できない: {e}"))?;
    let factory: IClassFactory = Factory.into();
    // SAFETY: factory は IClassFactory を実装した COM のオブジェクト。
    let cookie =
        unsafe { CoRegisterClassObject(&CLSID, &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE) }
            .map_err(|e| format!("通知のボタンを受け取れない: {e}"))?;
    Ok(Server(cookie))
}

/// ボタンの受け取り。落とすとやめる。
pub struct Server(u32);

impl Drop for Server {
    fn drop(&mut self) {
        // SAFETY: CoRegisterClassObject が返した値。
        let _ = unsafe { CoRevokeClassObject(self.0) };
    }
}

/// 通知を出すアプリとして HKCU に登録する（管理者権限は要らない）。毎回書き直すので、exe を動かしても追える。
fn register() -> Result<(), String> {
    let exe =
        std::env::current_exe().map_err(|e| format!("実行ファイルの場所が分からない: {e}"))?;
    let clsid = format!("{{{CLSID:?}}}");
    let app = format!(r"Software\Classes\AppUserModelId\{AUMID}");
    set_value(&app, "DisplayName", "newmayu")?;
    set_value(&app, "CustomActivator", &clsid)?;
    set_value(
        &format!(r"Software\Classes\CLSID\{clsid}\LocalServer32"),
        "",
        &format!("\"{}\" {ACTIVATED_ARG}", exe.display()),
    )
}

/// HKCU のキーに文字列の値を書く。`name` が空なら既定の値。
fn set_value(key: &str, name: &str, value: &str) -> Result<(), String> {
    let data: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let name_w = HSTRING::from(name);
    let name_p = if name.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(name_w.as_ptr())
    };
    // SAFETY: 文字列はすべて NUL 終端の UTF-16。data は書いた長さ（バイト）ぶん読める。
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            name_p,
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
    }
    .ok()
    .map_err(|e| format!("HKCU\\{key} に書けない: {e}"))
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        _outer: Ref<IUnknown>,
        riid: *const GUID,
        ppv: *mut *mut core::ffi::c_void,
    ) -> windows::core::Result<()> {
        let callback: IUnknown = Callback.into();
        // SAFETY: riid・ppv は COM が渡した有効なポインタ。
        unsafe { callback.query(riid, ppv).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}

#[implement(INotificationActivationCallback)]
struct Callback;

impl INotificationActivationCallback_Impl for Callback_Impl {
    fn Activate(
        &self,
        _aumid: &PCWSTR,
        args: &PCWSTR,
        _data: *const NOTIFICATION_USER_INPUT_DATA,
        _count: u32,
    ) -> windows::core::Result<()> {
        // SAFETY: Windows が渡した NUL 終端の UTF-16。
        let args = unsafe { args.to_string() }.unwrap_or_default();
        if let Some(handler) = HANDLER.get() {
            handler(&args);
        }
        Ok(())
    }
}
