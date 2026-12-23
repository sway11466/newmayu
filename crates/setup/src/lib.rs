//! インストーラー（MSI）の中で動く処理（yamy に無い）。MSI に入れて配り、入れ先には置かない。
//!
//! 前の版のフック DLL はほかのアプリに読み込まれたままで、上書きできない。改名はできるので、
//! 新しいファイルを入れる前に改名して場所を空ける。途中で失敗したら、名前を戻す。
//! 改名した DLL は、newmayu が後の起動で消す（本体の `update::is_leftover`）。
//!
//! どちらも `installer/main.wxs` から呼ばれる。入れ先のフォルダは `CustomActionData` で受け取る。
//! インストーラーの成否は変えない（いつも成功を返し、できなかったことは MSI のログに書く）。

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::ApplicationInstallationAndServicing::{
    INSTALLMESSAGE_INFO, MSIHANDLE, MsiCloseHandle, MsiCreateRecord, MsiGetPropertyW,
    MsiProcessMessage, MsiRecordSetStringW,
};
use windows::core::{HSTRING, PWSTR, w};

const DLL: &str = "newmayu_hook.dll";

/// 前の版のフック DLL を改名する。
#[unsafe(no_mangle)]
pub extern "system" fn RenameHookDll(install: MSIHANDLE) -> u32 {
    let Some(dir) = install_dir(install) else {
        return ERROR_SUCCESS.0;
    };
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    match rename_dll(&dir, stamp) {
        Ok(true) => log(install, "前の版のフック DLL を改名した"),
        Ok(false) => log(install, "前の版のフック DLL は無い"),
        Err(e) => log(install, &format!("前の版のフック DLL を改名できない: {e}")),
    }
    ERROR_SUCCESS.0
}

/// 途中で失敗したとき、改名したフック DLL の名前を戻す。
#[unsafe(no_mangle)]
pub extern "system" fn RestoreHookDll(install: MSIHANDLE) -> u32 {
    let Some(dir) = install_dir(install) else {
        return ERROR_SUCCESS.0;
    };
    match restore_dll(&dir) {
        Ok(true) => log(install, "フック DLL の名前を戻した"),
        Ok(false) => {}
        Err(e) => log(install, &format!("フック DLL の名前を戻せない: {e}")),
    }
    ERROR_SUCCESS.0
}

/// フック DLL を `newmayu_hook.dll.<stamp>.old` に改名する。無ければ `Ok(false)`。
fn rename_dll(dir: &Path, stamp: u64) -> std::io::Result<bool> {
    let dll = dir.join(DLL);
    if !dll.exists() {
        return Ok(false);
    }
    std::fs::rename(&dll, dir.join(format!("{DLL}.{stamp}.old")))?;
    Ok(true)
}

/// フック DLL が無ければ、[`rename_dll`] で最後に改名したものを戻す。戻すものが無ければ `Ok(false)`。
fn restore_dll(dir: &Path) -> std::io::Result<bool> {
    let dll = dir.join(DLL);
    if dll.exists() {
        return Ok(false);
    }
    let last = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter_map(|e| Some((renamed_stamp(&e.file_name().to_string_lossy())?, e.path())))
        .max();
    match last {
        Some((_, old)) => std::fs::rename(old, dll).map(|()| true),
        None => Ok(false),
    }
}

/// [`rename_dll`] が付けた名前なら、その `stamp`。
fn renamed_stamp(name: &str) -> Option<u64> {
    name.strip_prefix(DLL)?
        .strip_prefix('.')?
        .strip_suffix(".old")?
        .parse()
        .ok()
}

fn install_dir(install: MSIHANDLE) -> Option<PathBuf> {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: buf は len 文字書ける。
    let r = unsafe {
        MsiGetPropertyW(
            install,
            w!("CustomActionData"),
            Some(PWSTR(buf.as_mut_ptr())),
            Some(&mut len),
        )
    };
    if r != ERROR_SUCCESS.0 || len == 0 {
        log(install, "入れ先のフォルダが分からない");
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(
        &buf[..len as usize],
    )))
}

/// MSI のログ（`msiexec /l*v`）に 1 行書く。
fn log(install: MSIHANDLE, text: &str) {
    // SAFETY: record はこの関数が作って閉じる。
    unsafe {
        let record = MsiCreateRecord(1);
        MsiRecordSetStringW(record, 0, &HSTRING::from(format!("newmayu: {text}")));
        MsiProcessMessage(install, INSTALLMESSAGE_INFO, record);
        MsiCloseHandle(record);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("newmayu-setup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// フォルダの中のファイル名と中身。名前の順。
    fn files(dir: &Path) -> Vec<(String, String)> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    std::fs::read_to_string(e.path()).unwrap(),
                )
            })
            .collect();
        files.sort();
        files
    }

    fn pair(name: &str, text: &str) -> (String, String) {
        (name.to_string(), text.to_string())
    }

    #[test]
    fn rename_dll_leaves_place_for_new_file() {
        let dir = temp("rename");
        std::fs::write(dir.join(DLL), "old").unwrap();
        let result = rename_dll(&dir, 7);
        let got = files(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(result.unwrap());
        assert_eq!(got, [pair("newmayu_hook.dll.7.old", "old")]);
    }

    #[test]
    fn rename_dll_without_dll_does_nothing() {
        let dir = temp("rename-none");
        let result = rename_dll(&dir, 7);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!result.unwrap());
    }

    #[test]
    fn restore_dll_puts_back_last_renamed() {
        let dir = temp("restore");
        std::fs::write(dir.join("newmayu_hook.dll.9.old"), "older").unwrap();
        std::fs::write(dir.join("newmayu_hook.dll.10.old"), "last").unwrap();
        // 日付の形など、ほかの付け方の名前は戻さない
        std::fs::write(dir.join("newmayu_hook.dll.20261222-011019.old"), "other").unwrap();
        let result = restore_dll(&dir);
        let got = files(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(result.unwrap());
        assert_eq!(
            got,
            [
                pair("newmayu_hook.dll", "last"),
                pair("newmayu_hook.dll.20261222-011019.old", "other"),
                pair("newmayu_hook.dll.9.old", "older"),
            ]
        );
    }

    #[test]
    fn restore_dll_without_a_renamed_dll_does_nothing() {
        let dir = temp("restore-none");
        let result = restore_dll(&dir);
        let got = files(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!result.unwrap());
        assert_eq!(got, []);
    }

    #[test]
    fn restore_dll_keeps_existing_dll() {
        let dir = temp("restore-keep");
        std::fs::write(dir.join(DLL), "now").unwrap();
        std::fs::write(dir.join("newmayu_hook.dll.7.old"), "old").unwrap();
        let result = restore_dll(&dir);
        let got = files(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!result.unwrap());
        assert_eq!(
            got,
            [
                pair("newmayu_hook.dll", "now"),
                pair("newmayu_hook.dll.7.old", "old"),
            ]
        );
    }
}
