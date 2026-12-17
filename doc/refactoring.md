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

### フック DLL の通知の組み立てをまとめる

- ゴール：フック DLL から本体への通知を 1 種類足すとき、種類と中身だけを書けば済む。
- 背景：`Header` を組み立て（`thread_id` と `hwnd` の詰め方は同じ）、バッファに書いて `send` する形が、`notify_show`、`notify_name`、`notify_ime`、`check_sync`、`notify_command` に並んでいる。名前を NUL 終端の `[u16; 64]` に写す処理も `command_message`、`open_sync_share`、`open_mailslot` で同じ。どれも yamy の hook.cpp と対応させて書いた関数の中にある。
- 対応：未定。
- 該当：`crates/hook/src/lib.rs`。

## いつでも

### 窓の補助関数をまとめる

- ゴール：窓を 1 つ足すときに、DPI の換算・文字列の変換・マウスの座標・フォントの作成と破棄・窓に結び付ける状態を書き写さずに済む。
- 背景：`scale`、`wide`、`point_of`、`track_leave` が案内の窓とキーボードの絵の窓で同じ中身。`Fonts` もフォント名と大きさのほかは同じ。`send` はキーボードの絵の窓とログダイアログで同じ。窓に状態を結び付ける処理（`GWLP_USERDATA` に `Box` のポインタを置く）は `dialog.rs` にあるが、案内の窓とトレイは自分で書いている。
- 対応：未定。
- 該当：`crates/newmayu/src/help.rs`、`keyboard.rs`、`log_dialog.rs`、`ui.rs`、`dialog.rs`。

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

### キーボードのフックで入力の取り出しを 1 回にする

- ゴール：`hook_proc` が、入力を 1 回取り出してから、記録・スキャンコードの調査・エンジンのどこへ渡すかを選ぶ形になっている。
- 背景：`lparam` を `KBDLLHOOKSTRUCT` として読み、`TEST_MARK` を見て `platform::input_from_hook` を呼ぶ同じ処理が、渡す先ごとに並んでいる。渡す先の条件（一時停止中か、設定を読めているか、調査中か）が離れていて、どれが優先かを追いにくい。
- 対応：未定。
- 該当：`crates/newmayu/src/main.rs` の `hook_proc`。

### 読み込んだ設定の反映を 1 か所にする

- ゴール：設定を読んだ後に知らせる先を 1 つ足すとき、起動時と再読込の両方に書かずに済む。
- 背景：`keyboard::set_config`、`mouse::configure`、`touchpad::configure`、`LOADED` の書き換えが `main` と `reload` の両方にある。`load_config` の戻り値は設定・パス・設定に書いてあるパスか・シンボルの組で、呼ぶ側がばらして `keyboard::set_config` に渡し直している。
- 対応：未定。
- 該当：`crates/newmayu/src/main.rs` の `main`、`reload`、`load_config`。

### 隠したまま作るダイアログの出し入れをまとめる

- ゴール：起動時に作って隠しておくダイアログを 1 つ足すとき、窓の持ち方と出し入れを書き写さずに済む。
- 背景：ログ・調査・バージョン情報のダイアログが、窓を置く `static` の `AtomicIsize`、それを読む `dlg`、`hwnd`、`destroy` を同じ形で持っている。`show` はログとバージョン情報で同じ、`post_show` はログと調査でメッセージの番号だけが違う。
- 対応：未定。
- 該当：`crates/newmayu/src/log_dialog.rs`、`investigate_dialog.rs`、`version_dialog.rs`。

### 版の表記と exe のパスを 1 か所にする

- ゴール：版の書き方を変えるとき、直す場所が 1 つで済む。
- 背景：`(DEBUG)` を付けるかどうかと `(UNICODE)` を付けた版の文字列を、ログの見出しとバージョン情報が別々に作っている。自分の exe のパスを返す `module_path` も両方に同じものがある。
- 対応：未定。
- 該当：`crates/newmayu/src/log_dialog.rs` の `banner`、`module_path`、`version_dialog.rs` の `version`、`module_path`。

### リストビューの操作をまとめる

- ゴール：リストビューの列・行・選択の読み書きを、構造体の詰め方を書かずに呼べる。
- 背景：列を足す、行を足す、欄の文字列を書く、選ばれている行を返す処理が、設定ダイアログとキーの割り当ての表に別々にある。どちらも NUL 終端の文字列を作って `LVITEMW` / `LVCOLUMNW` に詰め、ポインタを渡す。
- 対応：未定。
- 該当：`crates/newmayu/src/setting_dialog.rs` の `Setting`、`keyedit.rs` の `init_list`、`fill`、`selected`。

### `keyedit.rs` を役割ごとに分ける

- ゴール：表・ファイルへの書き込み・レジストリ・キーの記録・ダイアログを、それぞれ別のファイルで読める。
- 背景：`keyedit.rs` が、表のリストビュー、`.mayu` の書き込みと元に戻す処理、Scancode Map の読み書き、フックから受けたキーの記録、編集のダイアログ、キーとアプリの一覧から選ぶダイアログを持っている。一覧から選ぶ 2 つのダイアログは、状態の結び付け・決定・取り消しの処理が同じ形。`form_proc` の `WM_CAPTURE` は `captured` と同じ読み取りを書き直している。
- 対応：未定。
- 該当：`crates/newmayu/src/keyedit.rs`。

### キーの割り当ての書き換えで重複した確認をまとめる

- ゴール：「そのキーは割り当て済みか」「そのキーマップ名は使われているか」の判断が、それぞれ 1 か所にある。
- 背景：自分の行に同じキーがあるかを調べる条件が `rekey` と `add` に、キーマップ名が使われているかが `add_into` と `add_app` にある。行の右辺とコメントを続けて書き換える処理も `update` と `rekey` で同じ。片方だけ直すと、追加と編集で判断がずれる。
- 対応：未定。
- 該当：`crates/newmayu/src/keytable.rs` の `update`、`rekey`、`add`、`add_into`、`add_app`。

### 使われていない `Edge::is_down` を消す

- ゴール：どこからも呼ばれない関数が残っていない。
- 背景：`pub` なので、使われていなくてもコンパイラは知らせない。
- 対応：未定。
- 該当：`crates/newmayu/src/model.rs` の `Edge::is_down`。
