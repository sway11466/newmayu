# リファクタリング

コードを読んで見つけた、動きを変えずに直せる箇所。各エントリは ゴール／背景／対応／該当 で記す。

## やる時期

yamy と見比べる場所に触るものは、yamy と同等の機能が揃ってからやる。触らないものはいつでもやれる。

- `parser.rs` とエンジンは yamy のソースと関数単位で対応させて書いてある。形を変えると見比べにくくなる。
- 残りの `&関数` が全部入ってからのほうが、どうまとめるのが正しいかが分かる。先にまとめると、後から入る関数が型に合わずにやり直しになりうる。
- 窓と `main` は yamy と見比べて書いた部分ではない。キーマップ名の読み取りは数行の重複を消すだけ。どちらも機能の比較には響かない。
- 窓の補助関数は、窓を足すたびに重複が増える。次に窓を足す前にやる価値がある。

## yamy と同等の機能が揃ってから

### `&関数` の読み取りを関数ごとに分ける

- ゴール：`&関数` を 1 つ足すときに読む・書く範囲が、その関数の分だけで済む。
- 背景：`load_actions_into` が、`&` の後の名前を `if fname.eq_ignore_ascii_case("…")` で順に比べる形で全部の関数を抱えている。引数を読む定型（`load_args` → `Args { … }` → `no_more`）も関数ごとに繰り返している。
- 対応：未定。
- 該当：`crates/newmayu/src/config/parser.rs` の `load_actions_into`。

### 関数名の一覧を 1 か所にする

- ゴール：OS 側で実行する `&関数` の名前を 1 か所に書けば、引数の数と組み立てが両方決まる。
- 背景：`load_func` は、引数の最大数を決める `match` と、`Func` を組み立てる `match` に同じ名前を書いている。片方だけに足すと `unreachable!` で落ちる。
- 対応：未定。
- 該当：`crates/newmayu/src/config/parser.rs` の `load_func`。

### エンジンの「押したときだけ本体へ渡す」をまとめる

- ゴール：押したときに本体へ渡すだけの動作を足すとき、渡すものだけを書けば済む。
- 背景：`generate_action_events` に `if edge == Edge::Down { os.output(…) }` の形が並んでいる（`Func`、`HelpMessage`、`ShellExecute`、`MayuDialog`、`LogClear`、`InvestigateCommand`、`LoadSetting`、`DescribeBindings`、`HelpVariable`）。
- 対応：未定。
- 該当：`crates/newmayu/src/engine.rs` の `generate_action_events`。

### フック DLL の名前の写しと `Header` の作り方をまとめる

- ゴール：名前を `[u16; 64]` に写す決まりと、送り手（`thread_id` と `hwnd`）を `Header` に詰める決まりが、それぞれ 1 か所にある。
- 背景：名前を NUL 終端の `[u16; 64]` に写す処理が `command_message`、`open_sync_share`、`open_mailslot`、`read_ime_string` にある。`Header` の `thread_id` と `hwnd` の詰め方も、`notify_show`、`notify_name`、`notify_ime`、`check_sync`、`notify_command` で同じ。どちらも同じ決まりなので、片方だけ直すと本体との受け渡しが食い違う。どれも yamy の hook.cpp と対応させて書いた関数の中にある。
- 対象外：バッファへの書き込みは `write_lock`・`write_focus`・`write_command` と中身ごとに違う。「種類と中身だけ書けば済む」形まで汎用化はしない。
- 対応：未定。
- 該当：`crates/hook/src/lib.rs`。

### キー名の引き方（別名が勝つ）を 1 か所にする

- ゴール：名前からキーを引く決まり（別名をキー名より先に見る）が 1 か所にあり、`.mayu` の読み込みとキーの割り当ての画面が同じ決まりで引く。
- 背景：`key_by_name` は別名を先に引き、`finish` は `Config::names` を作るときに、別名と同じキー名を外している（bug-3 の修正で入った）。同じ決まりを 2 か所に書いているので、片方だけ直すと、画面で打ったキー名（`Config::key_by_name`）と `.mayu` の同じ名前が別のキーを指す。`parser.rs` の中の yamy と対応させた関数なので、この時期にする。
- 対応：未定。
- 該当：`crates/newmayu/src/config/parser.rs` の `key_by_name`・`finish`、`crates/newmayu/src/model.rs` の `Config::key_by_name`。

## いつでも

### 窓の補助関数をまとめる

- ゴール：窓を 1 つ足すときに、DPI の換算・文字列の変換・マウスの座標・フォントの作成と破棄・窓に結び付ける状態を書き写さずに済む。
- 背景：`scale`、`wide`、`point_of`、`track_leave` が案内の窓とキーボードの絵の窓で同じ中身。`Fonts` もフォント名と大きさのほかは同じ。`send` はキーボードの絵の窓・ログダイアログ・キーの割り当ての表・調査ダイアログ・バージョン情報の画面で同じ。チェックボックスの状態を読む・変えるメッセージの番号（`BM_GETCHECK`・`BM_SETCHECK`）も、キーボードの絵の窓・キーの割り当ての表・バージョン情報の画面がそれぞれ定数で持っている。部品を出す・隠す処理も、バージョン情報の画面（`show_item`）とキーボードの絵の窓にある。窓に状態を結び付ける処理（`GWLP_USERDATA` に `Box` のポインタを置く）は `dialog.rs` にあるが、案内の窓とトレイは自分で書いている。リストビューの列・行・欄の文字列・選ばれている行を、`LVITEMW` / `LVCOLUMNW` の詰め方を書かずに呼べる薄い関数もここに含める（設定ダイアログとキーの割り当ての表が、それぞれ自分で詰めている）。
- 対象外：設定ダイアログ（yamy の dlgsetting の写し）とキーの割り当ての表（newmayu 独自の画面）は目的が別なので、共通の表の型は作らない。
- 対応：未定。
- 該当：`crates/newmayu/src/help.rs`、`keyboard.rs`、`log_dialog.rs`、`investigate_dialog.rs`、`version_dialog.rs`、`ui.rs`、`dialog.rs`、`setting_dialog.rs` の `Setting`、`keyedit.rs` の `init_list`・`fill`・`selected`。

### `main` を段ごとに分ける

- ゴール：起動の各段（引数、ログ、設定の読み込み、通知の受け口、エンジン、フック、トレイ、後始末）とトレイのメニューの処理を、それぞれ別に読める。
- 背景：`main` が起動から終了までとトレイのメニューの処理を 1 つの関数で持っている。`Ini::beside_exe()` で `yamy.ini` を開き、失敗をログに出す形も `main.rs` の中で繰り返している。
- 対応：未定。
- 該当：`crates/newmayu/src/main.rs` の `main`、`load_setting`。

### `&Prefix` と `&Keymap` のキーマップ名の読み取りをまとめる

- ゴール：キーマップ名の引数を読む処理が 1 つになっている。
- 背景：`load_prefix` の前半（`(` とキーマップ名を読み、定義済みか調べる）は `load_keymap_arg` と同じ。`load_keymap_arg` の上には `load_func` の説明コメントが残っている。
- 対応：未定。
- 該当：`crates/newmayu/src/config/parser.rs` の `load_prefix`、`load_keymap_arg`。

### 隠したまま作るダイアログの窓の持ち方をまとめる

- ゴール：起動時に作って隠しておくダイアログを 1 つ足すとき、窓の持ち方を書き写さずに済む。
- 背景：ログ・調査・バージョン情報のダイアログが、窓を置く `static` の `AtomicIsize`、それを読む `dlg`、`hwnd`、`destroy` を同じ形で持っている。
- 対象外：`show` と `post_show` は、yamy の各ダイアログの出し方に合わせたもので、目的が別。調査ダイアログの `show` はすでに違う形になっている。まとめない。
- 優先度：低い。まとめるのは数行の小さな型だけなので、ほかの窓の作業のついでで足りる。
- 対応：未定。
- 該当：`crates/newmayu/src/log_dialog.rs`、`investigate_dialog.rs`、`version_dialog.rs`。

### 改名した古いフック DLL の名前の決まりを 1 か所にする

- ゴール：改名した古いフック DLL の名前（`newmayu_hook.dll.<数字>.old`）を作る決まりと、その名前かどうかを見分ける決まりが 1 か所にあり、インストーラーの中で動く処理と本体が同じものを使う。
- 背景：インストーラーの中で動く処理（`crates/setup`）が改名した DLL は、本体が後の起動で `update::is_leftover` に合うものだけを消す。名前の書式と DLL の名前は、`crates/setup/src/lib.rs`（`DLL`・`rename_dll`・`renamed_stamp`）と本体（`update.rs` の `leftover_name`・`is_leftover`・`placement`、`notify.rs` の `DLL_FILE`）がそれぞれ自分で持っている。両方を突き合わせるテストは無いので、片方だけ書式を変えると、テストは通ったまま、インストール先に `.old` が残り続ける。見分け方もすでに少し違う（`is_leftover` は小文字にして数字だけを許し、`renamed_stamp` は大文字と小文字を区別して `u64` に読めるかで見る）。数字の作り方（UNIX 秒）も `update_os.rs` の `stamp` と `crates/setup/src/lib.rs` にある。
- 対象外：`crates/ipc` は通知の形のクレートなので、ここには置かない。`installer/main.wxs` の `newmayu_hook.dll` は入れるファイルの名前で、別の用途。
- 対応：未定。
- 該当：`crates/setup/src/lib.rs`、`crates/newmayu/src/update.rs`、`update_os.rs` の `stamp`、`notify.rs` の `DLL_FILE`。

### `module_path` をログダイアログへ移す

- ゴール：自分の exe のパスを返す関数が、それを使うログダイアログにある。
- 背景：`version_dialog.rs` の `module_path` は、バージョン情報の画面が exe のパスを出さなくなってから、ログの見出し（`log_dialog.rs`）だけが使っている。バージョン情報の画面のモジュールに、ログのためだけの関数と `GetModuleFileNameW` の import が残っている。関数のコメントも「ログの見出しもこれを使う」のまま。
- 対応：未定。
- 該当：`crates/newmayu/src/version_dialog.rs` の `module_path`、`log_dialog.rs`。

### `keyedit.rs` を役割ごとに分ける

- ゴール：表・ファイルへの書き込み・レジストリ・キーの記録・ダイアログを、それぞれ別のファイルで読める。
- 背景：`keyedit.rs` が、表のリストビュー、`.mayu` の書き込みと元に戻す処理、Scancode Map の読み書き、フックから受けたキーの記録、編集のダイアログ、キーとアプリの一覧から選ぶダイアログを持っている。変わる理由がそれぞれ別なので、分けて読めるようにする。あわせて、`form_proc` の `WM_CAPTURE` が `captured` と同じ読み取りを書き直している点は、同じ知識の重複なので 1 つにする。
- 対象外：キーとアプリの一覧から選ぶ 2 つのダイアログは、何も選ばれていないときの動きが違う（キーは先頭を選び、アプリは何も返さない）。目的が別なので、まとめない。
- 対応：未定。
- 該当：`crates/newmayu/src/keyedit.rs`。