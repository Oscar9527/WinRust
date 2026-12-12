# 二次开发改动清单与原作者致谢（Fork Changelog）

## 一、原作者与上游基线声明

- **上游原始仓库**：[https://github.com/Lemxy/WinRust](https://github.com/Lemxy/WinRust)
- **原作者**：**[@Lemxy](https://github.com/Lemxy)** 及上游贡献者团队（详见 [CONTRIBUTORS.md](../CONTRIBUTORS.md)）
- **上游基线提交**：`c46def6`（2026-12-08，`v0.8.1`，基于 `v0.8.0` 增量更新至 `c46def6`）
- **本分支仓库**：[https://github.com/Oscar9527/WinRust](https://github.com/Oscar9527/WinRust)
- **开源协议**：严格延续上游 **[MIT](../LICENSE-MIT) / [Apache-2.0](../LICENSE-APACHE)** 双许可证，完整保留原仓库历史提交与版权信息。

---

## 二、文件变更总览

相比上游基线 `c46def6`（功能分支起自 `07b814d` 并变基对齐 `v0.8.1`），本 Fork 共新增 **7 个源码文件**（约 6,988 行）并增强修改 **19 个文件**：

### 新增核心文件
| 文件 | 行数 | 新增功能模块 |
|---|---:|---|
| [plugins/rust-explorer/src/fences/mod.rs](../plugins/rust-explorer/src/fences/mod.rs) | 1,025 | 桌面整理子系统入口、桌面图标分流、右键菜单及多屏自适应触发 |
| [plugins/rust-explorer/src/fences/model.rs](../plugins/rust-explorer/src/fences/model.rs) | 709 | 分区盒子/Portal 数据模型、`fences.conf` 持久化、`layout.snap` 整理前备份 |
| [plugins/rust-explorer/src/fences/rules.rs](../plugins/rust-explorer/src/fences/rules.rs) | 442 | 文件智能分类规则、无重叠自动装箱、吸附与多显示器越界拉回算法 |
| [plugins/rust-explorer/src/fences/portal.rs](../plugins/rust-explorer/src/fences/portal.rs) | 132 | 文件夹映射（Portal）目录枚举与事件驱动实时变动监听 |
| [plugins/rust-explorer/src/fences/render.rs](../plugins/rust-explorer/src/fences/render.rs) | 1,159 | `RxFence` 32bpp PARGB 离屏渲染、GDI+ 圆角毛玻璃质感与图标缓存 |
| [plugins/rust-explorer/src/fences/window.rs](../plugins/rust-explorer/src/fences/window.rs) | 2,709 | 分区窗体交互、8 方向缩放、卷起/悬停展开、内联编辑、多选与 OLE 拖放 |
| [plugins/topbar/src/volhud.rs](../plugins/topbar/src/volhud.rs) | 812 | Apple macOS 风格圆角毛玻璃音量 HUD 弹窗（`topbar_volhud`） |

### 重点修改文件
| 文件 | 变更量 | 核心改动摘要 |
|---|---:|---|
| [Cargo.toml](../Cargo.toml) | `+9` | 为 `topbar`、`rust-explorer`、`winrust-common` 开启 `opt-level = 3` 编译优化 |
| [common/src/style.rs](../common/src/style.rs) | `+390/-...` | 新增 `Style::Glass` / `Style::Clear`、`AutoHide` 三模式、UI 字体选择、双写配置 `%ProgramData%`+`%APPDATA%`、`desk_dblclick_hide` 共享开关 |
| [common/src/launch.rs](../common/src/launch.rs) | `+382/-...` | 修复高权限进程启动非提权用户程序、解析 `IO_REPARSE_TAG_APPEXECLINK` 存根与 UWP/MSIX 应用启动 |
| [common/src/wallpaper.rs](../common/src/wallpaper.rs) | `+5` | 公开 `source_path()` 供毛玻璃引擎同步系统壁纸 |
| [plugins/topbar/src/main.rs](../plugins/topbar/src/main.rs) | `+5,017/-...` | SDF 液态毛玻璃渲染、自适应高频实时背景采集、去抖波浪 Dock、三模式自动隐藏与防消失自愈 |
| [plugins/topbar/src/fly.rs](../plugins/topbar/src/fly.rs) | `+2,836/-...` | Win11 贴片网格开始菜单、Telegram 风格控制中心、音频输出切换面板、搜索框 IME 定位修复 |
| [plugins/topbar/src/settings.rs](../plugins/topbar/src/settings.rs) | `+184/-...` | Dock 水平对齐/边缘距/紧凑度滑块、UI 字体选择、三模式自动隐藏、双击桌面隐藏开关 |
| [plugins/topbar/src/status.rs](../plugins/topbar/src/status.rs) | `+327/-...` | 全角色 CoreAudio 端点联动控制与输出音频设备枚举/默认切换 |
| [plugins/topbar/src/thumbs.rs](../plugins/topbar/src/thumbs.rs) | `+78/-...` | 缩略图窗体图标缓存安全释放与 Alt+Tab 流畅度优化 |
| [plugins/topbar/src/run.rs](../plugins/topbar/src/run.rs) | `+19/-...` | 修复游戏内 `LWin`/`RWin` 键无法触发问题与系统音量同步回调 |
| [plugins/topbar/src/second.rs](../plugins/topbar/src/second.rs) | `+2` | 副屏任务栏 `WS_EX_TOPMOST` 自动恢复 |
| [plugins/topbar/src/tray.rs](../plugins/topbar/src/tray.rs) | `+5` | 更新/卸载托盘图标时同步清理图标缓存避免句柄泄漏 |
| [plugins/topbar/src/widgets.rs](../plugins/topbar/src/widgets.rs) | `+8` | 小组件适配毛玻璃背景对比度与动态前景色 |
| [plugins/rust-explorer/src/main.rs](../plugins/rust-explorer/src/main.rs) | `+221/-...` | 接入 `fences` 桌面整理钩子、修复 `dock_pad` 计算、图标缩放回调 |
| [plugins/rust-explorer/src/ui.rs](../plugins/rust-explorer/src/ui.rs) | `+1,045/-...` | 详细信息视图左右留白与 Marquee 矩形框选、浅/深色系统滚动条修复 |
| [plugins/rust-explorer/src/recycle.rs](../plugins/rust-explorer/src/recycle.rs) | `+14` | 回收站列表适配留白框选与边框视觉统一 |
| [plugins/rust-search/src/bin/rs-launcher.rs](../plugins/rust-search/src/bin/rs-launcher.rs) | `+16` | 优化图标加载并发与线程守卫 |

---

## 三、分模块详细新增与修复说明

### 1. macOS 风格 Dock 与 `Style::Glass` 液态毛玻璃渲染
- **真·椭圆/胶囊造型与去毛边**：放弃低锯齿矩形与 GDI 1-bit `SetWindowRgn`，采用 32bpp PARGB `UpdateLayeredWindow` + 解析圆角矩形/胶囊有符号距离场（SDF），消除 Win10/Win11 圆角毛边，支持浅/亮色系透明方案。
- **macOS 波浪放大与滑动去抖**：为「苹果毛玻璃」主题单独加入鼠标悬停波浪放大动画（最高 `1.88×`）并严格锁定悬停图标锚点，引入 `debounce_mag_target` 解决指针滑动时 Dock 小幅抖动，同时优化多显示器/高帧率掉帧。
- **可调节外观与位置**：
  - 支持 Dock **自适应内容宽度**（消除大屏下两侧大量留白）。
  - 在设置与右键菜单中提供 **Dock 水平对齐**（靠左/居中/靠右）、**Dock 边缘距离**（`0..12px`）、**图标紧凑度滑块**（`0..100%`）以及 **字体大小 / 界面字体** 选择。
  - 修复关机/重启按钮边框白线以及左区功能触发热区错位的问题。
- **实时背景采集与稳定取色引擎**：
  - 实现独立后台采样线程 `run_live_capture_worker`，摒弃仅取桌面壁纸的“伪毛玻璃”，改为实时叠加重叠窗口并应用统一的模糊半径与鲜艳度增强（避免不同界面下取色错误）。
  - 彻底绕开 Win10/Win11 下会导致经典 Win32 `HWND` 渲染成纯黑框的 `HostBackdropBrush` 路线，同时通过 `PRINT_SENTINEL`（区分纯黑窗口与未绘制区）、瞬时失败保帧、`empty_streak` 防闪回壁纸、干扰浮层过滤（`SysShadow`/`IME`/`tooltips_class32`/`#32768`）、`blend_bgra_ema` 帧间混帧与宽亮度迟滞（`128..162` + `GLASS_LUMA_EMA` + `160ms` 文字渐变）彻底稳住底部毛玻璃与前景文字颜色。

### 2. 桌面整理分区盒子（Desktop Organizer / `fences`）
- **分区盒与文件夹映射**：支持新建虚拟分区盒子与本地目录 Portal 映射、一键智能分类整理、恢复整理前布局快照，以及「全部锁定」「拖动吸附」「卷起/悬停自动展开」「列表/图标双视图切换」。
- **交互与 Bug 修复**：
  - 支持盒子内联重命名并正确持久化（修复重命名始终显示“新建格子”的问题，并支持空标题提交）。
  - 修复点击桌面外区域或失焦后选中框残留不消失的 Bug。
  - 改进相对工作区定位与显示变更重建（`on_display_or_workarea_changed`），修复开机/重启后整理盒子位置偏移。
  - **双击桌面空白处隐藏图标默认关闭并双向可配**：在 `winrust-common` 中新增 `desk_dblclick_hide()` 共享配置（默认关闭，防止日常误触），支持在「任务栏设置 → 窗口」与桌面右键「桌面整理」菜单中双向同步切换。

### 3. 开始菜单、控制中心与音量体验重做
- **Win11 贴片网格开始菜单**：重构为顶部搜索 + 「已固定」网格（支持置顶/拖动调整位置/增减删除）+ 「常用应用」卡片区；完整修复菜单显示不全与高对比度灰色文字不显眼问题；精确定位搜索框内输入法 `ime_anchor`（修复中文候选框飘向屏幕左上角 Bug）。
- **Telegram 风格快速设置 & 音频输出切换**：采用 Bento Hero 卡片 + 4+3 语义圆钮 + 14px 纤细胶囊滑块 + 媒体控制区，新增实时 **音频输出设备切换列表**。
- **Apple macOS 音量 HUD（`volhud.rs`）**：替换原生简陋的 `Volume 37%` 提示框，实现 GDI+ 矢量扬声器 + 16 段电平显示条 + 110ms/260ms 顺滑淡入淡出 HUD。
- **全端点音量同步**：联动更新系统全部活跃角色的 `IAudioEndpointVolume`，解决快捷键调节音量时界面数字变化但实际声音未变的问题。

### 4. 系统兼容、热键与稳定性全面修复
- **UWP / MSIX 应用与非提权启动修复**：通过 `common/src/launch.rs` 解析 `IO_REPARSE_TAG_APPEXECLINK` 并结合 `IApplicationActivationManager` 与桌面非提权用户令牌派发，修复 Win11 下点击 Dock 中 `ChatGPT` 无反应、熊猫网络等应用白屏及无法启动的问题。
- **任务栏自动隐藏权限与三模式完善**：采用 `%ProgramData%\WinRust\` + `%APPDATA%\WinRust\` 双写配置与时间戳合并解决只读权限失效导致“勾选了不自动隐藏但仍隐藏”的问题；恢复并扩展为「关闭 / 窗口遮挡时 / 始终自动隐藏」三模式，并补充屏幕 2px 边缘唤醒与右键菜单快捷切换。
- **游戏热键与底栏防消失**：修复游戏内 `Win` 键失灵问题；优化 Alt+Tab 切窗后自恢复隐藏逻辑与流畅度；增强 `commit_pargb_frame` 分层窗口自愈、`is_bar_buried` 置顶恢复与显示 reset 重建，彻底解决偶尔底栏消失的问题。
- **字体与字形细节**：优先支持 Apple PingFang SC / 思源黑体 / 微软雅黑 UI 选择；修复输入法状态栏 `CHS` 字体泄漏变成三个方框的 Bug。
- **文件管理器体验修复**：为详细信息视图增加左右框选留白（`LEFT_GUTTER` 与右侧留白 gutter）并恢复鼠标拉框多选，同时修复浅色主题下滚动条显示黑条的问题。

---

## 四、测试与构建验证记录

在最近一次全量构建前，核心改动模块均已通过本地测试与 Release 零警告编译：

- `cargo test -p winrust-common`：**43 passed; 0 failed**（0 警告）
- `cargo test -p topbar`：**100 passed; 0 failed**（0 警告）
- `cargo test -p rust-explorer`：**72 passed; 0 failed**（4 个既有的 `bench` / `live_zip` / `system_zip` 忽略项，0 警告）
- 发布版单文件安装器：`target/WinRust-DesktopOrganizer.exe`（`13,985,280` 字节，已内嵌新版 `topbar.exe`、`rust-explorer.exe` 等全部 payload）
