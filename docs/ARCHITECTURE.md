# WinRust Dock 架构与验证

## 运行时

- `plugins/topbar` 是唯一的应用程序。主窗口负责绘制图标和文字，处理点击、窗口切换和悬停动画。`common` 提供样式、语言与 Windows 工具函数。
- `native_glass.rs` 将圆角区域按水平方向分层。紧贴 Dock 的中央层横跨两个圆角，上下各层按圆弧收窄。这样两端共享同一帧背景，避免部分 Windows 10 设备上窄竖条残留另一端的颜色。DWM 更新背景，不需要 Dock 持续重绘。透明效果不可用时回退到软件路径。
- `task_window.rs` 排除桌面和任务栏窗口，保留普通文件夹。菜单回调复核窗口所属线程和进程，禁止对 Explorer、系统桌面进程和 Dock 本身执行结束进程操作。
- `native_taskbar.rs` 只标记并隐藏 Explorer 的任务栏窗口。独立等待进程在 Dock 结束后检查标记并恢复窗口。无需注册系统服务，不写入 Windows 的自动隐藏偏好。副屏只在有 Dock 时隐藏原生栏。
- 纯 Dock 的托盘箭头只显示 topbar_trayfly。overflow.rs 在打开面板时短暂创建不可见的 Shell_TrayWnd，广播 TaskbarCreated 请求应用重新注册，并将收到的 WM_COPYDATA 转交 Explorer。面板有可显示图标时，接收窗口在 1.2 秒后销毁，15 秒内复用结果。面板仍空时保留接收窗口多等 1 秒，若首次获取失败，在面板打开期间按 0.3、0.85、1.8 秒的间隔最多补试三次。识别到新的 Explorer 任务栏时清除冷却时间。关闭面板后定时器不再发起新请求。该方式无法完整复制 Windows 的图标排序和固定状态，也可能漏掉未响应的应用。
- `tools/pure-dock/SwitchDock.cs` 内嵌 Dock 和旧版托管配置块。仅清理标准旧安装时请求管理员权限。用户启动项为 `WinRustPureDock`，个人配置保存在用户数据目录。

win_reveal.rs 通过前台窗口事件识别 Windows 原生开始菜单和搜索面板，按设置调整位置、动效和 Dock 可用高度。Dock 上可选的 Windows 按钮调用系统开始菜单。键盘 Win 和组合键由系统直接处理。click_guard.rs 在点击后的窗口激活检查期间临时安装键鼠监听，用新输入取消待处理的重试，不读取键值。最后一次检查开始约 950 毫秒后卸载监听。

### 检查应用点击

主屏和副屏都在左键按下时调用 `app_click::begin_press`。如果窗口已经通过 WM_MOUSEACTIVATE 激活，保留切换前的窗口。否则复核当前单窗口按钮，必要时在这次按下事件内申请激活 Dock。窗口组、未运行应用和当前未最小化的前台应用不走这条补救路径。

本地 `%LOCALAPPDATA%\WinRust\Dock-click.log` 的 focus-check 6 格式中，`press-activated` 和 `press-rejected` 表示补充请求的返回值。`click-activated` 表示切换前确认 Dock 已在前台。`foreground` 才表示后续检查确认目标窗口在前台。系统正常激活 Dock 时不会记录补充请求。

当切换失败时，只有 Dock 仍持有前台、用户没有新操作、原窗口进程未变且仍可见可用时才尝试交还焦点。日志中的 `return-requested` 和 `return-rejected` 表示 Windows 对这次交还请求的返回值。

### 空闲开销采样

启动 Dock 后等界面稳定，移开鼠标，保持相同的显示器、应用和电源设置。运行 `./scripts/measure-dock.ps1 -Seconds 10 -Samples 3`。脚本按 Dock 主窗口定位进程，不包含守护进程和桌面窗口管理器。Cycles 是单段 CPU 周期数，TotalCycles 是累计值。比较时检查采样时长和可见模糊窗口数 Surfaces 是否一致，重复多轮。周期数不能直接换算成 CPU 占用率。

## 窗口切换

主栏、预览、窗口菜单与副屏共用 app_click.rs。鼠标左键点后台应用时，Dock 通过 WM_MOUSEACTIVATE 接收本次点击，再把前台交给目标窗口。悬停、点击系统控件或只展开多窗口选择时不主动切换。取消拖动时，仅在 Dock 仍持有前台且原窗口进程不变的情况下交回焦点。按下和松开时都检查前台，避免把刚激活的应用误最小化。直接点击时不绑定其他进程的输入队列，也不向应用模拟 Alt。SetForegroundWindow 接受请求后，约 150 毫秒检查一次。如果出现了第三个窗口，先观察，不抢焦点。约 360 毫秒再确认结果。仅当原前台状态恢复、目标进程匹配且没有新操作时，才允许补试一次。原前台为空时也要求复查时仍为空。补试后约 180 毫秒检查结果。普通补试限于 500 毫秒内。

还原窗口时优先向应用发送 WM_SYSCOMMAND / SC_RESTORE。若应用吞掉命令，约 360 毫秒后复查窗口是否仍最小化、消息队列是否响应、前台与用户操作是否变化，满足条件才使用一次 ShowWindowAsync 备用还原。跨线程最小化使用 ShowWindowAsync。若单窗口应用销毁并重建窗口，只有进程、线程、窗口类、显示器全部匹配且候选唯一时才跟随新窗口。

当系统拒绝首次请求时，Dock 通过异步 WM_NULL 等待应用处理消息。仅在收到当前点击的回调后，才可按相同条件补试，最迟 900 毫秒。超过期限或收到新点击后，旧回调失效。若前台尚未确定或窗口仍最小化，最晚约 1100 毫秒只读确认一次。目标位于前台时还抽查五个点，若均被同一无关窗口遮挡，不执行最小化，也不取消其他应用的置顶。

click_guard.rs 在现有按键观察线程上短暂监听鼠标按钮与滚轮，约 950 毫秒后解除。只判断是否有新操作，移动指针不取消补试。监听不可用时用系统的最后输入时间做保守判断。连续点击时，旧请求不能覆盖新请求的验证计时器，已启用的监听器会区分鼠标移动和新操作。click_status.rs 在后台合并已排队的日志事件，每批最多 64 条。写入将超过 16 KiB 时，从新文件头开始写这一批。只记录事件序号和结果，不记录应用名、窗口标题、窗口句柄、键值或鼠标位置，不上传。

诊断时先看 press 后是否有 release。capture-lost 表示鼠标捕获被中断，window-picker 表示出现多窗口选择，window-gone 表示目标窗口消失，cloaked 表示系统隐藏了窗口。retry 表示执行了一次补试，new-input 表示检测到新操作，blocked-by-topmost 表示置顶遮挡。foreground 表示前台检查通过，not-foreground-after-retry 表示补试仍然没有切到目标窗口。 requested 表示系统接受请求，request-rejected 表示首次请求被拒绝。queue-ready 表示应用已响应，queue-timeout 表示在时限内没有收到响应。focus-target 和 focus-back 分别表示系统通知目标和原窗口到了前台，intermediate-foreground 表示首次复查时另有窗口在前台。click-activated 表示点击使 Dock 短暂得到前台。restore-command 和 restore-fallback 分别标记首次还原命令和备用还原。release-replaced 和 window-replaced 表示按下期间或请求后更换了窗口。

## 验证

在 Windows x64 的 MSVC 环境中运行以下命令。第二条需要本地未锁屏会话、DWM 和系统透明效果，测试会短暂显示窗口。脚本自动枚举桌面用例，逐个启动独立的测试进程，避免前一个测试销毁窗口后丢失前台权限。任何用例失败或没有实际运行都会报错。

```powershell
cargo test --locked --workspace -- --test-threads=1
.\scripts\test-dock-desktop.ps1
.\scripts\build-pure-dock.ps1
```

跨进程用例会启动第二个测试进程，检查普通权限下应用切到前台、最小化和还原后的窗口状态。它直接调用点击处理函数，不模拟物理鼠标。管理员窗口在前台、其他程序锁定焦点和不同权限之间的切换仍需单独验证。

主栏回归检查时，用其他普通窗口盖住待测应用。按下应用图标，向上移动 6 个物理像素后在同一图标内松开。确认主窗口到达前台且排序文件未改动。悬停至预览出现，检查放大图标上沿是否仍可点击。另测拖动到相邻位置并移回。用独立窗口在目标激活后约 60 毫秒弹出，约 250 毫秒后切回原前台，确认 Dock 只补试一次。如果用户点击了其他窗口，确认 Dock 不再抢回焦点。

在独立测试程序中用 LockSetForegroundWindow 临时限制主动切换，设置自动解除计时器。分别在移入图标后立即点击、停留再点击，检查目标窗口句柄及最小化状态。另用自定义窗口分别忽略直接还原和系统还原命令，确认两者均可恢复，用户中途切换窗口时取消补试。

运行 `cargo test --locked -p topbar compositor_tracks_background -- --ignored --nocapture` 单独验证实时模糊。测试保持 Dock 前景静止，在红蓝、绿白两组背景间切换，检查同一帧内各层是否更新、中央渐变和两端颜色是否正确、四个外角是否保持清晰。默认测试 320 × 80 像素，主屏宽度至少为 1320 像素时还会测试 1200 × 56 像素。

发布前分别测试单栏、共存、退出与异常终止，确认 Explorer 桌面不被覆盖。校验 `target/dist` 中安装包和便携程序的产品版本、嵌入内容与 SHA-256。
