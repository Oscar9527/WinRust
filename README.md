<p align="center"><img src="assets/logo.svg" width="88" alt=""></p>

# WinRust Dock

**Windows 10 / 11 · x64 · 正式版 v1.0.22 · 候选版 v1.2.0**　[简体中文](README.zh.md) · [English](#english) · [日本語](README.ja.md) · [Português](README.pt-BR.md) · [Русский](README.ru.md)

WinRust Dock 1.2.0 候选版提供独立的开始菜单、应用搜索和窗口切换。菜单、Dock 和弹出面板统一使用浅色毛玻璃。桌面和文件管理器继续由 Windows 管理。下方下载链接指向 GitHub 正式版。

[**下载安装版**](https://github.com/Oscar9527/WinRust/releases/latest/download/WinRust-Dock-Setup.exe)　·　[便携版](https://github.com/Oscar9527/WinRust/releases/latest/download/topbar.exe)　·　[SHA-256](https://github.com/Oscar9527/WinRust/releases/latest/download/SHA256SUMS.txt)　·　[发布说明](CHANGELOG.md)

## 安装和使用

1. 普通安装或从旧版升级，双击 `WinRust-Dock-Setup.exe`。确认后安装到 `%LOCALAPPDATA%\WinRust\PureDock`，启动 Dock 并设置登录启动。桌面和开始菜单的应用列表都会添加 **WinRust Dock** 快捷方式。退出后可双击桌面图标，或按 **Win + R** 输入 `%LOCALAPPDATA%\WinRust\PureDock\topbar.exe` 重新打开。卸载旧版时需要管理员确认。交互安装会请求当前账户的旧版便携 Dock 退出，保留便携文件。Dock 设置窗口标题显示正在运行的版本。
2. 默认只显示 Dock。右键 Dock 空白处，打开 **Dock 设置 → 位置与大小 → 同时显示 Windows 任务栏** 即可让两条栏共存。右键 Dock 空白处或设置齿轮，选择 **恢复 Windows 任务栏并退出**，会同时取消当前账户由安装器设置的 Dock 登录启动。只选 **退出 Dock** 则保留登录启动。
3. 点击语言栏左侧的箭头，打开 Dock 自己的托盘面板。浅色背景上的白色图标和深色背景上的暗色图标会自动加上圆角衬底。悬停查看名称，按应用习惯单击、双击或右键操作图标，按 Esc 收起。有效缓存会直接显示。图标陆续返回时分批刷新，空结果最多自动补试一次，整轮等待预算为 2 秒。仍然为空时，可直接点击面板重试。未响应重新注册的应用可能缺席，面板也可能包含 Windows 原先固定的图标。
4. 单按 **Win** 或单击 Dock 的开始按钮，菜单会在指针所在屏幕中央展开，为 Dock 图标放大留出空间。再次按 Win 或按 Esc 收起。直接输入应用名搜索，按 Enter 打开。Tab、上下键选择结果，滚轮或 Page Up / Page Down 翻页。单击固定按钮、右键单击应用或对选中结果按 Ctrl+Enter 即可固定或取消固定。菜单的固定列表独立保存到 %APPDATA%\topbar-launcher-pins.bin，不改动 Dock 或 Windows 的固定项。
   - 「所有应用」包含当前用户和公共开始菜单中的应用快捷方式、Windows 应用文件夹中注册的应用和部分系统工具。不会扫描整块硬盘寻找便携程序。重新打开菜单时可复用一分钟内的应用列表，安装新软件后可按 F5 立即刷新。
   - **Dock 设置 → Dock 按钮 → 显示开始按钮** 可隐藏图标。Win+R、Win+D、Win+S 等组合键仍交给 Windows。退出 Dock 后单按 Win 恢复系统开始菜单。
5. 只提供浅色毛玻璃主题。旧皮肤选项不再生效。横向 Dock 在 Windows 10 默认采用轻量半透明背景，在支持的 Windows 11 设备使用实时模糊。菜单不会给整张桌面加暗色遮罩。
6. 只想试用时，先退出已有 Dock，再运行 `topbar.exe`。便携版不会清理旧安装或添加启动项。两种方式选一种即可。

安装包与便携版均未签名。下载后可用 PowerShell 运行 `Get-FileHash .\WinRust-Dock-Setup.exe`，与发布页的校验值比对。

## Win+D 显示桌面（1.2.0 候选版）

Windows 11 默认开启 **Dock 设置 → 窗口与通知 → Win+D 无响应时重试一次**，Windows 10 可手动开启。Windows 仍然直接处理快捷键。松开 Win 和 D 后约半秒，如果前台和可见应用窗口均未变化，Dock 才补发一次 Win+D。如果开始菜单或搜索仍停在前台，Dock 会先尝试将其收起，再直接请求系统显示桌面。两种方式只会执行其中一种。正常显示桌面后，再按一次 Win+D 仍由 Windows 恢复窗口。

启用时会在后台识别 Win+D，不拦截按键，不记录输入内容。继续操作、切换窗口、进入全屏应用或 Explorer 未响应时会跳过补试。关闭选项即可停止后台识别。也可右键 Dock 空白处选择 **显示桌面**。

## 性能监视器

默认在主屏 Dock 的托盘和语言栏之间显示 CPU、GPU 的占用率和温度，以及内存占用率。每 2 秒刷新，空间不足时精简列数。**单击读数**查看最近一分钟的趋势、设备名称和内存用量。点击 GPU 区域可在多张显卡间切换，底栏同步显示所选显卡。选择「固定」可在切换应用时保留详情。

- 再次单击读数、按 Esc 或点击 × 可收起详情，底栏继续更新。右键读数，选择 **关闭性能监视器** 可移除读数并停止监视器采样。在 **Dock 设置 → Dock 按钮 → 性能监视器** 中可重新开启。原有的 CPU、内存小组件及其单独采样已移除。
- **CPU 测温默认随性能监视器启动**。已有有效读数时直接使用。主屏 Dock 可见后会等待现有温度源返回。若没有读数或等待满 8 秒仍未响应，Dock 会在常规采样时请求管理员授权，仅由内置的 WinRust.CpuSensor.exe 按需加载签名的 HAWK 驱动。无需另装监控软件或证书。Dock 和测温程序本身未签名。每次运行可能需要确认一次，取消后不会在本次运行中自动重复请求。
- 可在 **Dock 设置 → Dock 按钮 → 自动监测 CPU 温度** 中关闭自动启动，或在 **底栏读数 → 温度说明** 中停止或重新启用。停止内置测温的选择会保存。关闭性能监视器或退出 Dock 会结束测温进程。
- CPU 占用率与温度分别采集。已运行的 Core Temp、Libre Hardware Monitor、Open Hardware Monitor 仍可提供温度。读不到 CPU 温度时，点 **温度说明** 查看授权、驱动打开失败或无传感器读数的状态。GPU 占用率取该显卡最繁忙的引擎，温度取自显卡驱动，部分机型不提供。
- 底栏与详情共用一组采样。两者都隐藏时暂停采样。

## 自动隐藏与最大化

在 **Dock 设置 → 位置与大小 → 自动隐藏任务栏** 中选择 **窗口遮挡时** 或 **始终自动隐藏**，并关闭 **同时显示 Windows 任务栏**。最大化窗口可以使用原生任务栏腾出的空间。将指针移到屏幕边缘时，Dock 浮在窗口上方。关掉自动隐藏、选择双栏或退出 Dock 会恢复原有占位。其他桌面工具栏预留的区域不变。

## Windows 系统搜索兼容性

1.2.0 的菜单在本机查找应用，无需调用 Windows 搜索，也不会移动原生开始菜单。要搜索文档或系统设置，可按 Win+S 打开 Windows 搜索。若系统不允许接管单按 Win，仍可通过 Dock 上的开始按钮打开菜单。关闭 Windows 搜索后，系统偶尔仍保留输入焦点。若显示「单击此处搜索应用」，请先点一下输入框。

如果按 Win+S 打不开 Windows 搜索，请使用 **1.0.18 或更高版本的安装包**。部分旧版 WinRust 安装过独立的 rust-search，它会拦截 Windows 搜索，退出 Dock 后仍可能生效。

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

**Win+D (1.2.0 candidate).** Windows handles the shortcut first. If the foreground and open application windows stay unchanged for about half a second, the Dock can ask Explorer to show the desktop once. Change **Dock settings → Windows and notifications → Retry Win+D if nothing changes** to enable or disable background shortcut detection. It defaults to on for Windows 11 and off for Windows 10. It neither blocks keys nor records typed text. Right-click an empty part of the Dock for **Show desktop**.

**Performance monitor.** The primary Dock shows CPU and GPU load, available temperatures and RAM usage every two seconds. Click the readings for one minute of history. Click the GPU row to switch adapters. Right-click the readings to turn monitoring off. Re-enable it in **Dock settings → Buttons on the bar → Performance**. A dash means the reading is pending or unavailable. CPU temperature starts automatically with the monitor. When an existing provider has no reading, the bundled Intel/AMD reader requests elevation to load the signed HAWK driver. The reader itself is unsigned. No additional app or certificate is required. Use **Sensor info** to check errors, retry or turn off automatic readings. The standalone CPU and RAM widgets have been removed. Some CPUs and driver policies may prevent readings. GPU temperature depends on the driver.

WinRust Dock is a standalone Windows application launcher and window switcher. Explorer continues to manage the desktop and files. While the Dock runs, it hides the Windows taskbar by default. Enable **Dock settings → Position and size → Show Windows taskbar** to keep both visible. Right-click an empty spot or the settings gear and choose **Restore Windows taskbar and quit** to cancel sign-in startup for the installed Dock. **Close the bar** only ends the current session.

With the Windows taskbar hidden, either auto-hide mode lets maximized apps use the space previously reserved for the taskbar. Revealing the Dock leaves the window size unchanged. Low-contrast notification icons get a contrasting background.

The 1.2.0 candidate uses one light glass appearance. The horizontal Dock uses low-overhead translucency on Windows 10 and live blur where supported on Windows 11. The download links point to the current public release.

Press Win or click Start to open the centered WinRust launcher. Type an app name, press Enter to launch it, or right-click to pin or unpin it. Browse registered Windows apps and Start menu shortcuts, or press F5 to refresh the list. The launcher does not scan the drive for loose executables. Press Win again or Esc to dismiss it. Win+S still opens Windows Search.

[Setup](https://github.com/Oscar9527/WinRust/releases/latest/download/WinRust-Dock-Setup.exe) installs per user, adds WinRust Dock shortcuts on the desktop and in Start, enables sign-in startup and removes the standard legacy Dock installation. Approve elevation for legacy cleanup. If an older WinRust search plugin is still blocking Windows Search, interactive setup offers to undo the verified block and restore the recorded service mode. [Portable](https://github.com/Oscar9527/WinRust/releases/latest/download/topbar.exe) leaves startup entries alone. Both downloads are unsigned. Check the [hashes](https://github.com/Oscar9527/WinRust/releases/latest/download/SHA256SUMS.txt) before running.

## 开发 / Development

Windows x64 · Rust stable MSVC · Visual Studio C++ Build Tools · Windows SDK · .NET Framework 4.7.2+ · .NET SDK 10 (build only)

```powershell
cargo test --locked --workspace
.\scripts\build-pure-dock.ps1
```

输出目录为 `target\dist`。单独运行 `cargo build` 只生成不含内置测温模块的开发版。打包脚本会从 NuGet 按锁文件还原依赖并验证驱动签名。详见[测温模块许可](tools/cpu-sensor/NOTICE.txt)。参见 [架构与验证](docs/ARCHITECTURE.md) 和 [项目范围](docs/FORK_CHANGES.md)。

Based on [Lemxy/WinRust](https://github.com/Lemxy/WinRust). Thanks to the [upstream contributors](CONTRIBUTORS.md). Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
