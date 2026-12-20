//! ログの見出しとバージョンの画面に出すビルドの情報（yamy の `__DATE__`・`__TIME__`・コンパイラ）。
//! 同梱する `.mayu` の中身も入れる（`bundled_mayu`）。
//! yamy の `LOGNAME`・`COMPUTERNAME` は入れない（作った人の環境を配布物に入れない）。

use std::process::Command;

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

unsafe extern "system" {
    fn GetLocalTime(st: *mut SystemTime);
}

fn main() {
    // アイコンとマニフェスト（res/newmayu.rc）を exe のリソースに入れる。
    // examples にも入れる（`cargo run --example keytable -- … --window` で同じ見た目を見るため）
    embed_resource::compile_for_everything("res/newmayu.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("res/newmayu.rc をコンパイルできない");
    println!("cargo:rerun-if-changed=res");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let compiler = Command::new(rustc)
        .arg("-V")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let mut t = SystemTime::default();
    // SAFETY: t は書き込める SYSTEMTIME と同じ並び。
    unsafe { GetLocalTime(&mut t) };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    // __DATE__ と __TIME__ の形
    let date = format!(
        "{} {:>2} {}",
        MONTHS[(t.month as usize).clamp(1, 12) - 1],
        t.day,
        t.year
    );
    let time = format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second);
    println!("cargo:rustc-env=NEWMAYU_BUILT_AT={date} {time}");
    println!("cargo:rustc-env=NEWMAYU_COMPILER={compiler}");
    bundled_mayu();
}

/// 配布物に同梱する `.mayu`（`installer/files`）の名前と中身を exe に入れる。
/// zip 版の入れ替えで、利用者が書き換えていないかを見るため（`update_os`）。
fn bundled_mayu() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR が無い");
    let files = std::path::Path::new(&manifest).join("../../installer/files");
    println!("cargo:rerun-if-changed={}", files.display());
    let mut entries: Vec<_> = std::fs::read_dir(&files)
        .expect("installer/files が読めない")
        .map(|e| e.expect("installer/files が読めない").path())
        .filter(|p| p.extension().is_some_and(|x| x == "mayu"))
        .collect();
    entries.sort();
    let mut code = String::from("pub const BUNDLED_MAYU: &[(&str, &[u8])] = &[\n");
    for path in entries {
        let name = path.file_name().unwrap().to_string_lossy();
        code.push_str(&format!("    ({name:?}, include_bytes!({path:?})),\n"));
    }
    code.push_str("];\n");
    let out = std::path::Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR が無い"))
        .join("bundled_mayu.rs");
    std::fs::write(out, code).expect("bundled_mayu.rs に書けない");
}
