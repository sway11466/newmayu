//! 自動更新の判断（OS 非依存。yamy に無い機能）。
//!
//! GitHub のリリースの一覧（[`Release`]）から、今の版より新しい版を選び、
//! 落とす添付ファイルを選び、落としたファイルのハッシュ値を照合する。
//! 一覧を取ってくる・ハッシュ値を計算するのは [`crate::update_os`]。

use std::cmp::Ordering;

/// GitHub のリリース 1 つ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// タグの名前（`v0.2.0`）。
    pub tag: String,
    pub assets: Vec<Asset>,
}

/// リリースの添付ファイル 1 つ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    /// ファイル名（`newmayu-0.2.0-x64.msi`）。
    pub name: String,
    /// 落とす先の URL。
    pub url: String,
    /// GitHub が出しているハッシュ値（`sha256:` に 16 進の 64 文字）。出ていなければ `None`。
    pub digest: Option<String>,
}

/// 配り方。落とす添付ファイルの種類を決める。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Package {
    /// インストーラー版（MSI）。
    Msi,
    /// zip 版。
    Zip,
}

/// 版の番号（`0.2.0`、`1.0.0-beta.1`）。並びは SemVer の順。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    core: [u64; 3],
    /// `-` の後ろ（プレリリースの印）を `.` で分けたもの。無ければ空。
    pre: Vec<String>,
}

impl Version {
    /// `0.2.0` か `v0.2.0` を読む。`+` の後ろ（ビルドの印）は並びに使わないので捨てる。
    pub fn parse(text: &str) -> Option<Version> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let text = text.split_once('+').map_or(text, |(v, _)| v);
        let (core_text, pre_text) = match text.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (text, None),
        };
        let mut nums = core_text.split('.');
        let mut core = [0u64; 3];
        for n in &mut core {
            *n = nums.next()?.parse().ok()?;
        }
        if nums.next().is_some() {
            return None;
        }
        let pre = match pre_text {
            Some(p) if p.split('.').any(str::is_empty) => return None,
            Some(p) => p.split('.').map(str::to_string).collect(),
            None => vec![],
        };
        Some(Version { core, pre })
    }

    /// `0.2.0` の形で書く。
    pub fn to_text(&self) -> String {
        let [a, b, c] = self.core;
        if self.pre.is_empty() {
            format!("{a}.{b}.{c}")
        } else {
            format!("{a}.{b}.{c}-{}", self.pre.join("."))
        }
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| {
            match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                // プレリリースの印が付いた版は、付いていない同じ番号の版より古い
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&other.pre) {
                        let order = pre_part_cmp(a, b);
                        if order != Ordering::Equal {
                            return order;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            }
        })
    }
}

/// プレリリースの印の 1 区切りの並び。数どうしは数で、数は文字より古い、文字どうしは文字コード順。
fn pre_part_cmp(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// 新しい版を調べた結果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    /// 新しい版がある。
    Newer(Version),
    /// 今の版が最新。
    Latest,
    /// 調べられなかった（理由）。
    Failed(String),
}

/// リリースの一覧を取ってきた結果から、新しい版があるかを決める。
pub fn check(releases: Result<Vec<Release>, String>, current: &Version) -> Check {
    match releases {
        Ok(list) => match newest(&list, current) {
            Some((_, version)) => Check::Newer(version),
            None => Check::Latest,
        },
        Err(reason) => Check::Failed(reason),
    }
}

/// `current` より新しい版のうち、いちばん新しいリリースとその版。無ければ `None`。
/// タグが版の番号として読めないリリースは見ない。
pub fn newest<'a>(releases: &'a [Release], current: &Version) -> Option<(&'a Release, Version)> {
    releases
        .iter()
        .filter_map(|r| Version::parse(&r.tag).map(|v| (r, v)))
        .filter(|(_, v)| v > current)
        .max_by(|(_, a), (_, b)| a.cmp(b))
}

/// リリースから、配り方に合う添付ファイル（`newmayu-<版>-x64.msi` か `.zip`）を選ぶ。
pub fn asset<'a>(release: &'a Release, version: &Version, package: Package) -> Option<&'a Asset> {
    let name = asset_name(version, package);
    release.assets.iter().find(|a| a.name == name)
}

/// 配り方に合う添付ファイルの名前（`newmayu-<版>-x64.msi` か `.zip`）。
fn asset_name(version: &Version, package: Package) -> String {
    let ext = match package {
        Package::Msi => "msi",
        Package::Zip => "zip",
    };
    format!("newmayu-{}-x64.{ext}", version.to_text())
}

/// 添付ファイルのハッシュ値と、落としたファイルから計算した SHA-256 が合うか。
/// ハッシュ値が出ていない・SHA-256 でないときは合わないとする。
pub fn digest_matches(asset: &Asset, sha256: &[u8; 32]) -> bool {
    let Some(hex) = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
    else {
        return false;
    };
    let computed: String = sha256.iter().map(|b| format!("{b:02x}")).collect();
    hex.eq_ignore_ascii_case(&computed)
}

/// 入れ替えに使う、新しい版とその添付ファイルを選ぶ。新しい版が無い・合う添付ファイルが無いときは理由。
pub fn pick(
    releases: &[Release],
    current: &Version,
    package: Package,
) -> Result<(Version, Asset), String> {
    let (release, version) =
        newest(releases, current).ok_or_else(|| "新しい版が無い".to_string())?;
    match asset(release, &version, package) {
        Some(a) => Ok((version, a.clone())),
        None => Err(format!(
            "{} に {} が無い",
            version.to_text(),
            asset_name(&version, package)
        )),
    }
}

/// `https://ホスト/パス` をホストとパスに分ける。https でなければ `None`。
pub fn https_parts(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    (!host.is_empty()).then_some((host, path))
}

/// 2 つのパスが同じファイルを指すか（Windows のパスとして、大文字・小文字と `\\?\` の有無を問わない）。
pub fn same_path(a: &str, b: &str) -> bool {
    let plain = |p: &str| p.strip_prefix(r"\\?\").unwrap_or(p).to_lowercase();
    plain(a) == plain(b)
}

/// zip 版の入れ替えで、新しい版のファイル 1 つの扱い。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// 新しい版で上書きする（無ければ置く）。
    Copy,
    /// 動いている exe・読み込まれている DLL。今のものを改名してから新しい版を置く。
    Swap,
    /// 今のものを残す。
    Keep,
}

/// zip 版の入れ替えで、新しい版のファイル `name` をどう扱うか。
/// `existing` はフォルダにある今のファイルの中身、`bundled` は今の版に同梱した同じ名前の `.mayu` の中身。
///
/// - `yamy.ini` は触らない
/// - `newmayu.exe`・`newmayu_hook.dll` は改名してから置く
/// - `.mayu` は、同梱したものから変わっていなければ上書きする。書き換えたもの・利用者が置いたもの・
///   消したものは残す。今の版に無かったものは置く
/// - それ以外は上書きする
pub fn placement(name: &str, existing: Option<&[u8]>, bundled: Option<&[u8]>) -> Placement {
    let lower = name.to_ascii_lowercase();
    if lower == "yamy.ini" {
        return Placement::Keep;
    }
    if lower == "newmayu.exe" || lower == "newmayu_hook.dll" {
        return Placement::Swap;
    }
    if !lower.ends_with(".mayu") {
        return Placement::Copy;
    }
    match (existing, bundled) {
        (None, None) => Placement::Copy,
        (Some(e), Some(b)) if e == b => Placement::Copy,
        _ => Placement::Keep,
    }
}

/// 改名した古い exe・DLL の名前（`newmayu_hook.dll.<stamp>.old`）。
pub fn leftover_name(name: &str, stamp: u64) -> String {
    format!("{name}.{stamp}.old")
}

/// [`leftover_name`] で改名したファイルか。後の起動で消す。
pub fn is_leftover(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["newmayu.exe.", "newmayu_hook.dll."].iter().any(|prefix| {
        lower
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(".old"))
            .is_some_and(|stamp| !stamp.is_empty() && stamp.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// msiexec の終わりのコードが、入れ終えたことを示すか。
/// 3010・1641 は入れ終えたうえで再起動を求めるもの（使用中のフック DLL があると出る）。
pub fn msiexec_succeeded(code: i32) -> bool {
    matches!(code, 0 | 3010 | 1641)
}

/// 入れ始めた版（`installing`）が入っていないか。インストーラーは newmayu を終わらせてから入れるので、
/// 失敗したことは、起動し直した前の版がこれで知る。
pub fn install_failed(installing: &Version, current: &Version) -> bool {
    current < installing
}

/// 新しい版の通知を出すか。「2 度と出さない」で止めた版（`skipped`）より新しい版だけ出す。
pub fn should_notify(found: &Version, skipped: Option<&Version>) -> bool {
    skipped.is_none_or(|s| found > s)
}

/// 新しい版の通知で押されたもの。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// 「アップデート」。
    Update(Version),
    /// 「今は不要」と、通知の本文。
    Later,
    /// 「2 度と出さない」。この版を記録する。
    Never(Version),
    /// 更新した・更新できなかったの通知の本文。何もしない。
    Dismiss,
}

/// 新しい版に更新した直後か。前に起動した版（`last`）より今の版が新しければ更新した直後。
/// 前に起動した版が分からなければ（初めての起動）、更新した直後とはしない。
pub fn just_updated(last: Option<&Version>, current: &Version) -> bool {
    last.is_some_and(|l| current > l)
}

/// 更新した後の通知の中身。
pub fn updated_xml(current: &Version) -> String {
    format!(
        r#"<toast launch="dismiss">
  <visual><binding template="ToastGeneric">
    <text>newmayu {} に更新しました</text>
  </binding></visual>
</toast>"#,
        escape(&current.to_text())
    )
}

/// 更新できなかったときの通知の中身。`reason` は理由。
pub fn failed_xml(reason: &str) -> String {
    format!(
        r#"<toast launch="dismiss">
  <visual><binding template="ToastGeneric">
    <text>newmayu を更新できませんでした</text>
    <text>{}</text>
  </binding></visual>
</toast>"#,
        escape(reason)
    )
}

/// 新しい版の通知の中身（Windows の通知の XML）。押されたものは [`parse_answer`] で読む。
pub fn notice_xml(found: &Version) -> String {
    let v = escape(&found.to_text());
    format!(
        r#"<toast launch="later">
  <visual><binding template="ToastGeneric">
    <text>newmayu {v} があります</text>
  </binding></visual>
  <actions>
    <action content="アップデート" arguments="update:{v}" activationType="foreground"/>
    <action content="今は不要" arguments="later" activationType="foreground"/>
    <action content="2 度と出さない" arguments="never:{v}" activationType="foreground"/>
  </actions>
</toast>"#
    )
}

/// XML の本文・属性の値に入れられるようにする。
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// 通知から届いた文字列（ボタンの `arguments`）を読む。知らないものは `None`。
pub fn parse_answer(args: &str) -> Option<Answer> {
    match args {
        "later" => return Some(Answer::Later),
        "dismiss" => return Some(Answer::Dismiss),
        _ => {}
    }
    let (kind, version) = args.split_once(':')?;
    let version = Version::parse(version)?;
    match kind {
        "update" => Some(Answer::Update(version)),
        "never" => Some(Answer::Never(version)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn release(tag: &str) -> Release {
        Release {
            tag: tag.to_string(),
            assets: vec![],
        }
    }

    fn file(name: &str, digest: Option<&str>) -> Asset {
        Asset {
            name: name.to_string(),
            url: format!("https://example.invalid/{name}"),
            digest: digest.map(str::to_string),
        }
    }

    #[test]
    fn parse_reads_tag_with_v() {
        assert_eq!(v("v0.2.0"), v("0.2.0"));
    }

    #[test]
    fn parse_rejects_non_version() {
        assert_eq!(Version::parse("nightly"), None);
        assert_eq!(Version::parse("v1.2"), None);
    }

    #[test]
    fn to_text_writes_without_v() {
        assert_eq!(v("v1.0.0-beta.1").to_text(), "1.0.0-beta.1");
    }

    #[test]
    fn parse_drops_build_metadata() {
        assert_eq!(v("1.0.0+abc"), v("1.0.0"));
    }

    #[test]
    fn minor_compares_as_number() {
        assert!(v("0.10.0") > v("0.9.0"));
    }

    #[test]
    fn prerelease_is_older_than_release() {
        assert!(v("1.0.0-beta") < v("1.0.0"));
    }

    #[test]
    fn prerelease_numbers_compare_as_number() {
        assert!(v("1.0.0-beta.10") > v("1.0.0-beta.2"));
    }

    #[test]
    fn prerelease_number_is_older_than_word() {
        assert!(v("1.0.0-1") < v("1.0.0-alpha"));
    }

    #[test]
    fn prerelease_with_more_parts_is_newer() {
        assert!(v("1.0.0-alpha.1") > v("1.0.0-alpha"));
    }

    #[test]
    fn newest_picks_highest_newer_version() {
        let releases = [release("v0.3.0"), release("v0.4.0"), release("v0.2.0")];
        let (found, version) = newest(&releases, &v("0.2.0")).unwrap();
        assert_eq!(found.tag, "v0.4.0");
        assert_eq!(version, v("0.4.0"));
    }

    #[test]
    fn newest_is_none_when_current_is_latest() {
        let releases = [release("v0.2.0"), release("v0.1.0")];
        assert_eq!(newest(&releases, &v("0.2.0")), None);
    }

    #[test]
    fn newest_skips_unreadable_tag() {
        let releases = [release("nightly"), release("v0.3.0")];
        assert_eq!(newest(&releases, &v("0.2.0")).unwrap().0.tag, "v0.3.0");
    }

    #[test]
    fn newest_includes_a_prerelease() {
        let releases = [release("v0.3.0-beta.1")];
        let (found, version) = newest(&releases, &v("0.2.0")).unwrap();
        assert_eq!(found.tag, "v0.3.0-beta.1");
        assert_eq!(version, v("0.3.0-beta.1"));
    }

    #[test]
    fn check_finds_newer_version() {
        let releases = Ok(vec![release("v0.3.0"), release("v0.2.0")]);
        assert_eq!(check(releases, &v("0.2.0")), Check::Newer(v("0.3.0")));
    }

    #[test]
    fn check_says_latest_when_nothing_newer() {
        let releases = Ok(vec![release("v0.2.0")]);
        assert_eq!(check(releases, &v("0.2.0")), Check::Latest);
    }

    #[test]
    fn check_passes_fetch_failure() {
        let releases = Err("つながらない".to_string());
        assert_eq!(
            check(releases, &v("0.2.0")),
            Check::Failed("つながらない".to_string())
        );
    }

    #[test]
    fn asset_picks_msi_for_installer() {
        let mut r = release("v0.3.0");
        r.assets = vec![
            file("newmayu-0.3.0-x64.zip", None),
            file("newmayu-0.3.0-x64.msi", None),
        ];
        assert_eq!(
            asset(&r, &v("0.3.0"), Package::Msi).unwrap().name,
            "newmayu-0.3.0-x64.msi"
        );
    }

    #[test]
    fn asset_picks_zip_for_zip() {
        let mut r = release("v0.3.0");
        r.assets = vec![
            file("newmayu-0.3.0-x64.msi", None),
            file("newmayu-0.3.0-x64.zip", None),
        ];
        assert_eq!(
            asset(&r, &v("0.3.0"), Package::Zip).unwrap().name,
            "newmayu-0.3.0-x64.zip"
        );
    }

    #[test]
    fn asset_is_none_when_missing() {
        let mut r = release("v0.3.0");
        r.assets = vec![file("newmayu-0.3.0-x64.zip", None)];
        assert_eq!(asset(&r, &v("0.3.0"), Package::Msi), None);
    }

    const SHA: [u8; 32] = [
        0x24, 0x28, 0x52, 0x1f, 0x91, 0x6d, 0xd3, 0xf7, 0xbf, 0xbe, 0xbf, 0x17, 0x86, 0x4d, 0x85,
        0x74, 0x07, 0x25, 0x43, 0xb2, 0x2d, 0xde, 0x3d, 0xf1, 0x5c, 0xc2, 0xbb, 0x5d, 0x22, 0x56,
        0xdc, 0xf5,
    ];

    #[test]
    fn digest_matches_same_hash() {
        let a = file(
            "a.msi",
            Some("sha256:2428521f916dd3f7bfbebf17864d8574072543b22dde3df15cc2bb5d2256dcf5"),
        );
        assert!(digest_matches(&a, &SHA));
    }

    #[test]
    fn digest_matches_upper_case_hex() {
        let a = file(
            "a.msi",
            Some("sha256:2428521F916DD3F7BFBEBF17864D8574072543B22DDE3DF15CC2BB5D2256DCF5"),
        );
        assert!(digest_matches(&a, &SHA));
    }

    #[test]
    fn digest_rejects_other_hash() {
        let a = file(
            "a.msi",
            Some("sha256:0000000000000000000000000000000000000000000000000000000000000000"),
        );
        assert!(!digest_matches(&a, &SHA));
    }

    #[test]
    fn digest_rejects_missing_digest() {
        assert!(!digest_matches(&file("a.msi", None), &SHA));
    }

    #[test]
    fn digest_rejects_other_algorithm() {
        let a = file(
            "a.msi",
            Some("sha512:2428521f916dd3f7bfbebf17864d8574072543b22dde3df15cc2bb5d2256dcf5"),
        );
        assert!(!digest_matches(&a, &SHA));
    }

    #[test]
    fn notify_when_nothing_skipped() {
        assert!(should_notify(&v("0.3.0"), None));
    }

    #[test]
    fn no_notify_for_skipped_version() {
        assert!(!should_notify(&v("0.3.0"), Some(&v("0.3.0"))));
    }

    #[test]
    fn no_notify_for_older_than_skipped() {
        assert!(!should_notify(&v("0.3.0"), Some(&v("0.4.0"))));
    }

    #[test]
    fn notify_for_newer_than_skipped() {
        assert!(should_notify(&v("0.4.0"), Some(&v("0.3.0"))));
    }

    #[test]
    fn notice_has_version_and_three_buttons() {
        let xml = notice_xml(&v("0.3.0"));
        assert!(xml.contains("<text>newmayu 0.3.0 があります</text>"));
        assert!(xml.contains(r#"<action content="アップデート" arguments="update:0.3.0""#));
        assert!(xml.contains(r#"<action content="今は不要" arguments="later""#));
        assert!(xml.contains(r#"<action content="2 度と出さない" arguments="never:0.3.0""#));
    }

    #[test]
    fn notice_escapes_version() {
        let xml = notice_xml(&v("0.3.0-a<b"));
        assert!(xml.contains("0.3.0-a&lt;b"));
        assert!(!xml.contains("a<b"));
    }

    #[test]
    fn answers_of_notice_are_read_back() {
        let xml = notice_xml(&v("0.3.0"));
        for (args, answer) in [
            ("update:0.3.0", Answer::Update(v("0.3.0"))),
            ("later", Answer::Later),
            ("never:0.3.0", Answer::Never(v("0.3.0"))),
        ] {
            assert!(xml.contains(&format!(r#"arguments="{args}""#)), "{args}");
            assert_eq!(parse_answer(args), Some(answer));
        }
    }

    #[test]
    fn body_of_notice_is_later() {
        assert!(notice_xml(&v("0.3.0")).contains(r#"<toast launch="later""#));
    }

    #[test]
    fn just_updated_when_newer_than_last_run() {
        assert!(just_updated(Some(&v("0.2.0")), &v("0.3.0")));
        assert!(!just_updated(Some(&v("0.3.0")), &v("0.3.0")));
        assert!(!just_updated(Some(&v("0.4.0")), &v("0.3.0")));
        assert!(!just_updated(None, &v("0.3.0")));
    }

    #[test]
    fn updated_notice_tells_version_and_body_does_nothing() {
        let xml = updated_xml(&v("0.3.0"));
        assert!(xml.contains("newmayu 0.3.0 に更新しました"));
        assert!(xml.contains(r#"<toast launch="dismiss""#));
        assert_eq!(parse_answer("dismiss"), Some(Answer::Dismiss));
    }

    #[test]
    fn failed_notice_tells_escaped_reason() {
        let xml = failed_xml("a<b");
        assert!(xml.contains("newmayu を更新できませんでした"));
        assert!(xml.contains("a&lt;b"));
        assert!(xml.contains(r#"<toast launch="dismiss""#));
    }

    #[test]
    fn install_failed_when_still_older_than_installing() {
        assert!(install_failed(&v("0.3.1"), &v("0.3.0")));
        assert!(!install_failed(&v("0.3.1"), &v("0.3.1")));
        assert!(!install_failed(&v("0.3.1"), &v("0.4.0")));
    }

    #[test]
    fn unknown_answer_is_none() {
        assert_eq!(parse_answer(""), None);
        assert_eq!(parse_answer("never:abc"), None);
        assert_eq!(parse_answer("other"), None);
    }

    fn release_with(tag: &str, names: &[&str]) -> Release {
        Release {
            tag: tag.to_string(),
            assets: names.iter().map(|n| file(n, None)).collect(),
        }
    }

    #[test]
    fn pick_chooses_asset_of_newest_version() {
        let list = [
            release_with(
                "v0.3.0",
                &["newmayu-0.3.0-x64.msi", "newmayu-0.3.0-x64.zip"],
            ),
            release_with("v0.2.0", &["newmayu-0.2.0-x64.zip"]),
        ];
        let (version, asset) = pick(&list, &v("0.2.0"), Package::Zip).unwrap();
        assert_eq!(version, v("0.3.0"));
        assert_eq!(asset.name, "newmayu-0.3.0-x64.zip");
    }

    #[test]
    fn pick_fails_without_newer_version() {
        let list = [release_with("v0.2.0", &["newmayu-0.2.0-x64.zip"])];
        assert_eq!(
            pick(&list, &v("0.2.0"), Package::Zip),
            Err("新しい版が無い".to_string())
        );
    }

    #[test]
    fn pick_fails_without_matching_asset() {
        let list = [release_with("v0.3.0", &["newmayu-0.3.0-x64.zip"])];
        assert_eq!(
            pick(&list, &v("0.2.0"), Package::Msi),
            Err("0.3.0 に newmayu-0.3.0-x64.msi が無い".to_string())
        );
    }

    #[test]
    fn https_parts_splits_host_and_path() {
        assert_eq!(
            https_parts("https://github.com/sway11466/newmayu/releases/download/v0.2.0/a.zip?x=1"),
            Some((
                "github.com",
                "/sway11466/newmayu/releases/download/v0.2.0/a.zip?x=1"
            ))
        );
    }

    #[test]
    fn https_parts_rejects_other_urls() {
        assert_eq!(https_parts("http://github.com/a"), None);
        assert_eq!(https_parts("https://github.com"), None);
        assert_eq!(https_parts("https:///a"), None);
    }

    #[test]
    fn msiexec_success_includes_reboot_required() {
        assert!(msiexec_succeeded(0));
        assert!(msiexec_succeeded(3010));
        assert!(msiexec_succeeded(1641));
        assert!(!msiexec_succeeded(1603));
        assert!(!msiexec_succeeded(1625));
    }

    #[test]
    fn placement_keeps_yamy_ini() {
        assert_eq!(placement("yamy.ini", Some(b"x"), None), Placement::Keep);
        assert_eq!(placement("yamy.ini", None, None), Placement::Keep);
    }

    #[test]
    fn placement_swaps_exe_and_hook_dll() {
        assert_eq!(placement("newmayu.exe", Some(b"x"), None), Placement::Swap);
        assert_eq!(
            placement("newmayu_hook.dll", Some(b"x"), None),
            Placement::Swap
        );
    }

    #[test]
    fn placement_copies_other_files() {
        assert_eq!(placement("help.html", Some(b"x"), None), Placement::Copy);
        assert_eq!(placement("LICENSE", None, None), Placement::Copy);
    }

    #[test]
    fn placement_replaces_bundled_mayu_only_when_unchanged() {
        assert_eq!(
            placement("109.mayu", Some(b"old"), Some(b"old")),
            Placement::Copy
        );
        assert_eq!(
            placement("109.mayu", Some(b"edited"), Some(b"old")),
            Placement::Keep
        );
    }

    #[test]
    fn placement_keeps_mayu_placed_by_user() {
        assert_eq!(placement("my.mayu", Some(b"mine"), None), Placement::Keep);
    }

    #[test]
    fn placement_does_not_restore_deleted_bundled_mayu() {
        assert_eq!(placement("dot.mayu", None, Some(b"old")), Placement::Keep);
    }

    #[test]
    fn placement_copies_mayu_new_in_this_version() {
        assert_eq!(placement("new.mayu", None, None), Placement::Copy);
    }

    #[test]
    fn placement_ignores_case_of_name() {
        assert_eq!(placement("YAMY.INI", Some(b"x"), None), Placement::Keep);
        assert_eq!(placement("NewMayu.EXE", Some(b"x"), None), Placement::Swap);
        assert_eq!(placement("My.MAYU", Some(b"mine"), None), Placement::Keep);
    }

    #[test]
    fn leftover_name_is_recognized_as_leftover() {
        assert_eq!(
            leftover_name("newmayu_hook.dll", 1766212345),
            "newmayu_hook.dll.1766212345.old"
        );
        assert!(is_leftover(&leftover_name("newmayu.exe", 1)));
        assert!(is_leftover(&leftover_name("newmayu_hook.dll", 1)));
    }

    #[test]
    fn is_leftover_rejects_other_old_files() {
        assert!(!is_leftover("newmayu.exe"));
        assert!(!is_leftover("newmayu.exe.old"));
        assert!(!is_leftover("newmayu.exe.backup.old"));
        assert!(!is_leftover("109.mayu.1.old"));
    }

    #[test]
    fn same_path_ignores_case_and_long_prefix() {
        assert!(same_path(
            r"C:\Users\A\newmayu.exe",
            r"c:\users\a\NEWMAYU.EXE"
        ));
        assert!(same_path(r"\\?\C:\a\newmayu.exe", r"C:\a\newmayu.exe"));
        assert!(!same_path(r"C:\a\newmayu.exe", r"C:\b\newmayu.exe"));
    }
}
