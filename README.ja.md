# WinRust Dock · 正式版 v1.2.1

Win キーを単独で押すと、画面中央に WinRust のスタートメニューが開きます。アプリ名を入力して検索し、右クリックでピン留めを切り替えます。F5 で一覧を更新できます。Dock とメニューは明るいすりガラス調のテーマに統一されました。Win+S は Windows の検索を開きます。

**1.2.6 リリース候補版**　色の濃さが最大でも、Dock 中央ではリアルタイムのぼかしで約 86%、ぼかしのない省負荷モードで約 88% の背景色が透けて見えます。ぼかし領域外に入力候補が表示されても、背景を再構成しません。自動設定では Windows 10 で省負荷モードを使い、Windows 11 でリアルタイムのぼかしを優先します。Windows の透明効果はオフのままで使えます。

**Win+D**　操作後もウィンドウに変化がない場合に限り、デスクトップの表示を 1 回だけ再試行します。Windows 11 では既定で有効です。Windows 10 では設定で有効にできます。バックグラウンドで Win+D を検出し、入力内容は記録しません。

Windows 10 / 11 · x64

**パフォーマンス**　Dock 設定の「パフォーマンス」で CPU・GPU の使用率、温度、消費電力、メモリ使用率と使用量、バッテリーの放電電力から選べます。更新間隔は 1、2、5 秒です。数値をクリックすると直近 1 分のグラフが開きます。GPU 欄で表示する GPU を変更できます。取得できない値は「—」で表示します。CPU、GPU、バッテリーの電力は合算できません。CPU センサーは署名済み HAWK ドライバーを読み込むために管理者の承認を求める場合があります。GPU の電力表示には対応する NVIDIA または AMD のドライバーが必要です。

Windows のデスクトップとエクスプローラーをそのまま使える独立した Dock です。起動中は Windows タスクバーを隠し、終了時に戻します。「位置とサイズ」で両方を表示できます。インストーラーは旧版 Dock を削除してログイン時の起動を設定します。ポータブル版は自動起動を変更しません。

Dock の空白部分を右クリックし、「Windows タスクバーに戻して終了」を選ぶと、次回サインイン時の自動起動も解除されます。スタートと検索を開くときも既定では Dock を表示します。

[インストーラー](https://github.com/Oscar9527/WinRust/releases/latest/download/WinRust-Dock-Setup.exe) · [ポータブル版](https://github.com/Oscar9527/WinRust/releases/latest/download/topbar.exe) · [SHA-256](https://github.com/Oscar9527/WinRust/releases/latest/download/SHA256SUMS.txt)

[简体中文 / English](README.md) · [Lemxy/WinRust](https://github.com/Lemxy/WinRust) · [MIT](LICENSE-MIT) / [Apache-2.0](LICENSE-APACHE)
