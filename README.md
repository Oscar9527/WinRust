<p align="center"><img src="assets/logo.svg" width="88" alt=""></p>

# WinRust Dock

**Windows 10 / 11 · x64 · 正式版 v1.2.1**　[简体中文](README.zh.md) · [English](#english) · [日本語](README.ja.md) · [Português](README.pt-BR.md) · [Русский](README.ru.md)

WinRust Dock 1.2.1 提供独立的开始菜单、应用搜索和窗口切换。菜单、Dock 和弹出面板统一使用浅色毛玻璃。桌面和文件管理器继续由 Windows 管理。

[**下载安装版**](https://github.com/Oscar9527/WinRust/releases/latest/download/WinRust-Dock-Setup.exe)　·　[便携版](https://github.com/Oscar9527/WinRust/releases/latest/download/topbar.exe)　·　[SHA-256](https://github.com/Oscar9527/WinRust/releases/latest/download/SHA256SUMS.txt)　·　[发布说明](CHANGELOG.md)　·　[1.2.1 实测记录](docs/REVIEW-1.2.1.zh.md)

## 安装和使用

1. 普通安装或从旧版升级，双击 `WinRust-Dock-Setup.exe`。确认后安装到 `%LOCALAPPDATA%\WinRust\PureDock`，启动 Dock 并设置登录启动。桌面和开始菜单的应用列表都会添加 **WinRust Dock** 快捷方式。退出后可双击桌面图标，或按 **Win + R** 输入 `%LOCALAPPDATA%\WinRust\PureDock\topbar.exe` 重新打开。卸载旧版时需要管理员确认。交互安装会请求当前账户的旧版便携 Dock 退出，保留便携文件。Dock 设置窗口标题显示正在运行的版本。
2. 默认只显示 Dock。右键 Dock 空白处，打开 **Dock 设置 → 外观与布局 → 同时显示 Windows 任务栏** 即可让两条栏共存。右键 Dock 空白处或设置齿轮，选择 **恢复 Windows 任务栏并退出**，会同时取消当前账户由安装器设置的 Dock 登录启动。只选 **退出 Dock** 则保留登录启动。
3. 点击语言栏左侧的箭头，打开 Dock 自己的托盘面板。浅色背景上的白色图标和深色背景上的暗色图标会自动加上圆角衬底。悬停查看名称，按应用习惯单击、双击或右键操作图标，按 Esc 收起。有效缓存会直接显示。图标陆续返回时分批刷新，空结果最多自动补试一次，整轮等待预算为 2 秒。仍然为空时，可直接点击面板重试。未响应重新注册的应用可能缺席，面板也可能包含 Windows 原先固定的图标。
4. 单按 **Win** 或单击 Dock 的开始按钮，菜单会在指针所在屏幕中央展开，为 Dock 图标放大留出空间。再次按 Win 或按 Esc 收起。直接输入应用名搜索，按 Enter 打开。Tab 或方向键选择结果，滚轮或 Page Up / Page Down 翻页。单击固定按钮、右键单击应用或对选中结果按 Ctrl+Enter 即可固定或取消固定。菜单的固定列表独立保存到 %APPDATA%\topbar-launcher-pins.bin，不改动 Dock 或 Windows 的固定项。
   - 首页按六列排列，有固定项时显示一行固定应用和三行其他应用。搜索结果每页最多 24 个，包含已固定的应用。较长名称分两行显示，悬停可在底部查看名称。
   - 「应用程序」包含当前用户和公共开始菜单中的应用快捷方式、Windows 应用文件夹中注册的应用和部分系统工具。不会扫描整块硬盘寻找便携程序。重新打开菜单时可复用一分钟内的应用列表，安装新软件后可按 F5 立即刷新。同名快捷方式仅在程序、参数、工作目录和启动方式等信息一致时合并，旧固定项仍可使用。
   - **Dock 设置 → 按钮与动效 → 显示开始按钮** 可隐藏图标。Win+R、Win+D、Win+S 等组合键仍交给 Windows。退出 Dock 后单按 Win 恢复系统开始菜单。
5. 只提供浅色毛玻璃主题。旧皮肤选项不再生效。**Dock 设置 → 外观与布局 → 背景模糊** 可选择自动、实时毛玻璃或轻量透明。自动模式下，横向 Dock 在 Windows 10 使用轻量透明，在支持的 Windows 11 上使用实时模糊。在 1.2.1 中，关闭系统透明效果或合成器不可用时会回到轻量透明。菜单不会给整张桌面加暗色遮罩。
6. 只想试用时，先退出已有 Dock，再运行 `topbar.exe`。便携版不会清理旧安装或添加启动项。两种方式选一种即可。

**1.2.6 候选版**　在 **Dock 设置 → 外观与布局 → 背景模糊** 中，「实时毛玻璃」柔化细节，「轻量透明」保留清晰纹理。着色强度为 100% 时，两种模式的底板中央分别透出约 86% 和 88% 的背景颜色。输入时在 Dock 区域外弹出的候选框不会触发玻璃背景重新合成。「自动」在 Windows 10 使用轻量透明，在 Windows 11 优先尝试实时毛玻璃。Windows 透明效果可保持关闭。若系统拒绝合成，设置页会显示回退提示和重试按钮。

安装包与便携版均未签名。下载后可用 PowerShell 运行 `Get-FileHash .\WinRust-Dock-Setup.exe`，与发布页的校验值比对。

## Win+D 显示桌面

Windows 11 默认开启 **Dock 设置 → 窗口与通知 → Win+D 无响应时重试一次**，Windows 10 可手动开启。Windows 仍然直接处理快捷键。松开 Win 和 D 后约半秒，如果前台和可见应用窗口均未变化，Dock 才补发一次 Win+D。如果开始菜单或搜索仍停在前台，Dock 会先尝试将其收起，再直接请求系统显示桌面。两种方式只会执行其中一种。正常显示桌面后，再按一次 Win+D 仍由 Windows 恢复窗口。

启用时会在后台识别 Win+D，不拦截按键，不记录输入内容。继续操作、切换窗口、进入全屏应用或 Explorer 未响应时会跳过补试。关闭选项即可停止后台识别。也可右键 Dock 空白处选择 **显示桌面**。

## 性能监视器

在 **Dock 设置 → 性能监视器** 勾选底栏读数。也可以单击底栏数字，再点面板的齿轮。刷新间隔可选 1、2、5 秒，默认 2 秒。底栏根据选择和可用宽度排版，数字变化时不会推挤应用图标。

| 来源 | 可选读数 | 读数说明 |
| --- | --- | --- |
| CPU | 使用率、温度、封装功耗 | 内置读取器支持部分 Intel 和 AMD 处理器。多路 CPU 要求每路都有有效功耗才显示总和。 |
| GPU | 使用率、温度、功耗 | 使用率取最忙引擎。功耗由支持的 NVIDIA NVML 或 AMD ADL 驱动提供，默认关闭。点击详情里的 GPU 区域切换显卡。 |
| 内存 | 使用率、已用容量 | 两种格式共用一次内存查询。 |
| 电池 | 放电功率 | 仅在电池放电并提供有效数据时显示瓦数。接电时显示「接电」。 |

- **功耗单位是瓦（W）**。CPU 封装、GPU 和电池属于不同测量范围，不能相加当作整机功耗。未知、过期、休眠或不受支持的值显示「—」。底栏初次取样也可能短暂显示「—」。
- 默认显示 CPU 使用率、温度及功耗、GPU 使用率及温度、内存使用率。**单击读数**看最近一分钟的使用率趋势和设备信息。「固定」可在切换应用时保留面板。按 Esc 或点 × 收起面板。全部取消勾选后，底栏保留一个入口，面板关闭时不采样。关闭「在 Dock 中显示」可一并移除入口。
- **CPU 传感器默认自动启动**。选择封装功耗或现有温度来源无法提供读数时，内置读取器可能请求管理员授权，按需加载签名的 HAWK 驱动。无需手动安装证书或监控软件。Dock 和读取器本身未签名。可在监视器设置里关闭「自动启动 CPU 传感器」。恢复默认监控项目会保留这项选择。
- 点击详情里的 **传感器说明** 可查看授权、驱动和读数状态。已有 Core Temp、Libre Hardware Monitor 或 Open Hardware Monitor 时，Dock 仍可使用它们提供的温度。权限策略、硬件型号和驱动版本都会影响覆盖范围。选择 1 秒刷新时，内置 CPU 读取器仍限制采样频率。

## 自动隐藏与最大化

在 **Dock 设置 → 外观与布局 → 自动隐藏 Dock** 中选择 **窗口遮挡时** 或 **始终自动隐藏**，并关闭 **同时显示 Windows 任务栏**。最大化窗口可以使用原生任务栏腾出的空间。将指针移到屏幕边缘时，Dock 浮在窗口上方。关掉自动隐藏、选择双栏或退出 Dock 会恢复原有占位。其他桌面工具栏预留的区域不变。

## Windows 系统搜索兼容性

1.2.1 的菜单在本机查找应用，无需调用 Windows 搜索，也不会移动原生开始菜单。要搜索文档或系统设置，可按 Win+S 打开 Windows 搜索。若系统不允许接管单按 Win，仍可通过 Dock 上的开始按钮打开菜单。关闭 Windows 搜索后，系统偶尔仍保留输入焦点。若显示「单击此处搜索应用」，请先点一下输入框。

如果按 Win+S 打不开 Windows 搜索，请使用 **1.0.18 或更高版本的安装包**。部分旧版 WinRust 安装过独立的 rust-search，它会拦截 Windows 搜索，退出 Dock 后仍可能生效。

安装器仅在旧版安装记录和当前拦截设置匹配时提供恢复选项。允许管理员请求后，选择 **是** 可解除拦截，按旧记录恢复被禁用的 Windows Search 服务，并请求本次登录中的旧搜索启动器退出。保留旧索引和原有登录启动配置。便携版及无人值守安装不执行此修复。

若未出现恢复提示或问题依旧，可运行[只读搜索检测工具](https://github.com/Oscar9527/WinRust/releases/latest/download/WinRust-SearchCheck.exe)，在 40 秒内重复上述点击。工具只读取本机状态，在桌面生成简短报告，不收集搜索词，不上传。也可参阅 [微软的 Windows 搜索故障排除指南](https://learn.microsoft.com/zh-cn/troubleshoot/windows-client/shell-experience/fix-problems-in-windows-search)。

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

**Win+D.** Windows handles the shortcut first. If the foreground and open application windows stay unchanged for about half a second, the Dock can ask Explorer to show the desktop once. Change **Dock settings → Windows and notifications → Retry Win+D if nothing changes** to enable or disable background shortcut detection. It defaults to on for Windows 11 and off for Windows 10. It neither blocks keys nor records typed text. Right-click an empty part of the Dock for **Show desktop**.

**Performance monitor.** Open **Dock settings → Performance** to select any combination of nine readings and set a 1, 2 or 5 second refresh interval. CPU and GPU offer load, temperature and watts. Memory offers usage and used capacity. Battery discharge is available when running on battery power. These readings measure different things and should never be added together. A dash indicates unavailable or stale data. Click the readout to see up to a minute of history. Click the GPU row to switch adapters. Clear all metrics to keep only the shortcut, or turn off the monitor to remove it.

CPU package power and temperature depend on processor support. The bundled Intel/AMD reader may request elevation to load the signed HAWK driver. The reader is unsigned. Automatic startup is optional. GPU watts are opt-in and require a supported NVIDIA NVML or AMD ADL driver.

WinRust Dock is a standalone Windows application launcher and window switcher. Explorer continues to manage the desktop and files. While the Dock runs, it hides the Windows taskbar by default. Enable **Dock settings → Position and size → Show Windows taskbar** to keep both visible. Right-click an empty spot or the settings gear and choose **Restore Windows taskbar and quit** to cancel sign-in startup for the installed Dock. **Close the bar** only ends the current session.

With the Windows taskbar hidden, either auto-hide mode lets maximized apps use the space previously reserved for the taskbar. Revealing the Dock leaves the window size unchanged. Low-contrast notification icons get a contrasting background.

WinRust Dock 1.2.1 uses one light glass appearance. Automatic mode uses low-overhead translucency on Windows 10 and live blur on supported Windows 11 PCs. Change the horizontal Dock’s blur mode under **Position and size**. When transparency is disabled or unavailable, the Dock uses lightweight translucency.

**1.2.6 candidate**　Choose **Dock settings → Position and size → Dock blur**. Live blur softens fine detail. Lightweight mode keeps it sharp. At full tint strength, the center lets through about 86% and 88% of the background color, respectively. Typing popups outside the blur area no longer trigger a scene update. Auto selects lightweight on Windows 10 and tries live blur on Windows 11. Windows transparency can stay off. If the compositor rejects live blur, settings show a fallback notice and a retry action.

Press Win or click Start to open the centered WinRust launcher. Type an app name, press Enter to launch it, or right-click to pin or unpin it. The six-column grid shows pins and apps separately. Search includes both and shows up to 24 results per page. Browse registered Windows apps and Start menu shortcuts, or press F5 to refresh the list. The launcher does not scan the drive for loose executables. Press Win again or Esc to dismiss it. Win+S still opens Windows Search.

[Setup](https://github.com/Oscar9527/WinRust/releases/latest/download/WinRust-Dock-Setup.exe) installs per user, adds WinRust Dock shortcuts on the desktop and in Start, enables sign-in startup and removes the standard legacy Dock installation. Approve elevation for legacy cleanup. If an older WinRust search plugin is still blocking Windows Search, interactive setup offers to undo the verified block and restore the recorded service mode. [Portable](https://github.com/Oscar9527/WinRust/releases/latest/download/topbar.exe) leaves startup entries alone. Both downloads are unsigned. Check the [hashes](https://github.com/Oscar9527/WinRust/releases/latest/download/SHA256SUMS.txt) before running.

## 开发 / Development

Windows x64 · Rust stable MSVC · Visual Studio C++ Build Tools · Windows SDK · .NET Framework 4.7.2+ · .NET SDK 10 (build only)

```powershell
cargo test --locked --workspace
.\scripts\build-pure-dock.ps1
```

输出目录为 `target\dist`。单独运行 `cargo build` 只生成不含内置测温模块的开发版。打包脚本会从 NuGet 按锁文件还原依赖并验证驱动签名。详见[测温模块许可](tools/cpu-sensor/NOTICE.txt)。参见 [架构与验证](docs/ARCHITECTURE.md) 和 [项目范围](docs/FORK_CHANGES.md)。

Based on [Lemxy/WinRust](https://github.com/Lemxy/WinRust). Thanks to the [upstream contributors](CONTRIBUTORS.md). Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
