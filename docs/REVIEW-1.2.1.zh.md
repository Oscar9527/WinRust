# WinRust Dock 1.2.1 候选版验证记录

本轮重点是让常用操作更省资源，并确认切换监控项目后不会读错硬件。所有数据来自同一台 Windows 10 22H2 x64 电脑，不能直接推算 Windows 11、其他驱动或电池续航的变化。

## 安装包与运行环境

- Intel Core i5-8300H，Intel UHD Graphics 630 与 NVIDIA GeForce GTX 1050 Ti，1920 × 1080，缩放 125%。测试期间未改变系统透明效果设置。
- 用独立配置运行 1.2.0 和 1.2.1，保留用户正在使用的安装目录和设置。测试时禁止请求 CPU 传感器提权。未实装驱动，未启用系统服务。
- 测量范围是 Dock 主进程。CPU 时间为内核态和用户态之和，私有提交量按 MiB 计。它们不包括桌面窗口管理器、显卡驱动或其他进程。CPU 时间受系统计时精度影响，额外记录了进程执行的 CPU 周期。
- 验证安装器的内嵌压缩包可解开，解出的程序与便携版逐字节相同，内置 CPU 读取器和构建产物一致。发布程序没有代码签名。

## 与 1.2.0 的比较

对每个版本分别启动三次，取同一阶段的中位数。两个版本都使用默认监视项目和各自的出厂布局，底栏宽度与首屏图标数有所不同。每轮依次测量启动后空闲、沿 Dock 移动、首次打开菜单、在菜单内移动、关菜单后空闲、连续开关六次。CPU 时间表示程序累计使用处理器的时间，不能当作用户等待时间。

| 操作 | 1.2.0 CPU 时间 | 1.2.1 CPU 时间 | CPU 周期（百万，旧 → 新） | 私有提交量（MiB，旧 → 新） |
| --- | ---: | ---: | ---: | ---: |
| 启动后空闲 10 秒 | 0.00 ms | 31.25 ms | 59 → 56 | 12.71 → 12.92 |
| 指针沿 Dock 移动 240 次，约 6 秒 | 781.25 ms | 468.75 ms | 1,973 → 1,702 | 12.95 → 13.05 |
| 首次打开后观察 1.16 秒 | 406.25 ms | 421.88 ms | 991 → 971 | 26.17 → 23.56 |
| 指针在菜单内移动 98 次，约 3 秒 | 203.12 ms | 171.88 ms | 545 → 441 | 26.20 → 23.60 |
| 关菜单后空闲 10 秒 | 0.00 ms | 0.00 ms | 60 → 54 | 20.23 → 20.68 |
| 左右 Win 交替开关 6 次，约 5 秒 | 1,312.50 ms | 359.38 ms | 3,545 → 1,219 | 21.34 → 21.81 |

计时粒度约 15.6 ms，空闲阶段显示 0.00 ms 时仍能测出 CPU 周期。位置采样使用相对坐标，六次开关的每次打开约 500 ms、关闭约 320 ms。每次均核对菜单所有权与前台焦点，退出后检查系统任务栏恢复。

- **重复开关的 CPU 时间降低约 73%**，菜单内移动指针降低约 15%。首次打开 CPU 时间高约一个计时单位。空闲数据不支持明显提速的结论。
- **首次打开后私有提交量减少 2.61 MiB**，此时 GDI 对象从 261 减至 171，USER 对象从 76 减至 62。关菜单后 10 秒，新版私有提交量仍高 0.45 MiB。
- 关闭时最多保留一页图标像素，约一分钟后释放。另一次独立检查中，连续执行八次搜索后私有提交量为 22.05 MiB，关闭 66 秒后为 21.66 MiB，再次开关后为 22.34 MiB。释放缓存不会让 Windows 立即收回整个进程分配过的内存。
- **安装包从 3,726,848 降至 3,579,904 字节**，减少 3.94%。便携版从 4,544,000 降至 4,287,488 字节，减少 5.65%。

## 功耗读数的范围

| 项目 | 来源和限制 |
| --- | --- |
| CPU 封装功耗 | 复用内置的 [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) 传感器。仅取芯片封装项，多路 CPU 若有缺失则不显示总数。温度和功耗分别判定是否有效。 |
| GPU 功耗 | [NVIDIA NVML](https://docs.nvidia.com/deploy/nvml-api/latest/api/group__nvmlDeviceQueries.html) 和 [AMD ADL](https://gpuopen-librariesandsdks.github.io/adl/group__OVERDRIVE6API.html) 按物理设备匹配。驱动不支持或无法唯一匹配时显示「—」。不把 [WDDM 功率百分比](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmthk/ns-d3dkmthk-_d3dkmt_adapter_perfdata) 当作瓦数。 |
| 电池放电功率 | [系统电池状态](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-system_battery_state) 仅在放电且读数有效时换算为瓦，接电时显示接电状态。 |

三个来源代表不同范围。CPU 和独显功耗不能相加当作整机功率。GPU 功耗默认关闭，可以在「Dock 设置 → 性能监视器」单独开启。默认打开 CPU 温度和封装功耗，使用内置传感器可能需要管理员授权。关闭自动启动后可只保留普通读数。

这台电脑可以读到两张显卡的使用率与独显温度，独显驱动没有提供瓦数。实际核对了不可用状态和接电状态。CPU 提权读取、AMD 实机、能返回功耗的独显、电池实际放电和 Windows 11 仍需相应设备验证。

## 功能和回归测试

- `cargo test` 常规测试 245 项通过。另行执行 24 项桌面测试，覆盖跨进程切换、最小化恢复、缩略图、托盘和模糊合成。Clippy 执行结束，无错误，仓库仍有需要整理的警告。
- 在隔离配置下运行编译后的程序，验证左右 Win、Win+S、英文和中文搜索、启动记事本、固定与取消、重启保留、快速翻页和 F5 刷新。同一个应用来自三个目录的等价入口在搜索页中合并为一项，参数不同的入口有单独测试。
- 单独交替按左右 Win 开关 60 轮，每次确认菜单获得前台且关闭后窗口消失。期间插入中英文搜索、翻页和 F5 重新扫描。第 15、30、45 和 60 轮的私有提交量分别为 24.54、24.66、24.91 和 24.92 MiB，四次采样的 GDI / USER 对象均为 158 / 56。最后五次私有提交量均为 24.92 MiB。该测试没有覆盖长时间待机或休眠恢复。
- 实际点击 9 个监控选项，检查持久化结果、全关、还原和刷新间隔。在 762 × 483 的设置客户区检查滚动条拖动、定位和底部选项。
- 在固定背景上进行 7 轮鼠标悬停检查，覆盖图标、固定按钮、翻页和底部控件。指针移开后，菜单截图每轮均恢复到原始像素。局部更新失效时仍有完整绘制路径。
- 系统透明效果关闭时验证自动回退，单独在测试窗口上验证 DWM 遮罩与动态背景。对照紧凑遮罩和完整计算的像素，检查不同宽度、圆角和缩放。1408 × 122 像素基准中的遮罩缓存从 687,104 降到 46,360 字节。这是单块缓存的大小，不能当成整个进程的内存降幅。
- 快捷方式测试使用临时目录，验证桌面和开始菜单快捷方式可重复创建，且不修改同名无关文件。迁移测试通过 13 个搜索修复计划和 8 个旧版配置匹配用例，只读取本机状态。

## 可复查的命令

在项目根目录运行以下命令。桌面检查会短暂显示测试窗口，建议在已解锁、没有其他操作的桌面单独执行。

```powershell
cargo test --locked --workspace -- --test-threads=1
cargo clippy --locked --workspace --all-targets
./scripts/test-dock-desktop.ps1
./scripts/build-pure-dock.ps1
powershell.exe -NoProfile -File ./scripts/test-dock-shortcuts.ps1
powershell.exe -NoProfile -File ./scripts/test-search-repair.ps1
```

启动要测量的 Dock 后，可以单独比较空闲开销和菜单操作。第二条命令每组交替开关四次菜单，在搜索框输入一个汉字，核对焦点、位置与释放按键。它包含键盘搜索步骤，和上表的连续空查询开关属于不同负载。

```powershell
./scripts/measure-dock.ps1 -Seconds 10 -Samples 3
./scripts/measure-dock.ps1 -ExerciseLauncher -Samples 3
```

## 实现参考

- 参考 [TrafficMonitor 的任务栏读数布局](https://github.com/zhongyang219/TrafficMonitor/blob/master/TrafficMonitor/TaskBarDlg.cpp)，为底栏各项预留宽度，避免数值变化推挤相邻应用。
- 参考 [Flow Launcher 的程序索引](https://github.com/Flow-Launcher/Flow.Launcher/blob/dev/Plugins/Flow.Launcher.Plugin.Program/Main.cs)，把应用发现和可见页图标加载分开。重复快捷方式按目标、参数、工作目录和启动方式核对。
- 参考 [TranslucentTB 的窗口状态处理](https://github.com/TranslucentTB/TranslucentTB/blob/release/TranslucentTB/taskbar/taskbarattributeworker.cpp)，减少重复设置合成属性。菜单静止后，使用 [Windows 分层窗口的局部更新范围](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-updatelayeredwindowinfo) 提交变化的内容。

以上项目用于比较实现方式。此版本沿用原生 Rust / Win32 绘制与已有传感器依赖，没有额外捆绑上述应用。
