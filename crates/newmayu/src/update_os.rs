//! 自動更新の Win32 側（yamy に無い機能）。
//!
//! - GitHub のリリースの一覧を WinHTTP で取ってきて、JSON を Windows.Data.Json で読む
//! - 落としたファイルの SHA-256 を BCrypt で計算する
//! - 自動の確認（起動したときと、その後 24 時間ごと）と、新しい版の通知・押されたボタンの処理
//!
//! どれを選ぶか・合うかの判断は [`crate::update`]。

use std::ffi::c_void;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, SystemTime};

use windows::Data::Json::{JsonArray, JsonObject, JsonValueType};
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
use windows::core::{HSTRING, PCWSTR, w};

use crate::log;
use crate::setting::Ini;
use crate::toast;
use crate::update::{self, Answer, Asset, Check, Release, Version};

/// リリースの一覧を取る先（GitHub の REST API）。
const RELEASES_HOST: &str = "api.github.com";
const RELEASES_PATH: &str = "/repos/sway11466/newmayu/releases";

/// 自動の確認の間隔。
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// 自動の確認の時刻が来たかを見る間隔。眠っていた間も数えるため、時計を見直す。
const WATCH_TICK: Duration = Duration::from_secs(10 * 60);
/// 新しい版の通知の印。残っている通知を、次の通知で置き換える。
const NOTICE_TAG: &str = "update";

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
pub fn answer(args: &str) {
    match update::parse_answer(args) {
        Some(Answer::Update(v)) => {
            log!(
                "通知: 「アップデート」{}（差し替えはまだ無い）",
                v.to_text()
            )
        }
        Some(Answer::Later) => log!("通知: 「今は不要」"),
        Some(Answer::Never(v)) => match Ini::beside_exe() {
            Ok(ini) if ini.set_skip_update(&v.to_text()) => {
                log!("通知: 「2 度と出さない」{}", v.to_text())
            }
            Ok(ini) => log!("通知: {} に書けない", ini.path().display()),
            Err(e) => log!("通知: {e}"),
        },
        None => log!("通知から知らない値が届いた: {args}"),
    }
}

/// newmayu のリリースの一覧（新しい順に 1 ページ分）を GitHub から取ってくる。
pub fn fetch_releases() -> Result<Vec<Release>, String> {
    let body = https_get(RELEASES_HOST, RELEASES_PATH)?;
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

/// `https://<host><path>` を GET して、本文を返す。状態コードが 200 でなければ失敗。
fn https_get(host: &str, path: &str) -> Result<Vec<u8>, String> {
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
        let headers: Vec<u16> = "Accept: application/vnd.github+json"
            .encode_utf16()
            .collect();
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

    /// ネットにつなぐので普段は流さない（`cargo test -- --ignored fetch_releases`）。
    #[test]
    #[ignore]
    fn fetch_releases_gets_list_from_github() {
        let releases = fetch_releases().unwrap();
        assert!(releases.iter().any(|r| r.tag == "v0.2.0"));
    }
}
