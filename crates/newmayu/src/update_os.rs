//! 自動更新の Win32 側（yamy に無い機能）。
//!
//! - GitHub のリリースの一覧を WinHTTP で取ってきて、JSON を Windows.Data.Json で読む
//! - 落としたファイルの SHA-256 を BCrypt で計算する
//! - 自動の確認（起動したときと、その後 24 時間ごと）と、新しい版の通知・押されたボタンの処理
//! - 配り方の見分け（Windows Installer の記録）と、新しい版の添付ファイルを落としてハッシュ値を照合する
//! - zip 版の入れ替え（tar.exe で展開して置く）と、入れ替えた後の再起動
//! - インストーラー版の入れ替え（落とした MSI を msiexec で黙って入れる）。インストーラーに
//!   終わらされて結果を見られなかった失敗は、次に起動したときに通知する
//!
//! どれを選ぶか・合うかの判断は [`crate::update`]。

use std::ffi::c_void;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use windows::Data::Json::{JsonArray, JsonObject, JsonValueType};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest,
};
use windows::Win32::Security::Cryptography::{
    BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash,
    BCryptFinishHash, BCryptHashData,
};
use windows::Win32::System::ApplicationInstallationAndServicing::{
    INSTALLSTATE_LOCAL, MsiEnumRelatedProductsW, MsiGetComponentPathW,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use crate::log;
use crate::setting::{self, Ini};
use crate::toast;
use crate::update::{self, Answer, Asset, Check, Package, Release, Version};

/// リリースの一覧を取る先（GitHub の REST API）。
const RELEASES_HOST: &str = "api.github.com";
const RELEASES_PATH: &str = "/repos/sway11466/newmayu/releases";

/// インストーラー（`installer/main.wxs`）の UpgradeCode。版が変わっても同じ。
const UPGRADE_CODE: &str = "{DC182E49-51E3-45C1-B230-17362E88EF00}";
/// インストーラーの、`newmayu.exe` を入れる部品の ID（`installer/main.wxs` で固定している）。
const EXE_COMPONENT: &str = "{F5438432-FC7E-5CB9-9A73-444AB22EC49C}";

/// 自動の確認の間隔。
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// 自動の確認の時刻が来たかを見る間隔。眠っていた間も数えるため、時計を見直す。
const WATCH_TICK: Duration = Duration::from_secs(10 * 60);
/// 新しい版の通知の印。残っている通知を、次の通知で置き換える。
const NOTICE_TAG: &str = "update";
/// 更新できなかったときの通知の名前。新しい版の通知で上書きされないように分ける。
const FAILED_TAG: &str = "update-failed";

/// 自動の確認を始める。起動したときと、その後 24 時間ごとに、`yamy.ini` でオンなら確認し、
/// 新しい版があれば通知を出す。失敗はログだけ。
pub fn watch() {
    std::thread::spawn(|| {
        let mut next = SystemTime::now();
        loop {
            let now = SystemTime::now();
            if now >= next {
                next = now + CHECK_INTERVAL;
                check_and_notify();
            }
            std::thread::sleep(WATCH_TICK);
        }
    });
}

fn check_and_notify() {
    let ini = match Ini::beside_exe() {
        Ok(ini) => ini,
        Err(e) => return log!("自動の確認: {e}"),
    };
    if !ini.check_update() {
        return;
    }
    let Some(current) = Version::parse(env!("CARGO_PKG_VERSION")) else {
        return log!("自動の確認: 今の版の番号が読めない");
    };
    match update::check(fetch_releases(), &current) {
        Check::Newer(found) => {
            let skipped = ini.skip_update().and_then(|s| Version::parse(&s));
            if !update::should_notify(&found, skipped.as_ref()) {
                return log!(
                    "自動の確認: 新しい版 {} は「2 度と出さない」にした版",
                    found.to_text()
                );
            }
            match toast::show(&update::notice_xml(&found), NOTICE_TAG) {
                Ok(()) => log!("自動の確認: 新しい版 {} を通知した", found.to_text()),
                Err(e) => log!("自動の確認: {e}"),
            }
        }
        Check::Latest => log!("自動の確認: 最新の版"),
        Check::Failed(reason) => log!("自動の確認: 確認できなかった: {reason}"),
    }
}

/// 新しい版の通知で押されたものを処理する。`args` は通知から届いた文字列。
/// 「アップデート」なら入れ替えを別のスレッドで始め、そのスレッドを返す（[`start_update`]）。
pub fn answer(args: &str) -> Option<JoinHandle<()>> {
    match update::parse_answer(args) {
        Some(Answer::Update(v)) => {
            log!("通知: 「アップデート」{}", v.to_text());
            return Some(start_update());
        }
        Some(Answer::Later) => log!("通知: 「今は不要」"),
        Some(Answer::Dismiss) => {}
        Some(Answer::Never(v)) => match Ini::beside_exe() {
            Ok(ini) if ini.set_skip_update(&v.to_text()) => {
                log!("通知: 「2 度と出さない」{}", v.to_text())
            }
            Ok(ini) => log!("通知: {} に書けない", ini.path().display()),
            Err(e) => log!("通知: {e}"),
        },
        None => log!("通知から知らない値が届いた: {args}"),
    }
    None
}

/// 入れ替えている最中。続けて押されても 2 つ目は始めない。
static UPDATING: AtomicBool = AtomicBool::new(false);

/// 新しい版への入れ替えを別のスレッドで始める（通知の「アップデート」・バージョン情報の「更新」）。
/// うまくいけば newmayu は新しい版に替わる。失敗したら通知とログで知らせる。
pub fn start_update() -> JoinHandle<()> {
    std::thread::spawn(|| {
        if UPDATING.swap(true, AtomicOrdering::SeqCst) {
            return log!("更新: 入れ替えている最中");
        }
        let result = Version::parse(env!("CARGO_PKG_VERSION"))
            .ok_or_else(|| "今の版の番号が読めない".to_string())
            .and_then(|current| {
                log!("更新: {} から新しい版に入れ替える", current.to_text());
                update_and_restart(&current)
            });
        match result {
            Ok(v) => log!("更新: {} に入れ替えた", v.to_text()),
            Err(e) => {
                log!("更新: 入れ替えられなかった: {e}");
                if let Err(e) = toast::show(&update::failed_xml(&e), FAILED_TAG) {
                    log!("更新: {e}");
                }
            }
        }
        UPDATING.store(false, AtomicOrdering::SeqCst);
    })
}

/// 起動したとき、前に起動した版より新しければ「更新しました」の通知を出し、今の版を `yamy.ini` に覚える。
pub fn notify_if_updated() {
    let Some(current) = Version::parse(env!("CARGO_PKG_VERSION")) else {
        return log!("更新: 今の版の番号が読めない");
    };
    let ini = match Ini::beside_exe() {
        Ok(ini) => ini,
        Err(e) => return log!("更新: {e}"),
    };
    let last = ini.last_version().and_then(|s| Version::parse(&s));
    if update::just_updated(last.as_ref(), &current) {
        match toast::show(&update::updated_xml(&current), NOTICE_TAG) {
            Ok(()) => log!("更新: {} に更新したことを通知した", current.to_text()),
            Err(e) => log!("更新: {e}"),
        }
    }
    if last.as_ref() != Some(&current) && !ini.set_last_version(&current.to_text()) {
        log!("更新: {} に書けない", ini.path().display());
    }
}

/// newmayu のリリースの一覧（新しい順に 1 ページ分）を GitHub から取ってくる。
pub fn fetch_releases() -> Result<Vec<Release>, String> {
    let body = https_get(RELEASES_HOST, RELEASES_PATH, "application/vnd.github+json")?;
    let text =
        String::from_utf8(body).map_err(|e| format!("リリースの一覧が UTF-8 でない: {e}"))?;
    parse_releases(&text)
}

/// GitHub のリリースの一覧の JSON を読む。
pub fn parse_releases(json: &str) -> Result<Vec<Release>, String> {
    let err = |e: windows::core::Error| format!("リリースの一覧の JSON が読めない: {e}");
    let list = JsonArray::Parse(&HSTRING::from(json)).map_err(err)?;
    (0..list.Size().map_err(err)?)
        .map(|i| {
            let release = list.GetObjectAt(i)?;
            let assets = release.GetNamedArray(&HSTRING::from("assets"))?;
            Ok(Release {
                tag: release
                    .GetNamedString(&HSTRING::from("tag_name"))?
                    .to_string(),
                assets: (0..assets.Size()?)
                    .map(|j| read_asset(&assets.GetObjectAt(j)?))
                    .collect::<windows::core::Result<_>>()?,
            })
        })
        .collect::<windows::core::Result<_>>()
        .map_err(err)
}

fn read_asset(asset: &JsonObject) -> windows::core::Result<Asset> {
    let digest_key = HSTRING::from("digest");
    let digest = if asset.HasKey(&digest_key)? {
        let value = asset.GetNamedValue(&digest_key)?;
        if value.ValueType()? == JsonValueType::String {
            Some(value.GetString()?.to_string())
        } else {
            None
        }
    } else {
        None
    };
    Ok(Asset {
        name: asset.GetNamedString(&HSTRING::from("name"))?.to_string(),
        url: asset
            .GetNamedString(&HSTRING::from("browser_download_url"))?
            .to_string(),
        digest,
    })
}

/// WinHTTP のハンドル。落とすときに閉じる。
struct Internet(*mut c_void);

impl Internet {
    fn new(handle: *mut c_void, what: &str) -> Result<Internet, String> {
        if handle.is_null() {
            Err(format!("{what}: {}", windows::core::Error::from_thread()))
        } else {
            Ok(Internet(handle))
        }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// 動いている newmayu の配り方。Windows Installer にインストーラー版の newmayu の記録があり、
/// その exe が今の exe ならインストーラー版。それ以外は zip 版。
pub fn package() -> Package {
    let Ok(exe) = std::env::current_exe() else {
        return Package::Zip;
    };
    let exe = exe.to_string_lossy();
    if installed_exes().iter().any(|p| update::same_path(p, &exe)) {
        Package::Msi
    } else {
        Package::Zip
    }
}

/// Windows Installer の記録にある、インストーラー版の `newmayu.exe` のパス（入っている製品ごと）。
fn installed_exes() -> Vec<String> {
    let upgrade = HSTRING::from(UPGRADE_CODE);
    let component = HSTRING::from(EXE_COMPONENT);
    let mut paths = Vec::new();
    for index in 0.. {
        // 製品コードは波括弧付きの GUID（38 文字）と NUL
        let mut product = [0u16; 39];
        // SAFETY: upgrade は NUL 終端。product は 39 文字書ける。
        let r =
            unsafe { MsiEnumRelatedProductsW(&upgrade, None, index, PWSTR(product.as_mut_ptr())) };
        if r != 0 {
            break;
        }
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: product・component は NUL 終端。buf は len 文字書ける。
        let state = unsafe {
            MsiGetComponentPathW(
                PCWSTR(product.as_ptr()),
                &component,
                Some(PWSTR(buf.as_mut_ptr())),
                Some(&mut len),
            )
        };
        if state == INSTALLSTATE_LOCAL {
            paths.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
    }
    paths
}

/// 入れ替えに使う、新しい版の添付ファイルを `dir` に落とし、ハッシュ値を照合する。
/// 落としたファイルのパスと版を返す。合わなければ落としたファイルを消して理由を返す。
pub fn prepare(
    current: &Version,
    package: Package,
    dir: &Path,
) -> Result<(Version, PathBuf), String> {
    let (version, asset) = update::pick(&fetch_releases()?, current, package)?;
    Ok((version, download(&asset, dir)?))
}

/// 添付ファイルを `dir` に落とし、ハッシュ値を照合する。合わなければ消して理由を返す。
pub fn download(asset: &Asset, dir: &Path) -> Result<PathBuf, String> {
    let (host, path) = update::https_parts(&asset.url)
        .ok_or_else(|| format!("落とす先が https でない: {}", asset.url))?;
    let body = https_get(host, path, "application/octet-stream")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{} を作れない: {e}", dir.display()))?;
    let file = dir.join(&asset.name);
    std::fs::write(&file, &body).map_err(|e| format!("{} に書けない: {e}", file.display()))?;
    let matched = sha256_file(&file).map(|h| update::digest_matches(asset, &h));
    if matched != Ok(true) {
        let _ = std::fs::remove_file(&file);
    }
    match matched {
        Ok(true) => Ok(file),
        Ok(false) => Err(format!("{} のハッシュ値が合わない", asset.name)),
        Err(e) => Err(e),
    }
}

// 同梱する `.mayu` の名前と中身（`BUNDLED_MAYU`。build.rs が `installer/files` から作る）
include!(concat!(env!("OUT_DIR"), "/bundled_mayu.rs"));

/// zip 版を新しい版に入れ替える。新しい版の zip を落として照合し、展開し、exe のフォルダに置く。
/// 入れ替えた版を返す。再起動はしない（[`restart`]）。
pub fn update_zip(current: &Version) -> Result<Version, String> {
    let work = work_dir();
    let _ = std::fs::remove_dir_all(&work);
    let result = prepare(current, Package::Zip, &work).and_then(|(version, zip)| {
        let new = extract(&zip, &work.join("new"), &version)?;
        install_zip(&new, &setting::exe_dir()?, BUNDLED_MAYU, stamp())?;
        Ok(version)
    });
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// 改名した古い exe・DLL の名前に付ける印（今の時刻、秒）。
fn stamp() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Windows に入っているコマンド（`System32` の `exe`）。
fn system32(exe: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&root).join("System32").join(exe)
}

/// zip を `staging` に展開し（Windows の tar.exe）、中の `newmayu-<版>-x64` フォルダを返す。
fn extract(zip: &Path, staging: &Path, version: &Version) -> Result<PathBuf, String> {
    use std::os::windows::process::CommandExt;
    /// tar.exe のコンソールの窓を出さない。
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::fs::remove_dir_all(staging);
    std::fs::create_dir_all(staging)
        .map_err(|e| format!("{} を作れない: {e}", staging.display()))?;
    let status = std::process::Command::new(system32("tar.exe"))
        .arg("-x")
        .arg("-f")
        .arg(zip)
        .arg("-C")
        .arg(staging)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("tar.exe を起こせない: {e}"))?;
    if !status.success() {
        return Err(format!(
            "{} を展開できない（tar.exe {status}）",
            zip.display()
        ));
    }
    let dir = staging.join(format!("newmayu-{}-x64", version.to_text()));
    if dir.is_dir() {
        Ok(dir)
    } else {
        Err(format!("{} に {} が無い", zip.display(), dir.display()))
    }
}

/// 新しい版のファイル（`new` にあるもの）を `dir` に置く。扱いは [`update::placement`]。
/// 動いている exe・DLL は `<名前>.<stamp>.old` に改名してから置く。
/// 途中で失敗したら、改名した exe・DLL を元に戻して理由を返す（先に上書きしたファイルは戻らない）。
pub fn install_zip(
    new: &Path,
    dir: &Path,
    bundled: &[(&str, &[u8])],
    stamp: u64,
) -> Result<(), String> {
    let mut names: Vec<String> = std::fs::read_dir(new)
        .map_err(|e| format!("{} が読めない: {e}", new.display()))?
        .filter_map(Result::ok)
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mut plan = Vec::new();
    for name in names {
        let existing = std::fs::read(dir.join(&name)).ok();
        let old = bundled
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(&name))
            .map(|(_, b)| *b);
        plan.push((update::placement(&name, existing.as_deref(), old), name));
    }
    // 改名する exe・DLL を先に置く。失敗しやすく、戻せるため
    plan.sort_by_key(|(p, _)| *p != update::Placement::Swap);
    let mut swapped = Vec::new();
    let result = plan.iter().try_for_each(|(placement, name)| {
        let target = dir.join(name);
        match placement {
            update::Placement::Keep => {
                log!("入れ替え: {name} は残す");
                Ok(())
            }
            update::Placement::Swap => {
                if target.exists() {
                    let old = dir.join(update::leftover_name(name, stamp));
                    std::fs::rename(&target, &old)
                        .map_err(|e| format!("{} を改名できない: {e}", target.display()))?;
                    swapped.push((target.clone(), old));
                }
                copy(&new.join(name), &target)
            }
            update::Placement::Copy => copy(&new.join(name), &target),
        }
    });
    if result.is_err() {
        for (target, old) in swapped.iter().rev() {
            let _ = std::fs::remove_file(target);
            if let Err(e) = std::fs::rename(old, target) {
                log!("入れ替え: {} を戻せない: {e}", target.display());
            }
        }
    }
    result
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("{} に書けない: {e}", to.display()))
}

/// 入れ替えで改名した古い exe・DLL を消す。まだ使われていて消せないものは次に回す。
pub fn remove_leftovers(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if update::is_leftover(&name) && std::fs::remove_file(entry.path()).is_ok() {
            log!("入れ替えで改名した {name} を消した");
        }
    }
}

/// 新しい版の newmayu を起こす。`args` を渡し、今の newmayu が終わるのを待ってから
/// 始めるよう `--updated <今のプロセス ID>` を付ける。今の newmayu は、この後に自分で終わる。
pub fn restart(args: &[String]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("自分のパスが分からない: {e}"))?;
    std::process::Command::new(&exe)
        .arg(UPDATED_ARG)
        .arg(std::process::id().to_string())
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("{} を起こせない: {e}", exe.display()))
}

/// 今の配り方で新しい版に入れ替え、新しい版を起こして今の newmayu を終わらせる。
/// うまくいけば、この関数から戻る前に newmayu は終わる。戻ったら入れ替えられなかった理由。
pub fn update_and_restart(current: &Version) -> Result<Version, String> {
    match package() {
        Package::Zip => update_zip_and_restart(current),
        Package::Msi => update_msi(current),
    }
}

/// 入れ替えの作業に使うフォルダ。落とした zip・MSI、zip の展開先、msiexec のログ、
/// [`INSTALLING`] を置く。
fn work_dir() -> PathBuf {
    std::env::temp_dir().join("newmayu-update")
}

/// インストーラー版を新しい版に入れ替える。新しい版の MSI を落として照合し、msiexec で黙って入れる。
/// 入れる途中でインストーラーが今の newmayu を終わらせ、入れ終えたら新しい版を起こす
/// （`installer/main.wxs` の CloseApplication と LaunchNewmayu）。
/// 戻るのは、msiexec が終わっても今の newmayu が終わらなかったときと、失敗したとき。
pub fn update_msi(current: &Version) -> Result<Version, String> {
    let work = work_dir();
    let _ = std::fs::remove_dir_all(&work);
    let (version, msi) = prepare(current, Package::Msi, &work)?;
    let log = work.join(MSI_LOG);
    std::fs::write(work.join(INSTALLING), version.to_text())
        .map_err(|e| format!("{} に書けない: {e}", work.display()))?;
    let status = std::process::Command::new(system32("msiexec.exe"))
        .arg("/i")
        .arg(&msi)
        .arg("/qn")
        .arg("/l*v")
        .arg(&log)
        .status()
        .map_err(|e| format!("msiexec を起こせない: {e}"));
    let _ = std::fs::remove_file(work.join(INSTALLING));
    let status = status?;
    match status.code() {
        Some(code) if update::msiexec_succeeded(code) => Ok(version),
        _ => Err(format!(
            "{} を入れられない（msiexec {status}）。ログ: {}",
            msi.display(),
            log.display()
        )),
    }
}

/// 入れ始めた版を書いておくファイル（[`work_dir`] の中）。msiexec の終わりを見届けたら消す。
/// 起動したときに残っていれば、インストーラーに終わらされて結果を見ていない。
const INSTALLING: &str = "installing.txt";

/// 前の実行で入れ始めた版が入っていなければ、失敗したことを通知する。
pub fn notify_if_install_failed() {
    let Some(current) = Version::parse(env!("CARGO_PKG_VERSION")) else {
        return;
    };
    let Some(installing) = take_installing(&work_dir()) else {
        return;
    };
    if update::install_failed(&installing, &current) {
        let reason = format!(
            "{} を入れられない。ログ: {}",
            installing.to_text(),
            work_dir().join(MSI_LOG).display()
        );
        log!("更新: 入れ替えられなかった: {reason}");
        if let Err(e) = toast::show(&update::failed_xml(&reason), FAILED_TAG) {
            log!("更新: {e}");
        }
    }
}

/// [`INSTALLING`] を読んで消す。
fn take_installing(work: &Path) -> Option<Version> {
    let path = work.join(INSTALLING);
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    Version::parse(text.trim())
}

/// msiexec のログ（[`work_dir`] の中）。
const MSI_LOG: &str = "msiexec.log";

/// 入れ替えの後の再起動に要るもの（[`set_restart`]）。
struct Restart {
    /// 新しい版に渡す引数。
    args: Vec<String>,
    /// 今の newmayu を終わらせる。
    quit: Box<dyn Fn() + Send + Sync>,
}

static RESTART: OnceLock<Restart> = OnceLock::new();

/// 入れ替えの後の再起動に要るものを、常駐を始めたときに覚えておく。
/// `args` は新しい版に渡す引数、`quit` は今の newmayu を終わらせる。
pub fn set_restart(args: Vec<String>, quit: Box<dyn Fn() + Send + Sync>) {
    let _ = RESTART.set(Restart { args, quit });
}

/// zip 版を新しい版に入れ替え、新しい版を起こして今の newmayu を終わらせる。入れ替えた版を返す。
pub fn update_zip_and_restart(current: &Version) -> Result<Version, String> {
    let restart_with = RESTART
        .get()
        .ok_or_else(|| "再起動のしかたが決まっていない".to_string())?;
    let version = update_zip(current)?;
    restart(&restart_with.args)
        .map_err(|e| format!("{} に入れ替えたが、{e}", version.to_text()))?;
    (restart_with.quit)();
    Ok(version)
}

/// 入れ替えの後に起こされたことを示す引数。後ろに古い newmayu のプロセス ID が続く。
pub const UPDATED_ARG: &str = "--updated";

/// プロセス `pid` が終わるのを `timeout` まで待つ。もう居なければすぐ戻る。終わったら `true`。
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    // SAFETY: 引数は値だけ。返ったハンドルは閉じる。
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return true;
        };
        let r = WaitForSingleObject(process, timeout.as_millis().min(u32::MAX as u128) as u32);
        let _ = CloseHandle(process);
        r == WAIT_OBJECT_0
    }
}

/// `https://host/path` を GET する。`accept` は受け取る形（Accept の値）。転送先へは WinHTTP がたどる。
fn https_get(host: &str, path: &str, accept: &str) -> Result<Vec<u8>, String> {
    let agent = HSTRING::from(format!("newmayu/{}", env!("CARGO_PKG_VERSION")));
    unsafe {
        let session = Internet::new(
            WinHttpOpen(
                &agent,
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ),
            "WinHttpOpen",
        )?;
        let connect = Internet::new(
            WinHttpConnect(
                session.0,
                &HSTRING::from(host),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            ),
            "WinHttpConnect",
        )?;
        let request = Internet::new(
            WinHttpOpenRequest(
                connect.0,
                w!("GET"),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ),
            "WinHttpOpenRequest",
        )?;
        let headers: Vec<u16> = format!("Accept: {accept}").encode_utf16().collect();
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)
            .map_err(|e| format!("{host} に送れない: {e}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("{host} から返事が無い: {e}"))?;

        let mut status = 0u32;
        let mut size = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut size,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("{host} の状態コードが読めない: {e}"))?;
        if status != 200 {
            return Err(format!("{host}{path} が状態コード {status} を返した"));
        }

        let mut body = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                request.0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("{host} からの本文が読めない: {e}"))?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
        }
        Ok(body)
    }
}

/// BCrypt のハッシュのハンドル。落とすときに閉じる。
struct Hash(BCRYPT_HASH_HANDLE);

impl Drop for Hash {
    fn drop(&mut self) {
        let _ = unsafe { BCryptDestroyHash(self.0) };
    }
}

/// ファイルの SHA-256。
pub fn sha256_file(path: &Path) -> Result<[u8; 32], String> {
    let err = |e: windows::core::Error| format!("SHA-256 が計算できない: {e}");
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("{} が開けない: {e}", path.display()))?;
    let mut handle = BCRYPT_HASH_HANDLE::default();
    unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut handle, None, None, 0).ok() }
        .map_err(err)?;
    let hash = Hash(handle);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|e| format!("{} が読めない: {e}", path.display()))?;
        if read == 0 {
            break;
        }
        unsafe { BCryptHashData(hash.0, &buf[..read], 0).ok() }.map_err(err)?;
    }
    let mut out = [0u8; 32];
    unsafe { BCryptFinishHash(hash.0, &mut out, 0).ok() }.map_err(err)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::Asset;

    #[test]
    fn parse_releases_reads_tag_and_assets() {
        let json = r#"[{"tag_name":"v0.2.0","prerelease":true,"assets":[
            {"name":"newmayu-0.2.0-x64.msi",
             "browser_download_url":"https://github.com/sway11466/newmayu/releases/download/v0.2.0/newmayu-0.2.0-x64.msi",
             "digest":"sha256:2428521f916dd3f7bfbebf17864d8574072543b22dde3df15cc2bb5d2256dcf5"}]}]"#;
        assert_eq!(
            parse_releases(json).unwrap(),
            vec![Release {
                tag: "v0.2.0".to_string(),
                assets: vec![Asset {
                    name: "newmayu-0.2.0-x64.msi".to_string(),
                    url: "https://github.com/sway11466/newmayu/releases/download/v0.2.0/newmayu-0.2.0-x64.msi".to_string(),
                    digest: Some("sha256:2428521f916dd3f7bfbebf17864d8574072543b22dde3df15cc2bb5d2256dcf5".to_string()),
                }],
            }]
        );
    }

    #[test]
    fn parse_releases_reads_null_digest_as_none() {
        let json = r#"[{"tag_name":"v0.1.0","assets":[
            {"name":"a.zip","browser_download_url":"https://example.invalid/a.zip","digest":null}]}]"#;
        assert_eq!(parse_releases(json).unwrap()[0].assets[0].digest, None);
    }

    #[test]
    fn parse_releases_rejects_broken_json() {
        assert!(parse_releases("{not json").is_err());
    }

    #[test]
    fn sha256_file_hashes_content() {
        let path = std::env::temp_dir().join(format!("newmayu-sha256-test-{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        let hash = sha256_file(&path);
        std::fs::remove_file(&path).unwrap();
        // SHA-256("abc")（FIPS 180-2 の例）
        assert_eq!(
            hash.unwrap(),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }

    #[test]
    fn sha256_file_fails_for_missing_file() {
        assert!(sha256_file(Path::new(r"C:\newmayu-no-such-file")).is_err());
    }

    #[test]
    fn test_exe_is_not_installer_package() {
        // テストの exe は target の中にあり、インストーラーが入れた exe ではない
        assert_eq!(package(), Package::Zip);
    }

    /// その PC に入っているインストーラー版を見るので普段は流さない
    /// （`cargo test -- --ignored installed_exes --nocapture`）。入っていれば、そのパスが出る。
    #[test]
    #[ignore]
    fn installed_exes_are_newmayu_exe() {
        let paths = installed_exes();
        eprintln!("{paths:?}");
        assert!(
            paths
                .iter()
                .all(|p| p.to_lowercase().ends_with(r"\newmayu.exe"))
        );
    }

    /// ネットにつなぐので普段は流さない（`cargo test -- --ignored download`）。
    #[test]
    #[ignore]
    fn download_gets_zip_of_v0_2_0_with_matching_digest() {
        let releases = fetch_releases().unwrap();
        let release = releases.iter().find(|r| r.tag == "v0.2.0").unwrap();
        let version = Version::parse("0.2.0").unwrap();
        let asset = update::asset(release, &version, Package::Zip).unwrap();
        let dir = std::env::temp_dir().join(format!("newmayu-download-{}", std::process::id()));
        let file = download(asset, &dir).unwrap();
        let size = std::fs::metadata(&file).unwrap().len();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(size > 0);
    }

    /// ネットにつなぐので普段は流さない（`cargo test -- --ignored download`）。
    #[test]
    #[ignore]
    fn download_rejects_wrong_digest() {
        let releases = fetch_releases().unwrap();
        let release = releases.iter().find(|r| r.tag == "v0.2.0").unwrap();
        let version = Version::parse("0.2.0").unwrap();
        let mut asset = update::asset(release, &version, Package::Zip)
            .unwrap()
            .clone();
        asset.digest = Some(format!("sha256:{}", "0".repeat(64)));
        let dir = std::env::temp_dir().join(format!("newmayu-download-bad-{}", std::process::id()));
        let result = download(&asset, &dir);
        let left = dir.join(&asset.name).exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            result,
            Err("newmayu-0.2.0-x64.zip のハッシュ値が合わない".to_string())
        );
        assert!(!left);
    }

    /// テストごとの空のフォルダ。
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("newmayu-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, name: &str, text: &str) {
        std::fs::write(dir.join(name), text).unwrap();
    }

    fn read(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name)).unwrap()
    }

    #[test]
    fn install_zip_replaces_files_by_placement() {
        let root = temp("install");
        let new = root.join("new");
        let dir = root.join("dir");
        std::fs::create_dir_all(&new).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "newmayu.exe",
            "help.html",
            "yamy.ini",
            "109.mayu",
            "104.mayu",
            "new.mayu",
        ] {
            write(&new, name, &format!("new {name}"));
        }
        write(&dir, "newmayu.exe", "old exe");
        write(&dir, "help.html", "old help");
        write(&dir, "yamy.ini", "my ini");
        write(&dir, "109.mayu", "bundled 109");
        write(&dir, "104.mayu", "my 104");
        write(&dir, "mine.mayu", "mine");
        let bundled: &[(&str, &[u8])] =
            &[("109.mayu", b"bundled 109"), ("104.mayu", b"bundled 104")];

        let result = install_zip(&new, &dir, bundled, 7);

        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        let got = (
            read(&dir, "newmayu.exe"),
            read(&dir, "newmayu.exe.7.old"),
            read(&dir, "help.html"),
            read(&dir, "yamy.ini"),
            read(&dir, "109.mayu"),
            read(&dir, "104.mayu"),
            read(&dir, "new.mayu"),
            read(&dir, "mine.mayu"),
        );
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(result, Ok(()));
        assert_eq!(names.len(), 8);
        assert_eq!(
            got,
            (
                "new newmayu.exe".to_string(),
                "old exe".to_string(),
                "new help.html".to_string(),
                "my ini".to_string(),
                "new 109.mayu".to_string(),
                "my 104".to_string(),
                "new new.mayu".to_string(),
                "mine".to_string(),
            )
        );
    }

    #[test]
    fn install_zip_puts_exe_back_when_it_fails() {
        let root = temp("install-fail");
        let new = root.join("new");
        let dir = root.join("dir");
        std::fs::create_dir_all(&new).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        write(&new, "newmayu.exe", "new exe");
        // 上書きする先がフォルダなので、コピーに失敗する
        write(&new, "help.html", "new help");
        std::fs::create_dir_all(dir.join("help.html")).unwrap();
        write(&dir, "newmayu.exe", "old exe");

        let result = install_zip(&new, &dir, &[], 7);

        let exe = read(&dir, "newmayu.exe");
        let left = dir.join("newmayu.exe.7.old").exists();
        let _ = std::fs::remove_dir_all(&root);
        assert!(result.is_err());
        assert_eq!(exe, "old exe");
        assert!(!left);
    }

    #[test]
    fn take_installing_reads_once() {
        let dir = temp("installing");
        write(&dir, INSTALLING, "0.3.1");
        let first = take_installing(&dir);
        let second = take_installing(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(first, Version::parse("0.3.1"));
        assert_eq!(second, None);
    }

    #[test]
    fn remove_leftovers_removes_only_renamed_files() {
        let dir = temp("leftovers");
        write(&dir, "newmayu_hook.dll.5.old", "");
        write(&dir, "newmayu.exe.5.old", "");
        write(&dir, "mine.old", "");
        write(&dir, "newmayu.exe", "");

        remove_leftovers(&dir);

        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(names, ["mine.old", "newmayu.exe"]);
    }

    #[test]
    fn extract_unpacks_zip_made_by_tar() {
        let root = temp("extract");
        let src = root.join("newmayu-9.9.9-x64");
        std::fs::create_dir_all(&src).unwrap();
        write(&src, "help.html", "help");
        let zip = root.join("newmayu-9.9.9-x64.zip");
        let made = std::process::Command::new(system32("tar.exe"))
            .args(["-a", "-c", "-f"])
            .arg(&zip)
            .arg("-C")
            .arg(&root)
            .arg("newmayu-9.9.9-x64")
            .status()
            .unwrap();
        assert!(made.success());

        let result = extract(
            &zip,
            &root.join("staging"),
            &Version::parse("9.9.9").unwrap(),
        );

        let text = result
            .as_ref()
            .ok()
            .map(|d| std::fs::read_to_string(d.join("help.html")).unwrap());
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(text.as_deref(), Some("help"));
    }

    #[test]
    fn bundled_mayu_has_files_of_installer() {
        let names: Vec<&str> = BUNDLED_MAYU.iter().map(|(n, _)| *n).collect();
        assert!(names.contains(&"109.mayu"));
        assert!(
            BUNDLED_MAYU
                .iter()
                .all(|(n, b)| n.ends_with(".mayu") && !b.is_empty())
        );
    }

    /// ネットにつなぐので普段は流さない（`cargo test -- --ignored install_zip_from_github`）。
    #[test]
    #[ignore]
    fn install_zip_from_github_into_empty_folder() {
        let root = temp("github-zip");
        let (version, zip) =
            prepare(&Version::parse("0.1.0").unwrap(), Package::Zip, &root).unwrap();
        let new = extract(&zip, &root.join("new"), &version).unwrap();
        let dir = root.join("dir");
        std::fs::create_dir_all(&dir).unwrap();
        let result = install_zip(&new, &dir, BUNDLED_MAYU, 1);
        let exe = dir.join("newmayu.exe").is_file();
        let dll = dir.join("newmayu_hook.dll").is_file();
        let ini = dir.join("yamy.ini").exists();
        let _ = std::fs::remove_dir_all(&root);
        eprintln!("{}", version.to_text());
        assert_eq!(result, Ok(()));
        assert!(exe && dll);
        // yamy.ini は無ければ無いまま（触らない）
        assert!(!ini);
    }

    /// ネットにつなぐので普段は流さない（`cargo test -- --ignored fetch_releases`）。
    #[test]
    #[ignore]
    fn fetch_releases_gets_list_from_github() {
        let releases = fetch_releases().unwrap();
        assert!(releases.iter().any(|r| r.tag == "v0.2.0"));
    }
}
