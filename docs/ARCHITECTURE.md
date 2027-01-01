# WinRust Dock 架构与验证

## 运行时

- `show_desktop.rs` 负责 Win+D 兼容模式。Windows 11 默认开启，Windows 10 默认关闭。开启时向主窗口注册键盘 Raw Input 通知，不抢占快捷键，不轮询，不持久化按键或窗口信息。关闭及退出时注销。仅识别完整 Win+D，兼容系统消费 D 按下事件的情况。窗口焦点或最小化状态变化会取消等待。按键松开约 550 毫秒后复核输入时间、前台窗口身份、普通窗口列表和位置、Explorer 响应及全屏状态。若开始菜单或搜索仍占前台，先发 Esc，约 250 毫秒后复核原有应用。检查总时限 1350 毫秒。普通应用前台时用一批带标记的 SendInput 补发一次 Win+D，避免后台 COM 请求被忽略。忽略自身标记和补发后 300 毫秒内的检测事件。若先收起了开始菜单或搜索，则只调用一次 IShellDispatch4::ToggleDesktop。两个分支互斥。日志中的 desktop-retry-requested 只表示请求被接受。

- `plugins/topbar` 是 Dock 主程序。主窗口负责绘制图标和文字，处理点击、窗口切换和悬停动画。`common` 提供样式、语言与 Windows 工具函数。
- `common/src/style.rs` 只提供浅色毛玻璃。横向 Dock 的 `topbar-frost.txt` 支持自动、实时和轻量模式。自动模式在 Windows 10 上使用轻量透明，在 Windows 11 上请求实时模糊。三种模式均不读取或修改 Windows 透明效果开关。切换模式只刷新底板。处理 `WM_SETTINGCHANGE` 时只在高对比度或远程会话限制发生变化后刷新，其他通知保留现有模糊窗口和重试时间。高对比度、远程桌面和合成失败各有提示，可手动重试。失败状态在已有计时器上每 15 秒复查一次。
- Windows 10 版本 2004 及以后，横向实时毛玻璃由 `native_glass/host.rs` 维护一个 DirectComposition 目标。先显示并定位底板，再创建 DWM 共享视觉对象。桌面和应用画面在合成器中叠放，排除 Dock 与底板自身。按当前显示器裁取 Dock 外扩 30 像素的区域，应用标准差 10 像素的高斯模糊，最后整体裁圆角。窗口内容由合成器更新。窗口位置或层级变化按 32 毫秒合并处理，空闲时无需截屏和定时重画。关闭实时模式时销毁目标、缩略图和位置事件钩子。早期 Windows 10 沿用固定分段底板。轻量模式与合成失败回退只绘制前景色，高对比度模式保留较强遮挡。
- `dock_wave.rs` 根据剩余图标间距分配放大空间。实时模式中图标放大不改变底板边界。绘制、点击、拖动共用最近一次成功呈现的位置。轻量透明保留可伸展底板。`glass_panel.rs` 只在弹出窗口时采集所需矩形的缩小背景。
- `task_window.rs` 排除桌面和任务栏窗口，保留普通文件夹。菜单回调复核窗口所属线程和进程，禁止对 Explorer、系统桌面进程和 Dock 本身执行结束进程操作。
- `native_taskbar.rs` 标记并隐藏 Explorer 的任务栏窗口。独立等待进程在 Dock 结束后检查标记并恢复窗口。无需注册系统服务，不写入 Windows 的自动隐藏偏好。副屏只在有 Dock 时隐藏原生栏。
- 纯 Dock 的托盘箭头只显示 topbar_trayfly。overflow.rs 在打开面板时短暂创建不可见的 Shell_TrayWnd，广播 TaskbarCreated 请求应用重新注册，并将收到的 WM_COPYDATA 转交 Explorer。有效缓存复用 15 秒。首次请求约 700 毫秒后检查结果，已有图标则继续接收 500 毫秒，仍空则在 120 毫秒后补试一次。整轮定时等待共享 2 秒预算，系统调度和同步转发耗时可能推迟实际刷新。首条消息设置 16 毫秒重绘定时器，后续消息不推迟该刷新。关闭面板或进入开始菜单会释放临时接收窗口。该方式无法完整复制 Windows 的图标排序和固定状态，也可能漏掉未响应的应用。
- `tools/pure-dock/SwitchDock.cs` 内嵌 Dock 和旧版托管配置块。清理标准旧安装或恢复匹配的旧版搜索设置时请求管理员权限。用户启动项为 `WinRustPureDock`，个人配置保存在用户数据目录。安装和升级从当前用户的 DesktopDirectory 和 Programs 获取真实目录，创建指向 PureDock 中 topbar.exe 的快捷方式。只更新同一目标且无参数的快捷方式。构建后在 Windows PowerShell 中运行 `.\scripts\test-dock-shortcuts.ps1` 可使用临时目录验证安装包中的快捷方式代码。

- `launcher/input.rs` 在独立输入线程区分单按 Win 与组合键。只在单按释放并成功发送屏蔽和释放事件后，才通知主线程切换 WinRust 菜单。失败时保留系统行为。`launcher.rs` 处理菜单窗口、输入法、交互和启动请求。`launcher/layout.rs` 结合显示器工作区与 Dock 上沿计算位置和缩放。`launcher/paint.rs` 负责界面绘制。
- `launcher/catalog.rs` 在本机枚举开始菜单快捷方式、AppsFolder 和系统工具。`launcher/grid.rs` 统一键盘导航、固定和结果分页。`launcher/library.rs` 在后台读取当前页的图标，可复用 60 秒内的应用目录。F5 刷新后拒绝过期的扫描结果。翻页后停止请求过期图标。关闭时释放绘图表面、字体与图标句柄，只短暂保留同一应用目录和尺寸的一页图标像素，最多 24 × 80 × 80 × 4 字节。独立的固定列表保存在 `%APPDATA%\topbar-launcher-pins.bin`。
- `win_reveal.rs` 观察系统的搜索和开始面板，避免搜索期间触发预览或工作区调整。WinRust 不再移动系统面板。Win+S 等组合键仍由 Windows 处理。
- `scripts/build-pure-dock.ps1` 将程序压缩后嵌入安装器。`SwitchDock.cs` 流式解压并按块比较文件，避免同时把完整程序读入多个字节数组。

### 自动隐藏与托盘图标

当 Dock 选择智能或始终自动隐藏、原生任务栏已隐藏且监护进程就绪时，`native_taskbar/work_area.rs` 只释放与原生任务栏位置吻合的工作区边缘。通过 SPI_SETWORKAREA 临时更新该显示器的工作区，保留其他边缘的预留区域。已最大化且边界仍与旧工作区匹配的普通窗口按原有边框差值一次性调整，不激活或改动窗口还原位置。悬停呼出、滑动和开始菜单切换不改变工作区。取消自动隐藏、切回原生任务栏、退出或异常结束时，按 Explorer 窗口标记复核并还原。

`tray_contrast.rs` 在图标首次显示时用黑白底采样，按有效像素的亮度和覆盖率判断是否需要对比衬底。更换图标时清空缓存。悬停和主题切换沿用亮度分类，根据新的背景重新选择衬底，不改变点击范围。

### 旧版搜索迁移

SearchRepair.cs 仅在交互安装后检测旧版 rust-search。必须同时匹配 SearchHost 的旧拦截值及旧版变更记录。优先读取受保护目录中的 rust-search.txt，要求拦截前无同名值。没有该文件时检查旧版保存的服务配置。管理员确认后重新读取，仅读取允许的服务启动方式，且只恢复当前仍被禁用的 WSearch。对当前用户、当前会话、旧版标准路径的 rs_launcher 窗口发送 WM_CLOSE。保留原有任务和索引，下一次启动旧启动器时已解除拦截。不重放安装日志中的任意命令或注册表数据。

构建安装包后用 Windows PowerShell 执行 scripts/test-search-repair.ps1，只验证判断分支并读取本机匹配情况。scripts/build-search-check.ps1 构建独立诊断程序。运行 WinRust-SearchCheck.exe --self-test 可在临时目录验证报告写入。正常检测持续约 40 秒，以约 200 毫秒的间隔检查进程和前台类别，可能漏掉非常短暂的变化。

### 恢复任务栏与设置存储

右键恢复命令核对 Explorer 主任务栏，并只删除当前用户 Run 中由安装器写入、路径完全匹配的 WinRustPureDock 值。缺少该值时可直接退出，命令不匹配或无写入权限时提示并保持运行。普通退出和崩溃保护均不修改登录启动项。

外观和语言优先读取 %APPDATA%\WinRust 下的个人配置，缺失时读取 %ProgramData%\WinRust 中的旧配置。清除自定义色会写入空的个人覆盖文件。已有 %APPDATA%\topbar-*.txt 选项保留路径。切换模式时只显示当前布局能使用的控件。

### 检查应用点击

主屏和副屏都在左键按下时调用 `app_click::begin_press`。如果窗口已经通过 WM_MOUSEACTIVATE 激活，保留切换前的窗口。否则复核当前单窗口按钮，必要时在这次按下事件内申请激活 Dock。窗口组、未运行应用和当前未最小化的前台应用不走这条补救路径。

当第二次按下时同一 Dock 仍持有前台，取消旧请求并复核原窗口进程和显示状态。若有效，记录 `press-inherited`，沿用原窗口作为取消时的返回目标。副屏多窗口按钮直接轮换到下一个窗口，主屏多窗口按钮保留预览行为。

点击后的首次检查若发现原窗口已销毁，且尚无匹配窗口，记录 `awaiting-replacement`，复用点击后约 360 毫秒的检查。仅跟随进程、线程、窗口类和显示器均匹配的唯一窗口。匹配不唯一或用户已切换至其他应用时停止。若新窗口处于最小化状态，先请求恢复，再检查前台结果。此路径不延长原有的重试期限。

本地 `%LOCALAPPDATA%\WinRust\Dock-click.log` 的 focus-check 9 格式中，`press-activated` 和 `press-rejected` 表示补充请求的返回值。`click-activated` 表示切换前确认 Dock 已在前台。`foreground` 才表示后续检查确认目标窗口在前台。系统正常激活 Dock 时不会记录补充请求。

当切换失败时，只有 Dock 仍持有前台、用户没有新操作、原窗口进程未变且仍可见可用时才尝试交还焦点。日志中的 `return-requested` 和 `return-rejected` 表示 Windows 对这次交还请求的返回值。

### 底栏监控与硬件传感器

`performance/options.rs` 用 9 个位表示读数，另外一位区分默认值与主动全关。更改项目时按需重建系统、GPU 或温度数据源。每个数据源有自己的回传通道，旧线程完成时不能覆盖新结果。图表只保留约一分钟的使用率样本。显示细节时补采基础数据，不会因此额外开启 CPU 提权或显卡功耗采集。`bar_readout.rs` 在字号、尺寸、颜色或内容变化时更新透明文字层。

GPU 使用率来自 Windows 性能计数器，温度来自 WDDM。以设备地址和设备 ID 对应 NVML 或 ADL 读数，拒绝多义映射。GPU 瓦数默认不采集。电池放电功率使用系统电池接口的有符号放电速率。接电、数据不可用和正常放电会分别显示。


使用 `scripts/build-pure-dock.ps1` 生成完整安装包和便携版。开发机使用 .NET SDK 10 和 .NET Framework 的 C# 编译器。构建脚本按 `tools/cpu-sensor/packages.lock.json` 还原依赖，验证 BlackSharp.Driver 程序集、HAWK 驱动的哈希与微软硬件签名，执行无需管理员权限的自检。分发包包含 [LibreHardwareMonitorLib 和 BlackSharp 的许可及源码位置](../tools/cpu-sensor/NOTICE.txt) 与 [上游第三方声明](../tools/cpu-sensor/THIRD-PARTY-NOTICES.txt)。运行时仅需 Windows x64 及 .NET Framework 4.7.2 或更高版本。

主屏 Dock 显示并选中 CPU 温度或封装功耗时，内置模块才可能启动。单选温度时优先等待现有来源返回，最长 8 秒。选中功耗时，已有温度不能替代缺少的功率。使用 `%APPDATA%\topbar-no-cpu-sensor.txt` 保存停止自动启动的选择。测试和预览进程不自动提权。主程序保留原权限。读取器只启用 LibreHardwareMonitor 的 CPU 类别。多路 CPU 取各路有效温度中的最高值，功耗仅在每路都有独立、有效的封装功耗时合计。连续三次两项都读不到时退出。

读取器只接收 Dock 进程号和随机会话标识。24 字节的进程间共享区在偏移 0 存开关，偏移 8 和 16 各存一份独立时间戳及温度、功耗数据。主程序拒绝无效、超出量程或超过 6 秒的传感器数据。读取器只等待采样事件和进程退出信号。底栏和详情共用 1、2 或 5 秒的刷新间隔，内置读取器两次采样至少间隔 1.5 秒。均隐藏时不请求新样本，关闭传感器或退出时释放读取器。

运行 `cargo test --locked -p topbar managed_transport -- --ignored` 可用单独编译的无驱动测试进程检查跨进程读数、等待与退出。实际硬件兼容性需在允许加载驱动的目标机上另行验证。

### 空闲开销采样

启动 Dock 后等界面稳定，移开鼠标，保持相同的显示器、应用和电源设置。运行 `./scripts/measure-dock.ps1 -Seconds 10 -Samples 3`。脚本按 Dock 主窗口定位进程，不包含守护进程和桌面窗口管理器。Cycles 是单段 CPU 周期数，TotalCycles 是累计值。比较时检查采样时长和可见模糊窗口数 Surfaces 是否一致，重复多轮。周期数不能直接换算成 CPU 占用率。

启用横向实时毛玻璃和图标放大，确保 Dock 可见、图标列表稳定。运行 `./scripts/test-glass-motion.ps1` 会在 Dock 上移动鼠标，验证主窗口响应和所有模糊窗口的边界是否不变。脚本不点击或修改设置，按 Esc 或移动鼠标可取消。用 `./scripts/test-glass-background.ps1` 检查成品画面。脚本在 Dock 后方短暂放置四组测试图案，只读取测试区内的一行像素，不存图。参见 [1.2.5 验证记录](REVIEW-1.2.5.zh.md)。

## 窗口切换

主栏、预览、窗口菜单与副屏共用 app_click.rs。鼠标左键点后台应用时，Dock 通过 WM_MOUSEACTIVATE 接收本次点击，再把前台交给目标窗口。悬停、点击系统控件或只展开多窗口选择时不主动切换。取消拖动时，仅在 Dock 仍持有前台且原窗口进程不变的情况下交回焦点。按下和松开时都检查前台，避免把刚激活的应用误最小化。直接点击时不绑定其他进程的输入队列，也不向应用模拟 Alt。SetForegroundWindow 接受请求后，约 150 毫秒检查一次。如果出现了第三个窗口，先观察，不抢焦点。约 360 毫秒再确认结果。仅当原前台状态恢复、目标进程匹配且没有新操作时，才允许补试一次。原前台为空时也要求复查时仍为空。补试后约 180 毫秒检查结果。普通补试限于 500 毫秒内。

还原窗口时优先向应用发送 WM_SYSCOMMAND / SC_RESTORE。若应用吞掉命令，约 360 毫秒后复查窗口是否仍最小化、消息队列是否响应、前台与用户操作是否变化，满足条件才使用一次 ShowWindowAsync 备用还原。跨线程最小化使用 ShowWindowAsync。若单窗口应用销毁并重建窗口，只有进程、线程、窗口类、显示器全部匹配且候选唯一时才跟随新窗口。

窗口长时间保持最小化时，Dock 也通过异步 WM_NULL 确认目标线程是否恢复响应。只在收到相同请求、相同窗口的回调且前台未变、没有新输入、点击未超过 900 毫秒时补发一次 SW_RESTORE。超时只观察结果，不再触发恢复。

当系统拒绝首次请求时，Dock 通过异步 WM_NULL 等待应用处理消息。仅在收到当前点击的回调后，才可按相同条件补试，最迟 900 毫秒。超过期限或收到新点击后，旧回调失效。若前台尚未确定或窗口仍最小化，最晚约 1100 毫秒只读确认一次。目标位于前台时还抽查五个点，若均被同一无关窗口遮挡，不执行最小化，也不取消其他应用的置顶。

click_guard.rs 在现有按键观察线程上短暂监听鼠标按钮与滚轮，约 950 毫秒后解除。只判断是否有新操作，移动指针不取消补试。监听不可用时用系统的最后输入时间做保守判断。连续点击时，旧请求不能覆盖新请求的验证计时器，已启用的监听器会区分鼠标移动和新操作。click_status.rs 在后台合并已排队的日志事件，每批最多 64 条。写入将超过 16 KiB 时，从新文件头开始写这一批。只记录事件序号和结果，不记录应用名、窗口标题、窗口句柄、键值或鼠标位置，不上传。

诊断时先看 press 后是否有 release。capture-lost 表示鼠标捕获被中断，window-picker 表示出现多窗口选择，window-gone 表示目标窗口消失，cloaked 表示系统隐藏了窗口。retry 表示执行了一次补试，new-input 表示检测到新操作，blocked-by-topmost 表示置顶遮挡。foreground 表示前台检查通过，not-foreground-after-retry 表示补试仍然没有切到目标窗口。 requested 表示系统接受请求，request-rejected 表示首次请求被拒绝。queue-ready 表示应用已响应，queue-timeout 表示在时限内没有收到响应。focus-target 和 focus-back 分别表示系统通知目标和原窗口到了前台，intermediate-foreground 表示首次复查时另有窗口在前台。click-activated 表示点击使 Dock 短暂得到前台。restore-command 和 restore-fallback 分别标记首次还原命令和备用还原。release-replaced 和 window-replaced 表示按下期间或请求后更换了窗口。

## 验证

在 Windows x64 的 MSVC 环境中运行以下命令。第二条需要本地未锁屏会话、常规对比度和支持模糊的 DWM，测试会短暂显示窗口。无需打开 Windows 全局透明效果。脚本自动枚举桌面用例，逐个启动独立的测试进程，避免前一个测试销毁窗口后丢失前台权限。任何用例失败或没有实际运行都会报错。

```powershell
cargo test --locked --workspace -- --test-threads=1
.\scripts\test-dock-desktop.ps1
.\scripts\build-pure-dock.ps1
```

跨进程用例会启动第二个测试进程，检查普通权限下应用切到前台、最小化和还原后的窗口状态。它直接调用点击处理函数，不模拟物理鼠标。管理员窗口在前台、其他程序锁定焦点和不同权限之间的切换仍需单独验证。

主栏回归检查时，用其他普通窗口盖住待测应用。按下应用图标，向上移动 6 个物理像素后在同一图标内松开。确认主窗口到达前台且排序文件未改动。悬停至预览出现，检查放大图标上沿是否仍可点击。另测拖动到相邻位置并移回。用独立窗口在目标激活后约 60 毫秒弹出，约 250 毫秒后切回原前台，确认 Dock 只补试一次。如果用户点击了其他窗口，确认 Dock 不再抢回焦点。

在独立测试程序中用 LockSetForegroundWindow 临时限制主动切换，设置自动解除计时器。分别在移入图标后立即点击、停留再点击，检查目标窗口句柄及最小化状态。另用自定义窗口分别忽略直接还原和系统还原命令，确认两者均可恢复，用户中途切换窗口时取消补试。

运行 `cargo test --locked -p topbar compositor_tracks_background -- --ignored --nocapture` 单独验证实时模糊。测试用 19045、22000 和 26100 三个系统版本号检查自动选择与手动切换，验证重复通知不会重建模糊窗口或提前重试。测试保持 Dock 前景静止，在红蓝、绿白两组背景间切换，检查同一帧内各层是否更新、中央渐变和两端颜色是否正确、四个外角是否保持清晰。默认测试 320 × 80 像素，主屏宽度至少为 1320 像素时还会测试 1200 × 56 像素。

发布前分别测试单栏、共存、退出与异常终止，确认 Explorer 桌面不被覆盖。校验 `target/dist` 中安装包和便携程序的产品版本、嵌入内容与 SHA-256。

菜单关闭约 1.5 秒后，shell-after-same 和 shell-after-changed 记录前台窗口与打开菜单前相比是否有变化。该信号不能证明应用是否启动，不能用于自动重试。

## 桌面合成对照测试

在 Windows 10 的交互式桌面设置环境变量 WINRUST_GLASS_TIMING=1 后，运行 `cargo test --locked -p topbar compositor_tracks -- --ignored --nocapture`。测试使用同一窗口和背景绘制，按启用、关闭、关闭、启用的顺序切换模糊层，记录每组预热后 90 次绘制到 DwmFlush 返回的耗时。它不测整机帧率。

## 独立开始菜单检测

在已解锁的交互桌面运行 Dock，关闭菜单后执行 `scripts/test-start.ps1`。脚本交替发送左右 Win 键，验证菜单所属进程、前台焦点、屏幕位置和再次按键收起。手工检查输入法合成、回车启动、固定项重启后保留，以及 Win+S 是否仍由 Windows 处理。

独立编译 `tools/pure-dock/StartCheck.cs` 为控制台程序。运行时输入目标进程名，默认 notepad。90 秒内在桌面生成 WinRust-StartCheck 日志。工具不启动或切换应用，不记录窗口标题、输入内容和进程名。主窗口计数不能覆盖所有打包应用和子窗口，短暂进程可能被漏采。


shell-search-show 表示观察到 Windows 11 搜索面板开始显示，shell-search-foreground 表示它成为前台窗口。两类事件可能顺序不同或只出现一个。shell-search-focus-lost-early 表示搜索不到一秒就失去了前台，不能仅凭这个事件判断搜索进程崩溃。tray-empty-timeout 表示本次托盘等待预算耗尽时仍无可见图标。
