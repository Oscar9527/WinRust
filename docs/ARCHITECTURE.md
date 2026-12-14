# WinRust Dock 架构与验证

## 运行时

- `plugins/topbar` 是唯一的应用程序。主窗口负责绘制图标和文字，处理点击、窗口切换和悬停动画。`common` 提供样式、语言与 Windows 工具函数。
- `native_glass.rs` 将圆角区域划成互不重叠的矩形。中间使用一个合成面，两端按圆弧角度分段，由 DWM 更新背景。位置与窗口层级不变时复用现有表面。透明效果不可用时回退到软件路径。
- `native_taskbar.rs` 只标记并隐藏 Explorer 的任务栏窗口。独立等待进程在 Dock 结束后检查标记并恢复窗口。无需注册系统服务，不写入 Windows 的自动隐藏偏好。副屏只在有 Dock 时隐藏原生栏。
- 纯 Dock 的托盘箭头只显示 topbar_trayfly。overflow.rs 在打开面板时短暂创建不可见的 Shell_TrayWnd，广播 TaskbarCreated 请求应用重新注册，并将收到的 WM_COPYDATA 转交 Explorer。面板有可显示图标时，接收窗口在 1.2 秒后销毁，15 秒内复用结果。面板仍空时保留接收窗口多等 1 秒，若首次获取失败，在面板打开期间按 0.3、0.85、1.8 秒的间隔最多补试三次。识别到新的 Explorer 任务栏时清除冷却时间。关闭面板后定时器不再发起新请求。该方式无法完整复制 Windows 的图标排序和固定状态，也可能漏掉未响应的应用。
- `tools/pure-dock/SwitchDock.cs` 内嵌 Dock 和旧版托管配置块。仅清理标准旧安装时请求管理员权限。用户启动项为 `WinRustPureDock`，个人配置保存在用户数据目录。

单按 Win 的检测由 win_reveal.rs 处理。独立线程使用低级键盘钩子，只保留 Win 键和组合键状态，不保存输入内容，每个事件都继续传给系统。主线程识别开始菜单和搜索进程，临时覆盖全屏隐藏和自动隐藏。纯 Dock 不执行旧外壳的快捷键处理、最小化游戏或替换系统开始菜单。

主栏单窗口激活由 app_click.rs 在首次切换约 160 毫秒后复查。仅当焦点回到点击前的窗口、目标窗口仍属于原进程且没有新输入时，才额外切换一次。超过 500 毫秒的请求直接丢弃。再次点击会取消之前的等待。激活成功后不保留轮询定时器。

## 验证

在 Windows x64 的 MSVC 环境中运行以下命令。第二条需要本地未锁屏会话、DWM 和系统透明效果，测试会短暂显示窗口。

```powershell
cargo test --locked --workspace
cargo test --locked -p topbar -- --ignored --test-threads=1
.\scripts\build-pure-dock.ps1
```

发布前在高对比背景上检查两端是否模糊、四个外角是否保持清晰。分别测试单栏、共存、退出与异常终止，确认 Explorer 桌面不被覆盖。校验 `target/dist` 中安装包和便携程序的产品版本、嵌入内容与 SHA-256。
