# WinRust Dock 架构与验证

## 运行时

- `plugins/topbar` 是唯一的应用程序。主窗口负责绘制图标和文字，处理点击、窗口切换和悬停动画。`common` 提供样式、语言与 Windows 工具函数。
- `native_glass.rs` 将圆角区域划成互不重叠的矩形。中间使用一个合成面，两端按圆弧角度分段，由 DWM 更新背景。位置与窗口层级不变时复用现有表面。透明效果不可用时回退到软件路径。
- `native_taskbar.rs` 只标记并隐藏 Explorer 的任务栏窗口。独立等待进程在 Dock 结束后检查标记并恢复窗口。无需注册系统服务，不写入 Windows 的自动隐藏偏好。副屏只在有 Dock 时隐藏原生栏。
- 纯 Dock 的托盘箭头只显示 topbar_trayfly。overflow.rs 在打开面板时短暂创建不可见的 Shell_TrayWnd，广播 TaskbarCreated 请求应用重新注册，并将收到的 WM_COPYDATA 转交 Explorer。面板有可显示图标时，接收窗口在 1.2 秒后销毁，15 秒内复用结果。面板仍空时保留接收窗口多等 1 秒，若首次获取失败，在面板打开期间按 0.3、0.85、1.8 秒的间隔最多补试三次。识别到新的 Explorer 任务栏时清除冷却时间。关闭面板后定时器不再发起新请求。该方式无法完整复制 Windows 的图标排序和固定状态，也可能漏掉未响应的应用。
- `tools/pure-dock/SwitchDock.cs` 内嵌 Dock 和旧版托管配置块。仅清理标准旧安装时请求管理员权限。用户启动项为 `WinRustPureDock`，个人配置保存在用户数据目录。

单按 Win 的检测由 win_reveal.rs 处理。独立线程使用低级键盘钩子，只保留 Win 键和组合键状态，不保存输入内容，每个事件都继续传给系统。主线程识别开始菜单和搜索进程，临时覆盖全屏隐藏和自动隐藏。纯 Dock 不执行旧外壳的快捷键处理、最小化游戏或替换系统开始菜单。

## 窗口切换

主栏、预览、窗口菜单与副屏共用 app_click.rs。跨线程恢复和最小化使用 ShowWindowAsync。直接点击时不绑定其他进程的输入队列，也不向应用模拟 Alt。SetForegroundWindow 接受请求后，约 150 毫秒检查一次。如果出现了第三个窗口，先观察，不抢焦点。约 360 毫秒再确认结果。仅当原前台状态恢复、目标进程匹配且没有新操作时，才允许补试一次。原前台为空时也要求复查时仍为空。补试后约 180 毫秒检查结果。普通补试限于 500 毫秒内。

当系统拒绝首次请求时，Dock 通过异步 WM_NULL 等待应用处理消息。仅在收到当前点击的回调后，才可按相同条件补试，最迟 900 毫秒。超过期限或收到新点击后，旧回调失效。若前台尚未确定或窗口仍最小化，最晚约 1100 毫秒只读确认一次。目标位于前台时还抽查五个点，若均被同一无关窗口遮挡，不执行最小化，也不取消其他应用的置顶。

click_guard.rs 在现有按键观察线程上短暂监听鼠标按钮与滚轮，约 950 毫秒后解除。只判断是否有新操作，移动指针不取消补试。监听不可用时用系统的最后输入时间做保守判断。click_status.rs 在后台写入本地 Dock-click.log，约 16 KiB 后重新开始。只记录事件序号和结果，不记录应用名、窗口标题、窗口句柄、键值或鼠标位置，不上传。

诊断时先看 press 后是否有 release。capture-lost 表示鼠标捕获被中断，window-picker 表示出现多窗口选择，window-gone 表示目标窗口消失，cloaked 表示系统隐藏了窗口。retry 表示执行了一次补试，new-input 表示检测到新操作，blocked-by-topmost 表示置顶遮挡。foreground 表示前台检查通过，not-foreground-after-retry 表示补试仍然没有切到目标窗口。 requested 表示系统接受请求，request-rejected 表示首次请求被拒绝。queue-ready 表示应用已响应，queue-timeout 表示在时限内没有收到响应。focus-target 和 focus-back 分别表示系统通知目标和原窗口到了前台，intermediate-foreground 表示首次复查时另有窗口在前台。

## 验证

在 Windows x64 的 MSVC 环境中运行以下命令。第二条需要本地未锁屏会话、DWM 和系统透明效果，测试会短暂显示窗口。

```powershell
cargo test --locked --workspace
cargo test --locked -p topbar -- --ignored --test-threads=1
.\scripts\build-pure-dock.ps1
```

主栏回归检查时，用其他普通窗口盖住待测应用。按下应用图标，向上移动 6 个物理像素后在同一图标内松开。确认主窗口到达前台且排序文件未改动。悬停至预览出现，检查放大图标上沿是否仍可点击。另测拖动到相邻位置并移回。用独立窗口在目标激活后约 60 毫秒弹出，约 250 毫秒后切回原前台，确认 Dock 只补试一次。如果用户点击了其他窗口，确认 Dock 不再抢回焦点。

发布前在高对比背景上检查两端是否模糊、四个外角是否保持清晰。分别测试单栏、共存、退出与异常终止，确认 Explorer 桌面不被覆盖。校验 `target/dist` 中安装包和便携程序的产品版本、嵌入内容与 SHA-256。
