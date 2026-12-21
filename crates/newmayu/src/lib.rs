//! newmayu: YAMY（窓使いの憂鬱）の Rust による再構築。
//!
//! - `model`  : キー・修飾・キーマップ・割付のデータ構造（OS 非依存）
//! - `engine` : キー入力を受けて出力を決める状態機械（OS 非依存）
//! - `platform`: Win32 との結線（`SendInput`・フック構造体の変換）
//! - `config` : `.mayu` の読み込み（字句解析・構文解析→ `model::Config`）
//! - `describe`: `&DescribeBindings` の書き出し（yamy の形）
//! - `notify` : フック DLL（`newmayu-hook`）の読み込みと、そこから届く通知の受信
//! - `window` : 窓を操作する `&関数`（`&WindowMove` など）の Win32 側
//! - `log`    : ログ（時刻付き。標準エラーか `--log` のファイル、とログダイアログ）
//! - `mouse`  : マウス操作をキーとして扱う（`def option mouse-event`）と、`&MouseHook` の移動の変換
//! - `touchpad`: タッチパッドに指が触れているかの検出（`T-` `TS-`。高精度タッチパッドを Raw Input で読む）
//! - `setting`: 設定の一覧（`yamy.ini`）
//! - `dialog` : ダイアログの共通部品（メモリに作るテンプレートと、大きさを変えたときのコントロールの動き）
//! - `setting_dialog`: 設定ダイアログ（一覧の追加・編集・削除・並べ替え）
//! - `log_dialog`: ログダイアログ（ログの表示・クリア・フォント・詳細）
//! - `version_dialog`: バージョン情報のダイアログ
//! - `ui`     : タスクトレイのアイコンとメニュー
//! - `investigate`: 調査用の `&関数`（`&WindowIdentify`・`&InvestigateCommand`）の Win32 側
//! - `vk2tchar`: 仮想キーコードの名前の表（トレイの「チェック」用）
//! - `investigate_dialog`: 調査ダイアログ（窓・スキャンコード・仮想キーを調べる）
//! - `keyboard`: キーの割り当ての窓（キーボードの絵と、キー入替・ショートカットの表。yamy と異なる）
//! - `keyedit`: 表のページと編集のダイアログ、ファイルへの書き込み（yamy と異なる）
//! - `keytable`: 表の中身と、編集の書き出し（OS 非依存。yamy と異なる）
//! - `srcedit`: `.mayu` の文字列を行単位で書き換える（OS 非依存。yamy と異なる）
//! - `recorder`: 押したキーの並びの記録（OS 非依存。yamy と異なる）
//! - `scanmap`: レジストリの Scancode Map の中身（OS 非依存。yamy と異なる）
//! - `keyview`: キーボードの絵に出す中身（キーごとの割り当て。OS 非依存）
//! - `layout` : キーボードの絵のデータ（キーの位置・大きさ・刻印。OS 非依存）
//! - `help`   : 案内の窓（`&HelpMessage` / `&HelpVariable`。yamy と異なる）
//! - `update` : 自動更新の判断（新しい版・添付ファイルの選び方、ハッシュ値の照合。OS 非依存。yamy に無い）
//! - `update_os`: 自動更新の Win32 側（GitHub のリリースの取得、SHA-256 の計算、自動の確認と通知。yamy に無い）
//! - `toast`  : Windows の通知（通知を出す・押されたボタンを受け取る。yamy に無い）

pub mod config;
pub mod describe;
mod dialog;
pub mod engine;
pub mod help;
pub mod investigate;
pub mod investigate_dialog;
pub mod keyboard;
pub mod keyedit;
pub mod keytable;
pub mod keyview;
pub mod layout;
pub mod log;
pub mod log_dialog;
pub mod model;
pub mod mouse;
pub mod notify;
pub mod platform;
pub mod recorder;
pub mod scanmap;
pub mod setting;
pub mod setting_dialog;
pub mod srcedit;
pub mod toast;
pub mod touchpad;
pub mod ui;
pub mod update;
pub mod update_os;
pub mod version_dialog;
pub mod vk2tchar;
pub mod window;
