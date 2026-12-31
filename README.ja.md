# WinRust Dock · 正式版 v1.0.22 · 候補版 v1.2.0

Win キーを単独で押すと、画面中央に WinRust のスタートメニューが開きます。アプリ名を入力して検索し、右クリックでピン留めを切り替えます。F5 で一覧を更新できます。Dock とメニューは明るいすりガラス調のテーマに統一されました。Win+S は Windows の検索を開きます。

**Win+D（1.2.0 候補版）**　操作後もウィンドウに変化がない場合に限り、デスクトップの表示を 1 回だけ再試行します。Windows 11 では既定で有効です。Windows 10 では設定で有効にできます。バックグラウンドで Win+D を検出し、入力内容は記録しません。

Windows 10 / 11 · x64

**パフォーマンス**　メインの Dock に CPU・GPU の使用率と温度、メモリ使用率を 2 秒ごとに表示します。数値をクリックすると直近 1 分の履歴が開き、GPU 行からカードを切り替えられます。右クリックで監視を終了し、タスクバーのボタン設定から再有効化できます。温度を取得できない場合は「—」を表示します。CPU 温度の測定は自動で開始します。「センサー情報」で停止や再試行ができます。個別の CPU・メモリウィジェットは削除しました。別途監視ソフトを用意する必要はありません。署名済み HAWK ドライバーを読み込むため、測定用プロセスのみ管理者権限が必要です。監視をオフにするか Dock を終了すると停止します。

Windows のデスクトップとエクスプローラーをそのまま使える独立した Dock です。起動中は Windows タスクバーを隠し、終了時に戻します。「位置とサイズ」で両方を表示できます。インストーラーは旧版 Dock を削除してログイン時の起動を設定します。ポータブル版は自動起動を変更しません。

Dock の空白部分を右クリックし、「Windows タスクバーに戻して終了」を選ぶと、次回サインイン時の自動起動も解除されます。スタートと検索を開くときも既定では Dock を表示します。

[インストーラー](https://github.com/Oscar9527/WinRust/releases/latest/download/WinRust-Dock-Setup.exe) · [ポータブル版](https://github.com/Oscar9527/WinRust/releases/latest/download/topbar.exe) · [SHA-256](https://github.com/Oscar9527/WinRust/releases/latest/download/SHA256SUMS.txt)

[简体中文 / English](README.md) · [Lemxy/WinRust](https://github.com/Lemxy/WinRust) · [MIT](LICENSE-MIT) / [Apache-2.0](LICENSE-APACHE)
