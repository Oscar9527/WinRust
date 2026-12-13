<p align="center"><img src="assets/logo.svg" alt="WinRust" width="160"></p>

<h1 align="center">WinRust 独立 Dock</h1>

> [!NOTE]
> **原作者与上游项目声明**：本项目 Fork 自 **[@Lemxy](https://github.com/Lemxy)** 的开源项目 **[Lemxy/WinRust](https://github.com/Lemxy/WinRust)**（对齐上游提交 `c46def6`，v0.8.1），完整保留原作者版权、贡献者列表（[CONTRIBUTORS.md](CONTRIBUTORS.md)）与 **MIT / Apache-2.0** 双许可证。  
> **二次开发仓库**：**[Oscar9527/WinRust](https://github.com/Oscar9527/WinRust)** · 📖 **[完整项目架构文档](docs/ARCHITECTURE.md)** · 📝 **[二次开发全部改动清单](docs/FORK_CHANGES.md)**

独立版保留 Windows 桌面、图标、字体和文件夹窗口。纯 Dock 预览版与 Windows 原生任务栏共存。

[English](README.md) | [Русский](README.ru.md) | [日本語](README.ja.md) | [Português (Brasil)](README.pt-BR.md) | **简体中文**

<p align="center">
  <a href="https://github.com/Oscar9527/WinRust/releases"><img src="https://img.shields.io/github/v/release/Oscar9527/WinRust?style=for-the-badge&logo=github&label=fork%20release&color=B7410E" alt="Fork release"></a>
  <a href="https://github.com/Lemxy/WinRust"><img src="https://img.shields.io/badge/Upstream-Lemxy%2FWinRust-0078D4?style=for-the-badge&logo=github" alt="Upstream Lemxy/WinRust"></a>
  <a href="https://discord.gg/5H4r7kBsxP"><img src="https://img.shields.io/badge/Discord-join-5865F2?style=for-the-badge&logo=discord&logoColor=white" alt="Discord"></a>
</p>
<p align="center">
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-0078D4?style=flat-square" alt="Windows 10 | 11 x64">
  <img src="https://img.shields.io/badge/made%20with-Rust-B7410E?style=flat-square&logo=rust&logoColor=white" alt="Rust">
  <img src="https://img.shields.io/badge/no-.NET%20%C2%B7%20Electron-6E5494?style=flat-square" alt="No .NET, no Electron">
  <img src="https://img.shields.io/badge/license-MIT%20%7C%20Apache--2.0-555?style=flat-square" alt="License">
  <a href="https://github.com/Oscar9527/WinRust/stargazers"><img src="https://img.shields.io/github/stars/Oscar9527/WinRust?style=flat-square&logo=github&color=E3B341" alt="Stars"></a>
</p>

<p align="center">
  <a href="https://github.com/Oscar9527/WinRust/releases"><b>⬇ 下载独立 Dock 和旧版恢复工具</b></a> ·
  <a href="docs/ARCHITECTURE.md"><b>📖 项目架构文档</b></a> ·
  <a href="docs/FORK_CHANGES.md"><b>📝 二次开发改动</b></a> ·
  <a href="#安装">安装</a> ·
  <a href="#装了些什么">包含什么</a> ·
  <a href="https://github.com/Lemxy/WinRust">原仓库</a>
</p>

<p align="center"><img src="assets/th.jpg" alt="WinRust" width="480"></p>

## 纯 Dock 预览版 · Windows x64

- 已安装旧版的用户请双击 [WinRust-PureDock-Setup-v3.exe](https://github.com/Oscar9527/WinRust/releases/download/v0.8.1-oscar.4-preview.3/WinRust-PureDock-Setup-v3.exe)。确认后会停用当前用户标准安装路径下旧版 topbar 和 reshell 的启动任务，保留旧文件和配置。检测不到原生任务栏时仍可安装，保留正在运行的旧进程。如果提示下次登录切换，请保存工作后注销再登录。切换旧版时需要管理员确认。新版安装到 %LOCALAPPDATA%\WinRust\PureDock，并通过当前用户的 WinRustPureDock 启动项随登录运行。
- 只想试用时，先退出已有 Dock，再运行 [topbar.exe](https://github.com/Oscar9527/WinRust/releases/download/v0.8.1-oscar.4-preview.3/topbar.exe)。便携版不会清理旧启动项，也不会自行设置开机启动。
- 若旧版仍在接管 Windows 桌面，请先等文件操作结束，再运行 [WinRust-RestoreDesktop.exe](https://github.com/Oscar9527/WinRust/releases/download/v0.8.1-oscar.4-preview.3/WinRust-RestoreDesktop.exe)。已恢复 Windows 桌面的用户可跳过此步。

发布页中的三个程序均未签名。可对照 [SHA256SUMS.txt](https://github.com/Oscar9527/WinRust/releases/download/v0.8.1-oscar.4-preview.3/SHA256SUMS.txt) 校验。腾讯桌面整理的兼容性仍需在安装该软件的电脑上验证。

## 卸载与构建

退出 Dock，在任务管理器的启动应用中禁用 WinRustPureDock，再删除上述 PureDock 目录。便携版只需退出并删除下载的程序。旧版任务不会自动重新启用。

运行 scripts\build-pure-dock.ps1，产物位于 target\dock。下文是旧版套件的历史说明，不适用于纯 Dock 预览包。

## 装了些什么

| 插件 | 你会得到什么 | 它改动了 Windows 的什么 |
|---|---|---|
| **rust-search** | 覆盖全部 NTFS 驱动器的文件搜索，Alt+Space。配合 topbar 时 Win+R 打开它的「运行」模式：历史记录、文件夹补全（Tab）、Ctrl+Shift+Enter 以管理员身份运行。Win+S 也能打开搜索。文件结果上方有即时结果：计算器（`2+2*2`，Enter 复制）、按名称打开 Windows 工具和设置、`kill <名称>` 结束程序、你的模组里的命令。**模组商店**固定在开始菜单顶部（或输入 `mods`）：用 WinRust 模组语言写的社区模组（快捷键、搜索命令、定时器、对窗口 / 电池 / 剪贴板的响应、任务栏小组件、文本扩展；在沙盒中运行，安装前显示所需权限），经审核并签名的标有 **✓ 已审核**（[制作自己的模组](mods/README.md)） | 关闭 Windows 搜索服务、拦截 SearchHost.exe、隐藏任务栏搜索框 |
| **rtaskmgr-win32** | 任务管理器（Ctrl+Shift+Esc 打开它） | `taskmgr.exe` 被重定向到它（系统文件本身不动）。同时装 **rs-du** 磁盘清理。**加速**页里有一批自愿开启、可逆的开关：游戏 / 工作配置文件（停止后台服务、关闭启动器或同步类应用，之后再把它们启动回来；游戏配置开启期间，占满一个核心的后台程序会进入效率模式）、清理内存备用缓存（立即，或 topbar 运行时自动）、拦截 Windows 开始菜单、小组件和「手机连接」的进程、用每周一次的 `winget upgrade` 代替第三方更新器、给构建缓存和游戏库加 Defender 排除项、更快的 NTFS（不记录最后访问时间、不用 8.3 短名）、广告拦截 hosts 文件、减少后台活动（商店应用不在后台运行、不在电脑间分享更新、启动项不再延迟），以及关闭基于虚拟化的安全性和内存完整性（游戏更快，内核防护变弱；会先询问）。**启动项**页还会列出登录/启动任务和第三方自启动服务，并给出它们各自拖慢了最近几次启动多少（用 Windows 自己的启动日志）。**什么在变慢**页显示驱动耗时（DPC/中断）、无响应的窗口、慢磁盘和启动耗时。卸载会把这一切改回去 |
| **topbar** | Windows 11 风格的任务栏：窗口、时钟、音量、各种菜单没有资源管理器时也会弹出通知；可以隐藏搜索、任务视图和齿轮按钮；还有宽搜索框、文字大小设置和触摸键盘按钮。新选项：图标居中；每个显示器的任务栏只显示本屏窗口；多窗口点击显示预览；PrtSc 截取区域；可关闭 Alt+Tab 悬停选择和商店横幅。点击通知可查看全文，网络列表中有 VPN 按钮。 | 隐藏系统任务栏。同时装 **reshell**（快捷键：Win+Ctrl+1/2/3 和 Win+\` 切换桌面（Win+1..9 打开栏上的应用按钮）、Win+D 显示桌面、Win+I 打开设置、Win+E 打开文件管理器；栏挂了它会把任务栏找回来）、**rs-du**，以及 PowerShell 配置文件里的一段（`zoxide`、`grep`=rg、`ll`=eza、`cat`=bat；没装就什么都不做）。齿轮（或任务栏右键菜单里的**任务栏设置**）打开一个设置窗口，左侧是分区：主题与颜色（样式、栏和 WinRust 窗口的任何颜色、栏的不透明度）、已保存的外观（保存自己的一套外观并在其间切换）、位置与大小（底部 / 顶部 / 左侧 / 右侧、自动隐藏、栏、图标和文字的大小）、任务栏按钮（居中或像 Windows 10 那样靠左、开始按钮放在最左角、显示哪些按钮）、窗口与通知（吸附、平铺、每个显示器都有任务栏、Alt+Tab）、语言和重置；更改立即生效，也可以用键盘操作（方向键、Enter、Tab、Esc）。应用按钮可拖动调整顺序 另外：开始菜单按其中的文件夹对应用分组（固定的应用在上方，其余应用仍然列出）；启用宽搜索框后可直接在框中输入，结果在其上方打开；内置 CPU 和内存小组件；每个附加显示器的任务栏可以显示各自选定的托盘图标；拖动窗口时点击中键可将其移到下一个显示器。 |
| **wiztree** | 磁盘占用图（开始菜单里的「WinRust Disk」） | 除了一个文件和一个快捷方式，什么都不改 |
| **photoview** | 一个很快的图片查看器 | 把它加到「打开方式」里（不会成为默认程序） |
| **rust-settings** | 用 Rust 写的设置：显示（分辨率、刷新率）、声音（音量）、电源计划和驱动器空间、按应用调音量和选设备、夜间模式、拖动排列显示器、网络适配器、每个适配器上的 Wi-Fi（密码或 802.1X）、VPN 和代理、移动热点（名称、密码）、蓝牙、应用、Windows 更新、磁盘清理、主题、关于**右键菜单** 页面可以关闭各程序添加到右键菜单的项目（可恢复，文件管理器重启后生效）。蓝牙文件传输、每个网卡的收发流量、程序的大小和安装日期。 | 除了一个文件和一个快捷方式，什么都不改。Win+I 和栏上的菜单会打开这个窗口而不是 Windows 设置（只有少数罕见页面仍然打开系统自带的） |
| **debloat** | 关闭：遥测、诊断、Copilot、Recall、开始菜单广告、后台 Edge | 服务和注册表策略；旧值会被保存，卸载时还原。**仅命令行：** `install debloat --yes` |
| **purge** | 像 Tiny11 那样移除捆绑的垃圾：Clipchamp、新闻、天气、Xbox 覆盖层、Teams、Cortana、小组件、Skype 等等，外加遥测任务 | **不可逆，无法撤销。** 应用会对所有用户和镜像一并移除；应用商店、设置、开始菜单和运行库保留。先运行 `purge.exe`：它只列出清单。**仅命令行：** `install purge --yes`（OneDrive 和 Edge：`purge.exe --apply --onedrive --edge`） |

每一处改动都是可逆的：卸载会把原来的值放回去。

## 样式

栏左端的齿轮打开**任务栏设置**；在它的**主题**页选一个样式，会立刻应用到栏和搜索窗口（Alt+Space）：

| 样式 | 外观 |
|---|---|
| **正常** | Windows 11 蓝，栏在底部 |
| **终端** | 黑底绿字，Consolas，直角 |
| **悬浮停靠** | 居中的胶囊形浮动栏；最大化的窗口占满整屏，浮动栏滑到它们上面再回到下边缘 |
| **苹果毛玻璃** | *(本分支新增)* 实时液态毛玻璃悬浮 Dock（32bpp PARGB + SDF 抗锯齿边缘 + 动态模糊窗口/壁纸取色 + macOS 波浪放大与去抖 + 边缘距离/紧凑度调节） |
| **全透明** | *(本分支新增)* 纯净全透明浮动 Dock，带高对比度投影衬底 |
| **平铺** | 顶部一条细栏，琥珀色点缀，圆角同「正常」；「平铺窗口」把打开的窗口并排放好 |
| **白色道路** | 浅象牙色配金色：栏、面板和 rust-settings 背后是淡淡的多边形三角形，有些用金色勾边 |
| **红宝石** | 深石榴红配明亮的红宝石色点缀：平滑的上下渐变，带一层柔和光泽，出现在栏和面板背后 |

设置窗口还能设置栏的位置（底部、左侧或右侧：侧栏只显示图标，面板在旁边弹出）和自动隐藏。

选择保存在 `%ProgramData%\WinRust\style.txt`。

## 基准测试

在一台机器上的一次性测量（Windows 11 IoT Enterprise 10.0.26300、RTX 4060 Laptop、NTFS）。把它们看作数量级，而不是实验室数据。

| 项目 | Windows | WinRust | 差别 |
|---|---|---|---|
| 文件搜索（rust-search 搜遍整个 C: vs `dir /s` 搜一个文件夹） | 8,340 ms | 45 ms | **185×** · 快 99.5% |
| 同上 vs `Get-ChildItem -Recurse` | 16,200 – 28,600 ms | 45 ms | **360–636×** · 快 99.7–99.8% |
| 同上，再加上搜索索引（53 MB） | 366 MB | 99 MB | **3.7×** · 少 73% |
| 文件管理器二进制大小（现在内含 ZIP 和 7z） | 3,280 KB | 1,179 KB | **2.8×** · 小 64% |
| 任务管理器二进制大小 | 5,791 KB | 954 KB | **6×** · 小 84% |
| 栏的闲置 CPU（优化后的 topbar，单核百分比） | 0.00–0.10%（explorer） | 0.05–0.10% | 与资源管理器相当 |
| 复制一个 1 GB 的文件（同上） | 0.58 s | 0.60 s | 持平 |


## 截图

**任务栏**

![桌面上的任务栏](docs/screenshots/taskbar.webp)
![任务栏菜单](docs/screenshots/taskbar-menu.png)
![栏菜单，新外观](docs/screenshots/topbar-menu-new.png)

**任务管理器**（俄文界面）

![任务管理器](docs/screenshots/task-manager.webp)

**文件管理器**

![文件管理器](docs/screenshots/explorer.png)

---

## 社区

<p align="center">
  <a href="https://discord.gg/5H4r7kBsxP"><img src="https://img.shields.io/badge/Discord-WinRust%20community-5865F2?style=for-the-badge&logo=discord&logoColor=white" alt="Discord" height="42"></a>
</p>
<p align="center">提问、求助、想法和你的桌面配置：在 Discord 上用英语或俄语和其他用户及开发者交流。</p>

## 给开发者

### 目录结构
```
src/            安装程序（plugin-launcher.exe）
  main.rs         插件表 PLUGINS：名字、文案、安装/卸载函数对、图标
  install/        每个插件改了什么、怎么撤销（一个插件一个文件）
  cli.rs, ui.rs   命令行和窗口；两者调用同一批安装函数
common/         winrust-common：语言切换（t!/tf!: 英文、俄文、日文、巴西葡萄牙文、简体中文）、UI 样式和配色、reg.exe 输出解析、NTFS MFT 读取
plugins/        所有插件的源码，每个都是独立的 crate
ReShell/        reshell（桌面快捷键、topbar 的安全网），随 topbar 一起装
payload.txt     内嵌进安装程序的 exe，以及构建产物放哪里
payload/        构建出来的那些 exe（不在 git 里）
scripts/        构建、更新、发布
```
全部是一个 cargo workspace（一份 `Cargo.lock`，所有 exe 都在 `target\release`）。`plugins/rust-search` 和 `plugins/chrome-rs` 单独构建，因为它们需要 `panic = "unwind"`（见 `Cargo.toml`）。

### 添加一种语言
`t!("русский", "english", ja: "日本語", pt: "português", zh: "中文")` 和 `tf!(…)` 会返回当前语言的文本（不写 `ja:`/`pt:`/`zh:` 时，这几种语言显示英文）。语言列表就是 `common/src/lib.rs` 里的 `Lang`。

### 构建
需要 Windows x64、Rust stable（1.85+）和 MSVC 工具链。
```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-all.ps1
```
产物：`target\release\plugin-launcher.exe`，所有插件都在里面。先关掉正在运行的安装程序。测试：`cargo test --workspace`（以及在 `plugins\rust-search` 里跑 `cargo test`）。CI 在每次推送时跑同样的步骤（`.github/workflows/build.yml`）。

| 脚本 | 做什么 |
|---|---|
| `build-all.ps1` | 全量：插件 → `payload\` → 安装程序 |
| `build-plugins.ps1` | 只构建插件 → `payload\`（不重建安装程序） |
| `update-plugin.ps1 <plugin>` | 不重建安装程序，直接重编译并重装某个已安装的插件（会通过 UAC 请求管理员） |
| `bench.ps1` | 搜索和任务管理器的基准测试 |
| `publish.ps1`、`release.ps1` | 提交并推送；带 `WinRust.exe` 的 GitHub 发布 |

### 命令行
在**有管理员权限**的终端里：
```
plugin-launcher list
plugin-launcher install <plugin>... --yes (一个或多个名字，或者 `all` 表示默认组件；不带 --yes 时只打印警告)
plugin-launcher update <plugin>|all        (从 exe 旁边的 payload\ 重装)
plugin-launcher uninstall <plugin>
plugin-launcher rollback --yes           (全部移除)
plugin-launcher try [分钟]               (从临时文件夹试用任务栏 15 分钟，之后一切恢复原样)
plugin-launcher autoupdate               (立刻检查一次更新：WinRust-update 任务跑的就是它)
```

一条命令里的多个插件按插件表的顺序安装；某个失败不会中断其余的。退出码：0 成功，1 出错（至少一个插件失败），2 参数不对或缺少 `--yes`。不带参数时打开窗口。安装日志：`%ProgramData%\plugin-launcher\install.log`。

### 添加一个插件
1. 在 `plugins/<name>` 建一个 crate，并加到根 `Cargo.toml` 的 `members` 里。
2. 在 `payload.txt` 里加一行。
3. 写 `src/install/<name>.rs`，里面一对安装/卸载函数（并在 `src/install/mod.rs` 里加 `mod` 行）。改动任何东西之前先保存原值，这样卸载才能还原。
4. 在 `PLUGINS`（`src/main.rs`）里加一条。窗口、它的高度和命令行会自己带上它。

## 许可证

可任选其一：[MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

---

<p align="center">
  <img src="assets/logo.svg" alt="" width="42"><br>
  <sub>用 Rust 打造 · <a href="https://discord.gg/5H4r7kBsxP">Discord</a> · <a href="https://github.com/Lemxy/WinRust/issues/new">报告问题</a> · 如果 WinRust 对你有用，请点个 Star</sub>
</p>
