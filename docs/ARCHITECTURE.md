# WinRust（桌面整理 & 液态毛玻璃 Dock 增强版）技术架构与开发文档

> **上游来源与原作者声明**
>
> 本项目 Fork 自 **[@Lemxy](https://github.com/Lemxy)** 的开源项目 **[Lemxy/WinRust](https://github.com/Lemxy/WinRust)**（基于提交 `c46def6`，v0.8.1）。  
> 原项目核心安装框架、多语言引擎、NTFS MFT 搜索、任务管理器、资源管理器、轻量设置、内核优化及精简组件均由原作者 `@Lemxy` 与上游贡献者（见 [CONTRIBUTORS.md](../CONTRIBUTORS.md)）编写。  
> 本分支（**[Oscar9527/WinRust](https://github.com/Oscar9527/WinRust)**）在此基础上深度新增 **桌面整理分区盒子（Desktop Organizer / Fences）**、**Apple Liquid Glass 实时液态毛玻璃与 macOS 风格 Dock**、**Telegram 风格控制中心与 Win11 贴片开始菜单**、**macOS 音量 HUD**，并系统修复了 UWP/MSIX 启动、游戏内 Win 键、多屏坐标漂移及 Win10/Win11 兼容性问题。  
> 本项目继续遵循原仓库双许可证 **[MIT](../LICENSE-MIT) / [Apache-2.0](../LICENSE-APACHE)**。完整的二次开发变更记录请查阅 **[FORK_CHANGES.md](FORK_CHANGES.md)**。

---

## 目录

1. [项目定位与设计哲学](#1-项目定位与设计哲学)
2. [系统整体架构图](#2-系统整体架构图)
3. [Workspace 目录与 15 个 Crate 详解](#3-workspace-目录与-15-个-crate-详解)
4. [共享基础层（winrust-common）](#4-共享基础层winrust-common)
5. [任务栏、Dock 与液态毛玻璃渲染引擎（plugins/topbar）](#5-任务栏dock-与液态毛玻璃渲染引擎pluginstopbar)
6. [文件管理器与桌面整理分区引擎（plugins/rust-explorer）](#6-文件管理器与桌面整理分区引擎pluginsrust-explorer)
7. [安装器、备份恢复、CLI 与自动更新（plugin-launcher）](#7-安装器备份恢复cli-与自动更新plugin-launcher)
8. [配置持久化清单与跨进程同步协议](#8-配置持久化清单与跨进程同步协议)
9. [构建、测试与二次开发指南](#9-构建测试与二次开发指南)
10. [常见问题与紧急恢复手册](#10-常见问题与紧急恢复手册)

---

## 1. 项目定位与设计哲学

WinRust 是一套纯 Rust + 原生 Win32 API 构建的 Windows 10 / 11（x64）桌面外壳与系统增强套件，零 `.NET`、零 Electron、零 WebView 依赖：

- **原生 Win32 + GDI/GDI+ 渲染**：直接操作 Win32 消息循环、`UpdateLayeredWindow`（32bpp PARGB 预乘 Alpha）与无锁/低开销自绘。
- **单一打包分发**：安装器 `plugin-launcher.exe`（发布产物重命名为 `WinRust-DesktopOrganizer.exe`）通过 `build.rs` 与 `payload.txt` 将 13 个插件 `.exe` 内嵌为静态字节表，单文件即可完成安装、更新与回滚。
- **可逆修改原则**：替换 Explorer 外壳、重定向 Taskmgr、禁用 Windows Search 或修改注册表/服务启动项前均保存原值快照，支持单插件卸载与“全部移除”还原。
- **跨进程共享配置与热生效**：通过 `winrust-common` 统一管理主题样式、语言、字体、自动隐藏与桌面行为配置，写入后向系统广播窗口消息 `HWND_BROADCAST`，所有运行中组件 1 秒内无重启热切换。

---

## 2. 系统整体架构图

```mermaid
flowchart TD
    Installer["plugin-launcher.exe / WinRust-DesktopOrganizer.exe<br/>(GUI + CLI + Ed25519 自更新)"]
    Common["common (winrust-common)<br/>t!/tf! 多语言 | 样式配置双写 | launch 非提权/UWP | MFT/注册表/内存"]
    ReShell["reshell.exe (ReShell)<br/>桌面快捷键守护 + Explorer 安全网"]

    subgraph ShellLayer["桌面外壳运行层"]
        Topbar["topbar.exe<br/>Dock/任务栏 | 实时液态毛玻璃 | Flyout 面板 | macOS 音量 HUD | Shell_TrayWnd"]
        Desk["rust-explorer.exe --desktop<br/>桌面图标接管 | fences 桌面整理分区盒 | Portal 文件夹映射"]
        RsShell["rs-shell.exe<br/>打开文件夹请求拦截与 Shell 转发"]
    end

    subgraph ToolLayer["文件 / 搜索 / 系统工具层"]
        Explorer["rust-explorer.exe<br/>多标签页资源管理器 + 多线程复制 + ZIP/7z"]
        Search["rs.exe + rs-launcher.exe<br/>NTFS MFT 毫秒级全盘索引与 Alt+Space 启动器"]
        TaskMgr["Task manager.exe (rtaskmgr-win32)<br/>进程/启动项/DPC延迟/加速配置"]
        Settings["rust-settings.exe<br/>原生系统设置 + 右键菜单管理"]
        Utils["wiztree / photoview / rs-du / debloat / purge"]
    end

    Installer -->|提取 payload 并安装/备份| ShellLayer
    Installer -->|提取 payload 并安装/备份| ToolLayer
    Installer -->|安装快捷键守护| ReShell
    Common --> Installer
    Common --> ShellLayer
    Common --> ToolLayer
    Topbar <-->|HWND_BROADCAST 配置热同步| Desk
    Topbar -->|Win+E / Win+R / Win+I / Win+S| ToolLayer
    ReShell -->|监控 topbar 存活| Topbar
    Desk -->|文件夹/Portal 激活| Explorer
```

---

## 3. Workspace 目录与 15 个 Crate 详解

根 `Cargo.toml` 组织了 13 个 workspace 成员（统一共享 `Cargo.lock` 与 `target/`）和 2 个独立构建成员（需 `panic = "unwind"`）：

| Crate / 目录 | 输出二进制 | 作用域与核心职责 |
|---|---|---|
| 根目录 `.` (`plugin-launcher`) | `plugin-launcher.exe`（发布版 `WinRust-DesktopOrganizer.exe`） | 安装器主程序，含 Win32 UI (`src/ui.rs`)、CLI (`src/cli.rs`)、组件选择 (`src/selection.rs`)、安装/备份/回滚逻辑 (`src/install/*`)、Ed25519 自动更新器 (`src/update/*`) |
| `common` (`winrust-common`) | 库 crate | 共享基础设施：多语言宏 `t!`/`tf!`、样式与双写配置 (`style.rs`)、非提权与 UWP/AppExecLink 启动 (`launch.rs`)、壁纸读取与缩放 (`wallpaper.rs`)、桌面窗口识别 (`desktop.rs`)、游戏效率模式 (`eco.rs`)、内存备用列表清理 (`mem.rs`)、模组引擎 (`mods.rs`)、MFT 读取 (`mft.rs`)、注册表/服务快照 (`reg.rs`, `svc.rs`) |
| `ReShell` | `reshell.exe` | 随 `topbar` 安装的轻量后台守护与热键处理器（`Win+D`/`Win+E`/`Win+I`/`Win+Ctrl+1..3` 等），当 `topbar` 异常退出时自动拉起系统 `explorer.exe` 避免无桌面 |
| `plugins/topbar` | `topbar.exe` | 任务栏与 macOS Dock 核心进程：主栏与侧边栏、多显示器副栏 (`second.rs`)、飞出控制中心/开始菜单/Wi-Fi/日历 (`fly.rs`)、设置界面 (`settings.rs`)、CoreAudio 音量与输出设备枚举 (`status.rs`)、macOS 音量 HUD (`volhud.rs`)、缩略图预览 (`thumbs.rs`)、托盘托管 (`tray.rs`)、快捷键钩子 (`run.rs`)、通知聚合 (`notif.rs`)、剪贴板历史 (`hist.rs`)、区域截图 (`shot.rs`)、小组件 (`widgets.rs`) |
| `plugins/rust-explorer` | `rust-explorer.exe` | 多标签页资源管理器与桌面整理引擎：左侧栏与详情 Marquee 框选 (`ui.rs`)、回收站 (`recycle.rs`)、多线程复制与 7z/ZIP (`jobs.rs`, `zipx.rs`)、媒体预览 (`preview.rs`)、桌面网格 (`desk.rs`)、桌面整理分区盒子 (`fences/{mod,model,portal,render,rules,window}.rs`) |
| `plugins/rs-shell` | `rs-shell.exe` | 外壳拦截组件，将系统“打开文件夹”请求路由至 `rust-explorer` |
| `plugins/rtaskmgr-win32` | `Task manager.exe` | 原生 Win32 任务管理器：进程监控、启动项耗时分析、DPC 延迟诊断、内存清理及游戏/工作加速策略 |
| `plugins/rust-settings` | `rust-settings.exe` | 替代 Windows 设置：显示器拖动排布、多适配器 Wi-Fi/VPN/代理/热点、分应用音量、右键菜单裁剪 |
| `plugins/rs-du` | `rs-du.exe` | 高速 NTFS 磁盘分析与清理工具（`opt-level = 3`） |
| `plugins/wiztree` | `wiztree.exe` | 基于 MFT 的磁盘空间可视化占用图工具（“WinRust Disk”） |
| `plugins/photoview` | `photoview.exe` | 轻量极速图片查看器（双击/滚轮缩放、`F` 键适应屏幕） |
| `plugins/debloat` | `debloat.exe` | 可逆关闭系统遥测、Copilot、Recall、开始菜单广告及后台 Edge |
| `plugins/purge` | `purge.exe` | 不可逆清理内置捆绑 UWP 应用（仅 CLI `--yes` 生效） |
| `tools/winrust-sign` | `winrust-sign.exe` | 发布清单与社区模组 Ed25519 签名工具 |
| `plugins/rust-search` *(excluded)* | `rs.exe`, `rs-launcher.exe` | 常驻 NTFS MFT 索引服务与 `Alt+Space` / `Win+S` / `Win+R` 全局启动器；需 `panic = "unwind"` 保护服务线程，单独构建 |
| `plugins/chrome-rs` *(excluded)* | — | 多进程/异常隔离组件，需 `panic = "unwind"` 单独构建 |

> 根目录 `Cargo.toml` 为 `topbar`、`rust-explorer`、`winrust-common` 与 `rs-du` 单独配置了 `opt-level = 3`（配合全局 `lto = true`、`codegen-units = 1`、`strip = true`），保证图形渲染与文件系统枚举的极致运行效率。

---

## 4. 共享基础层（winrust-common）

### 4.1 国际化引擎（`common/src/lib.rs`）
- 支持 `En`、`Ru`、`Ja`、`Pt`、`Zh`、`Cs` 6 种语言，通过编译期宏 `t!(ru, en, ja: ..., pt: ..., zh: ...)` 与格式化宏 `tf!(...)` 零分配切换。
- 选择保存在 `lang.txt`，运行期每秒或收到广播消息后重载。

### 4.2 样式与双写配置机制（`common/src/style.rs`）
在 Windows 上，`%ProgramData%\WinRust\` 通常需要管理员权限写入，而部分安装场景下配置窗口可能以普通权限运行或 `%ProgramData%` 存在只读 ACL 保护。为此 `style.rs` 实现了**双写时间戳优先读取机制**：
- `cfg_dirs(name)` 同时指向 `%ProgramData%\WinRust\<name>` 与 `%APPDATA%\WinRust\<name>`。
- `write_cfg(name, val)` 同步尝试写入两处位置（任一成功即生效）。
- `read_cfg(name)` 通过 `pick_newer_cfg` 对比两处文件修改时间（`mtime`），当时间戳相同时优先采用用户可写的 `%APPDATA%` 副本。
- 管理的配置项包括：
  - `Style` 枚举（10 种主题：`Normal`, `Terminal`, `Dock`, `Glass`, `Clear`, `Tiling`, `Road`, `Ruby`, `Win98`, `Win7`）
  - `AutoHide` 枚举（3 模式：`Off`, `Always`, `Smart`）
  - 界面字体 `ui_font_choice()`（自动探测已安装字体，按 `PingFang SC` → `苹方-简` → `Noto Sans SC` → `Microsoft YaHei UI` → `Segoe UI` 优先级选取）
  - 开关 `desk_dblclick_hide()`（双击桌面空白处隐藏/显示图标，默认 `false`）
  - 外观列表、自定义调色板（7 色槽）、任务栏位置与尺寸、Alt+Tab 按显示器隔离等。

### 4.3 应用启动、权限降级与 UWP/MSIX 兼容（`common/src/launch.rs`）
由于 `topbar` 在接管系统任务栏或以管理员权限启动时位于高权限令牌上下文，直接调用 `CreateProcess` 会让子进程错误继承管理员权限（导致拖放失效、部分应用白屏如熊猫网络）或无法直接启动商店应用（如 `ChatGPT` UWP/MSIX）。`launch.rs` 提供完整的多级降级与别名解析引擎：
1. **桌面会话非提权启动（`as_session_user` / `spawn_unelevated`）**：枚举当前活动桌面用户进程（优先 `explorer.exe` 等非提权交互进程）复制其降权主令牌，通过 `CreateEnvironmentBlock` 构造标准用户环境变量并调用 `CreateProcessWithTokenW`；遇到需 UAC 提权的程序（`ERROR_ELEVATION_REQUIRED = 740`）再交由外壳触发正规提权弹窗。
2. **App Execution Alias 重解析点解析（`app_exec_link_aumid`）**：读取 `%LOCALAPPDATA%\Microsoft\WindowsApps\*.exe` 的 `IO_REPARSE_TAG_APPEXECLINK`（`0x8000_001B`）重解析点负载，解析出 `(package_family, aumid, target_exe)`，解决直接运行占位 exe 无效的问题。
3. **Packaged 应用与参数隔离启动（`program_with_args` / `open_shell_item`）**：支持 `shell:AppsFolder\<AUMID>` 路径解析、`build_cmdline` 精确转义引号、工作目录自动回退至程序父目录或 `%USERPROFILE%`，并与 `topbar` 中的 `IApplicationActivationManager` 进程内/降权代理协同激活商店应用。

---

## 5. 任务栏、Dock 与液态毛玻璃渲染引擎（plugins/topbar）

### 5.1 `UpdateLayeredWindow` + SDF 胶囊渲染管线（`plugins/topbar/src/main.rs`）
为消除 Win11 系统圆角白边与传统 GDI 1-bit `SetWindowRgn` 的锯齿毛边，`Style::Dock`、`Style::Glass` 与 `Style::Clear` 采用 **32bpp 预乘 Alpha（PARGB）离屏 DIBSurface + `UpdateLayeredWindow`**，且全屏居中 Dock 外围留出透明点击穿透缓冲区 `dock_pad()`（`64/52/64/14` px），用于承载柔和外阴影与图标越界波浪放大：
- **解析距离场抗锯齿**：`sdf_capsule` / `sdf_rounded_rect` 计算每个像素到胶囊边界的有符号距离与单位法向量 `(d, nx, ny)`，实现亚像素级平滑边缘、顶部折射高光带、方向性玻璃边缘高光（`spec_a`）及高斯衰减外阴影。
- **GDI+ 文字与自愈提交**：通过 `FRAME_GP`（`TextRenderingHintAntiAlias`）绘制所有字体并在 `commit_pargb_frame` 中检测 `UpdateLayeredWindow` 返回值；若 `WS_EX_LAYERED` 状态在显示器热插拔/锁屏后失效，自动重建分层属性并重试提交。

### 5.2 主屏横向毛玻璃 Dock 的实时背景

`plugins/topbar/src/native_glass.rs` 在图标窗口后放置一个鼠标穿透、不激活的合成窗口。Windows 10 使用 DWM 背景模糊，Windows 11 尝试使用 Acrylic。前景窗口绘制浅色半透明底、深色文字、圆角高光、阴影与图标。背后的窗口移动时由系统更新模糊，Dock 无需重新抓图或混合旧帧。合成窗口跟随悬停时的宽度变化，自动隐藏时同步隐藏，退出主题时销毁。

系统合成可用时，主屏横向 Dock 停用 `PrintWindow` 采集线程。远程桌面、关闭系统透明效果、原生接口不可用或创建失败时使用下方的软件路径。部分合成器忽略窗口的圆角裁剪，因此按胶囊半径计算内接矩形，保证整个模糊层都在胶囊内。两端弧形区域保留半透明前景，原生模糊不覆盖最外侧的弧尖。

在已解锁且启用透明效果的本地桌面上，可运行 `cargo test -p topbar compositor_tracks -- --ignored --nocapture`。测试只绘制一次前景，再交替改变底层窗口的颜色，检查四角外的高反差标记、交界处的混色、背景更新、窗口层级、尺寸变化和隐藏行为。

#### 软件兼容路径（`run_live_capture_worker`）

后台线程采集 Dock 后方的窗口，用互斥锁保护最新帧，通过窗口消息通知界面重绘。胶囊直边按行复用距离、法向量和阴影计算结果，圆角保留逐像素计算。
1. **自适应采样间隔（`live_cap_wait_ms`）**
   - 画面变化后的 300 毫秒内，每轮等待 45 毫秒。窗口切换等事件可以提前唤醒采集线程。
   - 背后有静止窗口时，每轮等待 360 毫秒。窗口刚移开时，下一轮只等待 45 毫秒以确认变化。
   - 仅显示静态壁纸时，每轮等待 500 毫秒，跳过 `PrintWindow`。壁纸缓存每秒最多检查一次文件变化，收到系统壁纸变更消息后立即失效。
2. **干扰窗口过滤（`collect_overlapping_windows`）**：跳过不可见/最小化/无响应/DWM Cloak 窗口、`WS_EX_TRANSPARENT` 透明点击穿透层、Shell 切换器与 `SysShadow`、`tooltips_class32`、`#32768` 菜单、`IME`、`MSCTFIME UI`、`EdgeUiInputWndClass` 等浮层。
3. **哨兵空白判定与防闪烁状态机**：
   - 调用 `PrintWindow(w, dc, 2)`（`PW_RENDERFULLCONTENT`）前先以 `PRINT_SENTINEL = 0xFE5A_A55A` 填充目标条带区域；`composite_window_into_strip_with_sentinel` 仅跳过未绘制的 `PRINT_SENTINEL` 像素，从而让纯黑/深色应用窗口（`RGB(0,0,0)`）也能被准确采样而不会被误判为空白。
   - 若存在重叠窗口但 `PrintWindow` 瞬时失败，保留上一帧 `LIVE_READY` 不回闪壁纸；连续 2 帧（`empty_streak >= 2`）确认无重叠窗口后才切回壁纸。
4. **帧间 EMA 平滑与自适应文字对比度**：
   - 逐字节比较半分辨率背景条带，内容改变时再将宽高各减半。`dock_blur::blur` 依次用半径 2、3、2 做三轮可分离盒式模糊。壁纸缓存仍在半分辨率下使用半径 5，两者的屏幕模糊范围接近。
   - 实时背景与壁纸的饱和度系数均为 1.18。`blend_bgra_ema` 每次混入 60% 的新帧，画面静止后再用两帧收敛。
   - `paint_glass_pixels` 计算采样区平均亮度并经 `GLASS_LUMA_EMA`（`0.65 * prev + 0.35 * avg`）和宽迟滞区间 `128.0..162.0`（`glass_dark_from_luma`）得出黑白字决策，再通过 `step_glass_dark_t`（`160ms` 线性渐变）平滑过渡 `bar_ink()` / `bar_dim()`。

### 5.3 Dock 波浪放大与去抖、图标紧凑度及布局控制
- **macOS 风格波浪放大（`compute_dock_wave`）**：仅对应用程序图标与分隔区应用正弦高斯波峰放大，放大倍率最高 `1.88x`（可在半径与紧凑度间协同缩放）；以鼠标悬停图标中心为锚点向左右对称推开相邻按钮，内侧平滑滑动时胶囊宽度无抖动。
- **滑动去抖（`debounce_mag_target`）**：过滤光标在相邻图标缝隙间的微小像素震颤，保持 Dock 胶囊视觉稳固。
- **自适应宽度与用户可调参数**：`dock_ideal_width` 按实际内容自适应收紧胶囊，消除长空白；支持「Dock 水平位置（靠左/居中/靠右）」、「Dock 边缘距离（0..12px）」与「图标紧凑度滑块（0..100%）」。

### 5.4 三模式自动隐藏、防消失自愈与游戏热键修复
- **三模式自动隐藏（`AutoHide`）**：支持「关闭 (`Off`)」、「窗口遮挡时 (`Smart`)」与「始终自动隐藏 (`Always`)」，并支持鼠标触碰主屏幕最底/顶 2px 边缘唤醒隐藏栏。
- **底栏自愈守护**：`keep_in_place` 在每秒及状态变化时检测隐身、被其他普通/置顶窗口遮盖（`is_bar_buried`）或尺寸错位并恢复 `HWND_TOPMOST`；`recover_after_display_reset` 处理 `WM_DISPLAYCHANGE`、`WM_DWMCOMPOSITIONCHANGED` 与电源唤醒重绘；全屏判定显式排除桌面、Fences 与悬浮层类避免误隐藏。
- **游戏内 Win 键恢复（`plugins/topbar/src/run.rs`）**：优化底层键盘钩子 `kb_hook` 与 `VK_LWIN` / `VK_RWIN` 拦截放行逻辑及 `only_a_released_win_key_is_stuck` 状态追踪，修复全屏/无边框游戏下 Win 键失效问题，同时保持 Alt+Tab 与游戏鼠标解锁稳定。
- **防图标字体泄漏**：当字体绘制路径切到图标字形（`Segoe Fluent Icons` / `Segoe MDL2 Assets`）后显式恢复正常 UI 字体，杜绝 `CHS` 输入法标签等正常文本变成方框（tofu glyphs）。

### 5.5 Flyout 面板（`fly.rs`）、音量引擎（`status.rs`）与 macOS HUD（`volhud.rs`）
- **Win11 贴片网格开始菜单**：按固定应用（`Pinned`，支持点击星标/菜单置顶、拖拽排序与分页）+ 推荐/常用应用两段式 Bento 卡片排布；集成宽搜索框及 IME 候选窗精准锚定（`ime_anchor`，修复输入法飘向屏幕左上角 Bug）。
- **Telegram 风格快速设置控制中心**：顶部 Wi-Fi / 蓝牙 Hero 状态卡、4+3 语义彩色圆形开关、14px 纤细胶囊亮度/音量滑块、媒体控制卡片，并内嵌可实时切换系统的 **声音输出设备列表**（`list_audio_outputs` / `set_default_audio_output`）。
- **全端点 CoreAudio 音量联动（`status.rs`）**：同步控制默认多媒体与通信音频端点（`eMultimedia` / `eConsole` / `eCommunications`），解决快捷键改音量仅 UI 动但实际系统音量不变的问题。
- **Apple macOS 风格音量 HUD（`volhud.rs`）**：独立无焦点点击穿透窗体（`topbar_volhud`，`168×168` PARGB 圆角矩形），GDI+ 矢量扬声器与静音斜线、16 段音量格子、110ms 淡入 / 1350ms 停留 / 260ms 淡出。

---

## 6. 文件管理器与桌面整理分区引擎（plugins/rust-explorer）

### 6.1 桌面整理分区盒子（`plugins/rust-explorer/src/fences/`）
当 `rust-explorer.exe --desktop` 接管 Windows 桌面（`Progman`/`WorkerW` 上的 `SysListView32`）时，自动加载约 6,176 行的 `fences/` 引擎：

| 模块文件 | 行数 | 职责 |
|---|---:|---|
| `fences/mod.rs` | 1,025 | 生命周期初始化 (`init`)、桌面图标行分流 (`partition_desktop_rows`)、桌面右键「桌面整理」子菜单及多显示器几何自适应检测 |
| `fences/model.rs` | 709 | 数据模型（`Fence`, `FenceKind::{Virtual, Portal}`, `FenceStyle`, `GlobalOpts`, `RuleCat`）、纯文本 `fences.conf` 解析/原子写入、`layout.snap` 整理前快照备份 |
| `fences/rules.rs` | 442 | 智能一键整理引擎：扩展名自动分类（应用/文档/图片/音视频/压缩包/文件夹）、无重叠矩形装箱、边缘/盒子吸附 (`snap_rect`) 与多屏越界拉回 (`clamp_rect`) |
| `fences/portal.rs` | 132 | 「文件夹映射（Portal）」：实时枚举任意本地文件夹并通过可中断 `FindFirstChangeNotificationW` + 事件句柄后台监听目录变动自动刷新 |
| `fences/render.rs` | 1,159 | 零拷贝 32bpp PARGB GDI+ 渲染与图标句柄缓存 (`hicon_to_pargb`)、毛玻璃质感渐变标题栏、视图切换与圆角抗锯齿 |
| `fences/window.rs` | 2,709 | 子窗口类 `RxFence` 与引导线 `RxFenceGuide`：8 方向拖拽缩放、标题栏双行/自定义背景透明度、卷起（Roll-up）与悬停展开动画、内联 `EDIT` 重命名（支持空标题）、多选框选与滚轮滚动、OLE `IDropTarget` 拖入/拖出桌面互通、单选框焦点丢失自动清除 |

- **双击桌面隐藏图标开关**：提供全局开关 `winrust_common::style::desk_dblclick_hide()`，**默认关闭**，可在桌面右键「桌面整理 → 双击桌面空白处隐藏/显示」或「任务栏设置 → 窗口 → 双击桌面空白处隐藏/显示图标」双向控制。
- **多屏重启位置保护**：基于主工作区相对偏移量与 `on_display_or_workarea_changed` 自动校验，解决重启或开机后桌面盒子位置偏移的问题。

### 6.2 文件管理器增强（`plugins/rust-explorer/src/ui.rs`, `recycle.rs`, `main.rs`）
- **详细信息视图留白与弹性框选（Marquee）**：在文件列表左侧预留 `LEFT_GUTTER = 18` px、右侧按工作区预留拉框留白gutter，区分空白区点击与文件名精确命中（`classify_details_click`），支持空白处拖拽矩形套索多选与边缘自动滚屏（`marquee_scroll_delta`）。
- **浅色/深色原生滚动条适配**：按 `win10_and_win11_theme_mapping`（Win11 `PreferredAppMode::AllowDark/ForceLight` + `SetWindowTheme(..., "Explorer"/"DarkMode_Explorer")`）自动切换列表与滚动条主题，修复浅色主题下滚动条变黑的违和感。

---

## 7. 安装器、备份恢复、CLI 与自动更新（plugin-launcher）

- **GUI 与 CLI 共用核心逻辑**：`src/ui.rs` 与 `src/cli.rs` 调用完全相同的 `src/install/*` 函数对。
- **安装器模式**：
  - **Express（一键推荐）**：安装 `rust-search`、`rtaskmgr-win32`、`topbar`（含 `reshell`、`rs-du`）、`rust-settings`、`wiztree`、`photoview`。
  - **Custom（自定义）**：可独立勾选 `rust-explorer`（替换 Explorer 外壳并启用桌面整理引擎）或 `rust-explorer-app`（仅独立文件管理器）。
  - **15 分钟免安装试用（`try`）**：从临时目录运行任务栏与开始菜单，退出后自动恢复系统原状态。
- **CLI 命令速查（需管理员终端）**：
  ```powershell
  plugin-launcher list
  plugin-launcher install <plugin>... --yes    # 例：plugin-launcher install all rust-explorer --yes
  plugin-launcher update <plugin>|all
  plugin-launcher uninstall <plugin>
  plugin-launcher rollback --yes               # 全部移除并还原服务/注册表/外壳
  plugin-launcher try [minutes]
  plugin-launcher autoupdate
  ```
- **安全备份与签名校验**：安装 `rust-explorer` 时备份 `InventorySvc`、`DoSvc` 启动项、`svchost` 阈值与 `AutoRestartShell`；自动更新任务 `WinRust-update` 使用项目公钥 `update-key.pub` 验证 Ed25519 清单签名。

---

## 8. 配置持久化清单与跨进程同步协议

| 配置文件 | 存储路径 | 默认值 | 说明 |
|---|---|---|---|
| 主题样式 | `%ProgramData%\WinRust\style.txt` / `%APPDATA%\WinRust\style.txt` | `normal` | `normal`/`terminal`/`dock`/`glass`/`clear`/`tiling`/`road`/`ruby`/`win98`/`win7` |
| 界面语言 | `.../lang.txt` | 系统语言自动识别 | `en`/`ru`/`ja`/`pt`/`zh`/`cs` |
| 自动隐藏模式 | `.../autohide.txt` | `0` (`Off`) | `0` 关闭、`1` 始终自动隐藏、`2` 窗口遮挡时隐藏 |
| 界面字体 | `.../font.txt` | `auto` | 用户选择的 CJK/Sans UI 字体家族名称 |
| 双击桌面隐藏 | `.../desk-dblclick-hide.txt` | `0` (关闭) | `1`/`true` 开启，`0`/缺失为关闭 |
| 桌面盒子配置 | `%APPDATA%\WinRust\fences.conf` *(或同目录配置)* | 默认空表 | 纯文本分段存储 `[global]` 与 `[fence]` 盒子属性/Portal 路径 |
| 整理前布局快照 | 桌面配置同目录 `layout.snap` | — | 「一键整理桌面」前自动记录桌面图标与坐标以便恢复 |
| 托盘显示白名单 | `%APPDATA%\topbar-tray.txt` | — | 记录用户固定显示的托盘图标 |
| 安装与更新日志 | `%ProgramData%\plugin-launcher\install.log` | — | 安装、更新与 `autoupdate:` 审计日志 |

所有实时外观及共享开关修改后均调用 `PostMessageW(HWND_BROADCAST, winrust_common::style::msg(), 0, 0)`，`topbar` 与 `rust-explorer` 在收到消息后立即重读配置文件并重绘窗口。

---

## 9. 构建、测试与二次开发指南

### 9.1 环境要求
- Windows 10（19041 / 22H2+）或 Windows 11（x64）
- Rust 工具链（`1.85+` / Edition 2024，`x86_64-pc-windows-msvc`）

### 9.2 日常测试与构建命令
```powershell
# 运行共享层与核心桌面/任务栏单元测试（全部需 0 警告）
cargo test -p winrust-common
cargo test -p topbar
cargo test -p rust-explorer

# 全 workspace 测试 + 独立搜索测试
cargo test --workspace
cargo test --manifest-path plugins\rust-search\Cargo.toml

# 一键全量编译所有插件并打包 WinRust.exe / plugin-launcher.exe
powershell -ExecutionPolicy Bypass -File scripts\build-all.ps1

# 仅编译更新核心插件（topbar + rust-explorer）并复制进 payload\
cargo build -p topbar -p rust-explorer --release
Copy-Item -Force target\release\topbar.exe payload\topbar.exe
Copy-Item -Force target\release\rust-explorer.exe payload\rust-explorer.exe
```

> **提示**：当 `WinRust-DesktopOrganizer.exe` 正在运行测试或安装时，可使用独立构建目录 `--target-dir target-dist` 编译 `plugin-launcher` 以避免与正在执行的 exe 锁冲突。

### 9.3 `scripts/` 工具脚本一览
| 脚本 | 用途 |
|---|---|
| `build-all.ps1` | 构建全部插件 → 复制至 `payload\` → 构建最终安装器 |
| `build-plugins.ps1` | 仅重编全部插件到 `payload\`（不重编安装器） |
| `update-plugin.ps1 <plugin>` | 单插件快速重编译与管理员热重装 |
| `user-mode.ps1` / `dev-update.ps1` | 免 UAC 开发者模式（从 `%LOCALAPPDATA%` 叠加启动调试版） |
| `bench.ps1` | 运行文件搜索与任务管理器基准测试 |
| `publish.ps1` / `release.ps1` / `sign-mods.ps1` | 发布打包与模组签名脚本 |

---

## 10. 常见问题与紧急恢复手册

1. **意外出现无任务栏或黑屏桌面**  
   按 `Ctrl+Alt+Del` → 打开「任务管理器」→ 文件 → 运行新任务 → 输入 `explorer.exe` 即可恢复原生外壳；随后可重新运行安装器点击「更新」或「全部移除」。
2. **在多台电脑上恢复原生 Windows 外观**  
   直接运行 `WinRust-DesktopOrganizer.exe` 并点击首页 **「全部移除 / Remove WinRust」**（或使用命令行 `plugin-launcher rollback --yes`），所有被修改的服务、Taskmgr 重定向、Search 策略与任务栏都会自动还原。
3. **开启了自动隐藏但任务栏不自动隐藏 / 不再弹出**  
   在任务栏设置「位置与大小 → 自动隐藏任务栏」确认处于「始终自动隐藏」或「窗口遮挡时」；隐藏后将鼠标移至主显示器最底/顶 2px 边缘即可唤醒。
4. **如何开启或关闭“双击桌面空白处隐藏桌面图标”**  
   本 Fork 默认将其关闭以防误触；如需使用，可在 **任务栏设置 → 窗口 → 双击桌面空白处隐藏/显示图标** 或 **桌面右键 → 桌面整理 → 双击桌面空白处隐藏/显示** 随时开启。
5. **查看安装与更新诊断日志**  
   查看 `C:\ProgramData\plugin-launcher\install.log` 末尾记录，定位各组件安装成功或警告详情。
