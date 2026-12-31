<p align="center"><img src="assets/logo.svg" width="88" alt=""></p>

# WinRust Dock

**Windows 10 / 11 · x64 · 正式版 v1.0.22 · 候选版 v1.0.25**　[简体中文](README.zh.md) · [English](#english) · [日本語](README.ja.md) · [Português](README.pt-BR.md) · [Русский](README.ru.md)

一个用 Rust 编写的独立 Dock。启动常用应用、切换窗口、拖动排列图标。横向玻璃 Dock 在 Windows 10 默认使用轻量半透明背景，在 Windows 11 默认使用实时模糊。桌面和文件管理器继续由 Windows 管理。

[**下载安装版**](https://github.com/Oscar9527/WinRust/releases/latest/download/WinRust-Dock-Setup.exe)　·　[便携版](https://github.com/Oscar9527/WinRust/releases/latest/download/topbar.exe)　·　[SHA-256](https://github.com/Oscar9527/WinRust/releases/latest/download/SHA256SUMS.txt)　·　[发布说明](CHANGELOG.md)

## 安装和使用

1. 普通安装或从旧版升级，双击 `WinRust-Dock-Setup.exe`。确认后安装到 `%LOCALAPPDATA%\WinRust\PureDock`，启动 Dock 并设置登录启动。桌面和开始菜单的应用列表都会添加 **WinRust Dock** 快捷方式。退出后可双击桌面图标，或按 **Win + R** 输入 `%LOCALAPPDATA%\WinRust\PureDock\topbar.exe` 重新打开。卸载旧版时需要管理员确认。交互安装会请求当前账户的旧版便携 Dock 退出，保留便携文件。任务栏设置窗口标题显示正在运行的版本。
2. 默认只显示 Dock。右键 Dock 空白处，打开 **任务栏设置 → 位置与大小 → 同时显示 Windows 任务栏** 即可让两条栏共存。右键 Dock 空白处或设置齿轮，选择 **恢复 Windows 任务栏并退出**，会同时取消当前账户由安装器设置的 Dock 登录启动。只选 **退出 Dock** 则保留登录启动。
3. 点击语言栏左侧的箭头，打开 Dock 自己的托盘面板。浅色背景上的白色图标和深色背景上的暗色图标会自动加上圆角衬底。悬停查看名称，按应用习惯单击、双击或右键操作图标，按 Esc 收起。有效缓存会直接显示。图标陆续返回时分批刷新，空结果最多自动补试一次，整轮等待预算为 2 秒。仍然为空时，可直接点击面板重试。未响应重新注册的应用可能缺席，面板也可能包含 Windows 原先固定的图标。
4. 单按 Win 打开 Windows 原生开始菜单，再按一次收起。右键 Dock 空白处进入 **任务栏设置 → 任务栏按钮**，可选择是否显示 Windows 按钮。「菜单位置」可选「屏幕居中」（默认）或「系统默认」。打开或关闭菜单时 Dock 高度和图标大小不变。居中模式下，移动鼠标不再取消居中。即使键盘焦点在 Windows 搜索进程，Dock 也会单独查找可见的开始菜单，打开后复核位置。如果 Windows 又把菜单放回底部，Dock 会再调整一次。空间紧张时菜单会适当上移。若系统仍让面板贴近底栏，Dock 会在可见空间内调整图标抬升和放大幅度。按下鼠标、滚动或打字都会取消后续调整。动画和阴影由 Windows 控制。切换到搜索时，Dock 会取消待执行的居中和悬停预览，暂缓更改工作区。打开开始菜单和搜索时默认保留 Dock。需要临时显示系统任务栏时，在 **位置与大小** 中开启 **打开开始菜单或搜索时切换到 Windows 任务栏**。此选项与同时显示两条栏互斥。Dock 不拦截 Win 键或组合快捷键。
5. 横向玻璃 Dock 背景在 **任务栏设置 → 任务栏按钮** 中切换。自动模式在 Windows 10 使用轻量半透明背景，在 Windows 11 保留实时模糊。轻量模式保留图标放大，不创建模糊窗口，也不在后台抓取窗口画面。若背景发灰或圆弧有锯齿，可选 **兼容模糊**。该模式在本机采集并模糊背景，可能增加资源占用。
6. 只想试用时，先退出已有 Dock，再运行 `topbar.exe`。便携版不会清理旧安装或添加启动项。两种方式选一种即可。

安装包与便携版均未签名。下载后可用 PowerShell 运行 `Get-FileHash .\WinRust-Dock-Setup.exe`，与发布页的校验值比对。

## Win+D 显示桌面（1.0.25 候选版）

Windows 11 默认开启 **任务栏设置 → 窗口与通知 → Win+D 无响应时重试一次**，Windows 10 可手动开启。Windows 仍然直接处理快捷键。松开 Win 和 D 后约半秒，如果前台和可见应用窗口均未变化，Dock 才补发一次 Win+D。如果开始菜单或搜索仍停在前台，Dock 会先尝试将其收起，再直接请求系统显示桌面。两种方式只会执行其中一种。正常显示桌面后，再按一次 Win+D 仍由 Windows 恢复窗口。

启用时会在后台识别 Win+D，不拦截按键，不记录输入内容。继续操作、切换窗口、进入全屏应用或 Explorer 未响应时会跳过补试。关闭选项即可停止后台识别。也可右键 Dock 空白处选择 **显示桌面**。

## 性能监视器

默认在主屏 Dock 的托盘和语言栏之间显示 CPU、GPU 的占用率和温度，以及内存占用率。每 2 秒刷新，空间不足时精简列数。**单击读数**查看最近一分钟的趋势、设备名称和内存用量。点击 GPU 区域可在多张显卡间切换，底栏同步显示所选显卡。选择「固定」可在切换应用时保留详情。

- 再次单击读数、按 Esc 或点击 × 可收起详情，底栏继续更新。右键读数，选择 **关闭性能监视器** 可移除读数并停止监视器采样。在 **任务栏设置 → 任务栏按钮 → 性能监视器** 中可重新开启。原有的 CPU、内存小组件及其单独采样已移除。
- **CPU 测温默认随性能监视器启动**。已有有效读数时直接使用。主屏 Dock 可见后会等待现有温度源返回。若没有读数或等待满 8 秒仍未响应，Dock 会在常规采样时请求管理员授权，仅由内置的 WinRust.CpuSensor.exe 按需加载签名的 HAWK 驱动。无需另装监控软件或证书。Dock 和测温程序本身未签名。每次运行可能需要确认一次，取消后不会在本次运行中自动重复请求。
- 可在 **任务栏设置 → 任务栏按钮 → 自动监测 CPU 温度** 中关闭自动启动，或在 **底栏读数 → 温度说明** 中停止或重新启用。停止内置测温的选择会保存。关闭性能监视器或退出 Dock 会结束测温进程。
- CPU 占用率与温度分别采集。已运行的 Core Temp、Libre Hardware Monitor、Open Hardware Monitor 仍可提供温度。读不到 CPU 温度时，点 **温度说明** 查看授权、驱动打开失败或无传感器读数的状态。GPU 占用率取该显卡最繁忙的引擎，温度取自显卡驱动，部分机型不提供。
- 底栏与详情共用一组采样。两者都隐藏时暂停采样。

## 自动隐藏与最大化

在 **任务栏设置 → 位置与大小 → 自动隐藏任务栏** 中选择 **窗口遮挡时** 或 **始终自动隐藏**，并关闭 **同时显示 Windows 任务栏**。最大化窗口可以使用原生任务栏腾出的空间。将指针移到屏幕边缘时，Dock 浮在窗口上方。关掉自动隐藏、选择双栏或退出 Dock 会恢复原有占位。其他桌面工具栏预留的区域不变。

## Windows 11 开始菜单和搜索

若按 Win 后菜单仍挡住 Dock，先检查 **任务栏设置 → 任务栏按钮 → 菜单位置 → 屏幕居中**，再查看 `%LOCALAPPDATA%\WinRust\Dock-click.log`。看到 `shell-start-via-search-host` 表示已找到接收键盘输入的进程背后的开始菜单，`shell-position-verified` 表示已核对菜单位置。仅有 `shell-search-host-foreground` 无法确认显示的是开始菜单还是搜索。真正的搜索面板由 Windows 定位。

如果按 Win 后点顶部的「搜索应用、设置和文档」立刻关闭，请使用 **1.0.18 或更高版本的安装包**。部分旧版 WinRust 安装过独立的 rust-search，它会拦截 Windows 搜索，退出 Dock 后仍可能生效。

安装器仅在旧版安装记录和当前拦截设置匹配时提供恢复选项。允许管理员请求后，选择 **是** 可解除拦截，按旧记录恢复被禁用的 Windows Search 服务，并请求本次登录中的旧搜索启动器退出。保留旧索引和原有登录启动配置。便携版及无人值守安装不执行此修复。

若未出现恢复提示或问题依旧，可运行[只读搜索检测工具](https://github.com/Oscar9527/WinRust/releases/download/v1.0.22/WinRust-SearchCheck.exe)，在 40 秒内重复上述点击。工具只读取本机状态，在桌面生成简短报告，不收集搜索词，不上传。也可参阅 [微软的 Windows 搜索故障排除指南](https://learn.microsoft.com/zh-cn/troubleshoot/windows-client/shell-experience/fix-problems-in-windows-search)。

## 窗口切换排查

单击后台应用时，Dock 通过 Windows 的鼠标激活流程切换前台。如果应用没有响应系统还原命令，Dock 会在确认没有新操作后尝试另一种还原方式。如果点击正在运行的应用后窗口仍在后台，可按 Win + R 输入 %LOCALAPPDATA%\WinRust 打开目录，查看 Dock-click.log 的最后几行。这个小文件只在本机记录点击阶段和切换结果，不含应用名称、窗口标题或输入内容。置顶窗口完全遮挡应用时，Dock 会显示短提示。

## 升级与移除

安装版会卸载标准路径下的旧版 topbar 和 reshell，移除相应任务、启动项和未修改的旧版 PowerShell 配置块。保留个人设置和其他组件。识别不到原生任务栏时不会强制结束旧进程。如果提示重启，请先保存工作再重启。第三方桌面整理软件的兼容性取决于实际环境。

移除安装版时先退出 Dock，再在 PowerShell 中运行以下命令。它们只移除当前用户的启动项和程序，保留偏好设置。再从桌面和开始菜单移除指向该安装目录的 WinRust Dock 快捷方式。

```powershell
Remove-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name WinRustPureDock -ErrorAction SilentlyContinue
Remove-Item -LiteralPath "$env:LOCALAPPDATA\WinRust\PureDock\topbar.exe"
```

便携版退出后直接删除下载的程序。异常退出后如需手动恢复任务栏，确认 Dock 已退出，再运行 `topbar.exe --restore`。

## English

**Win+D (1.0.25 candidate).** Windows handles the shortcut first. If the foreground and open application windows stay unchanged for about half a second, the Dock can ask Explorer to show the desktop once. Change **Bar settings → Windows and notifications → Retry Win+D if nothing changes** to enable or disable background shortcut detection. It defaults to on for Windows 11 and off for Windows 10. It neither blocks keys nor records typed text. Right-click an empty part of the Dock for **Show desktop**.

**Performance monitor.** The primary Dock shows CPU and GPU load, available temperatures and RAM usage every two seconds. Click the readings for one minute of history. Click the GPU row to switch adapters. Right-click the readings to turn monitoring off. Re-enable it in **Bar settings → Buttons on the bar → Performance**. A dash means the reading is pending or unavailable. CPU temperature starts automatically with the monitor. When an existing provider has no reading, the bundled Intel/AMD reader requests elevation to load the signed HAWK driver. The reader itself is unsigned. No additional app or certificate is required. Use **Sensor info** to check errors, retry or turn off automatic readings. The standalone CPU and RAM widgets have been removed. Some CPUs and driver policies may prevent readings. GPU temperature depends on the driver.

WinRust Dock is a standalone Windows application launcher and window switcher. Explorer continues to manage the desktop and files. While the Dock runs, it hides the Windows taskbar by default. Enable **Bar settings → Position and size → Show Windows taskbar** to keep both visible. Right-click an empty spot or the settings gear and choose **Restore Windows taskbar and quit** to cancel sign-in startup for the installed Dock. **Close the bar** only ends the current session.

With the Windows taskbar hidden, either auto-hide mode lets maximized apps use the space previously reserved for the taskbar. Revealing the Dock leaves the window size unchanged. Low-contrast notification icons get a contrasting background.

The horizontal glass Dock defaults to a lightweight translucent background on Windows 10 and live blur on Windows 11. Select **Compatible** for software blur if the system effect looks grey or has jagged edges. Software blur may use more CPU.

Press Win to open Windows Start. Moving the pointer keeps Start centered. A click or keystroke cancels pending positioning. During the switch to Search, the Dock defers work-area changes and suppresses previews. The Dock stays visible at its configured size by default. The Dock identifies the visible Start surface even when SearchHost has keyboard focus. It leaves the actual Search window in place. It checks the menu position after opening and can correct it once if Windows moved it back. On short screens, Start moves up to leave room for magnified icons. If the panel still sits close to the Dock, the available space limits icon lift and zoom. Clicking, scrolling or typing cancels pending adjustments. A temporary switch to the Windows taskbar for Start and Search is available under **Position and size**. Enable the optional Windows button under **Bar settings → Buttons on the bar**. Windows handles the Win key and its shortcuts directly.

[Setup](https://github.com/Oscar9527/WinRust/releases/latest/download/WinRust-Dock-Setup.exe) installs per user, adds WinRust Dock shortcuts on the desktop and in Start, enables sign-in startup and removes the standard legacy Dock installation. Approve elevation for legacy cleanup. If an older WinRust search plugin is still blocking Windows Search, interactive setup offers to undo the verified block and restore the recorded service mode. [Portable](https://github.com/Oscar9527/WinRust/releases/latest/download/topbar.exe) leaves startup entries alone. Both downloads are unsigned. Check the [hashes](https://github.com/Oscar9527/WinRust/releases/latest/download/SHA256SUMS.txt) before running.

## 开发 / Development

Windows x64 · Rust stable MSVC · Visual Studio C++ Build Tools · Windows SDK · .NET Framework 4.7.2+ · .NET SDK 10 (build only)

```powershell
cargo test --locked --workspace
.\scripts\build-pure-dock.ps1
```

输出目录为 `target\dist`。单独运行 `cargo build` 只生成不含内置测温模块的开发版。打包脚本会从 NuGet 按锁文件还原依赖并验证驱动签名。详见[测温模块许可](tools/cpu-sensor/NOTICE.txt)。参见 [架构与验证](docs/ARCHITECTURE.md) 和 [项目范围](docs/FORK_CHANGES.md)。

Based on [Lemxy/WinRust](https://github.com/Lemxy/WinRust). Thanks to the [upstream contributors](CONTRIBUTORS.md). Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
