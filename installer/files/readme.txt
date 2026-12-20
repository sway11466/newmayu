newmayu

キーカスタマイズソフト「窓使いの憂鬱（mayu）」と「YAMY」を Rust で作り直したものです。
mayu / yamy の設定ファイル（.mayu）をそのまま使えます。


1. 入っているもの

  newmayu.exe       本体
  newmayu_hook.dll  フック DLL（各アプリの IME・フォーカスの変化を本体へ知らせる）
  yamy.ini.example  設定の一覧（yamy.ini）の元。起動したときに yamy.ini が無ければ、
                    これを写して作る
  *.mayu            yamy に同梱されていた設定ファイル
  workaround.reg    yamy に同梱されていた、NLS キーを別のキーに置き換えるレジストリ
  help.html         説明書（トレイのメニューの「ヘルプ」で開く）
  LICENSE           ライセンス


2. 使い方

  起動するとタスクトレイに常駐します。トレイのアイコンのメニューから、
  再読込・設定の切り替え・設定・一時停止・ログ・終了ができます。

  設定の一覧（yamy.ini）と .mayu は、newmayu.exe と同じフォルダから読みます。
  自分の .mayu を使うときは、このフォルダにコピーしてください。


3. yamy との違い

  32 ビットのアプリには、フック DLL が入りません。
  そのアプリでは、IME の状態とフォーカスの変化が取れません。


4. ライセンス

  修正 BSD ライセンスです。LICENSE を見てください。
