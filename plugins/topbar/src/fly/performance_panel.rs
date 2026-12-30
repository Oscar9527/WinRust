//! Inline Dock readout and shared details flyout. The primary bar owns the
//! sampling session even while the optional details window is closed.
use super::*;
use crate::performance::cpu_sensor::{self, Status};
use crate::performance::{HISTORY, INTERVAL_MS, Memory, Monitor, View};

pub(super) const SIZE: (i32, i32) = (376, 368);
const POLL: usize = 60;
const FLUSH: usize = 61;
const FIRST: usize = 62;
const WARMUP_MS: u32 = 550;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    Close,
    Pin,
    NextGpu,
    Help,
    CpuDetails,
    CpuSensor,
}

thread_local! {
    static SESSION: RefCell<Option<Monitor>> = const { RefCell::new(None) };
    static SELECTED: Cell<Option<u64>> = const { Cell::new(None) };
    static PINNED: Cell<bool> = const { Cell::new(false) };
    static HELP: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn pinned() -> bool {
    PINNED.get()
}

pub(crate) fn is_timer(id: usize) -> bool {
    matches!(id, POLL | FIRST | FLUSH)
}

fn bar() -> HWND {
    BAR.load(Relaxed) as HWND
}

fn visible() -> bool {
    is_open(Kind::Performance) || (!FULLSCREEN.load(Relaxed) && !DESK_HIDE.load(Relaxed) && !native_taskbar::yielded())
}

pub(crate) unsafe fn sync(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let enabled = opt(Opt::NoPerformance) == 0;
    let active = SESSION.with_borrow(Option::is_some);
    if !enabled || opt(Opt::NoCpuSensor) != 0 {
        cpu_sensor::stop();
    }
    if !enabled || !visible() {
        if active {
            shutdown(hwnd);
        }
    } else if !active {
        let mut monitor = Monitor::open(hwnd);
        monitor.view.select_on_start(SELECTED.get());
        SESSION.set(Some(monitor));
        if SetTimer(hwnd, FIRST, WARMUP_MS, None) == 0 {
            SetTimer(hwnd, POLL, INTERVAL_MS, None);
        }
    }
}

pub(super) unsafe fn start(hwnd: HWND) {
    PINNED.set(false);
    HELP.set(false);
    // The normal owner is the bar. --preview has only a flyout.
    sync(if bar().is_null() { hwnd } else { bar() });
}

pub(super) unsafe fn stop(hwnd: HWND) {
    PINNED.set(false);
    if bar().is_null() {
        shutdown(hwnd);
    } else {
        InvalidateRect(bar(), null(), 0);
    }
}

pub(crate) unsafe fn shutdown(hwnd: HWND) {
    SESSION.set(None);
    READOUT.set(Readout::default());
    if !hwnd.is_null() {
        for timer in [POLL, FLUSH, FIRST] {
            KillTimer(hwnd, timer);
        }
    }
}

pub(crate) unsafe fn updated(hwnd: HWND) {
    // Coalesce CPU, temperature and GPU completions into a single repaint.
    if SetTimer(hwnd, FLUSH, 50, None) == 0 {
        timer(hwnd, FLUSH);
    }
}

unsafe fn refresh_bar(view: &View) {
    let next = Readout::from(view);
    let changed = READOUT.with_borrow_mut(|previous| {
        if *previous == next {
            return false;
        }
        *previous = next;
        true
    });
    if changed && !bar().is_null() {
        InvalidateRect(bar(), null(), 0);
    }
}

// The first regular tick follows the existing provider probe. Preview
// windows and offscreen captures must never start an elevated reader.
fn should_auto_start(id: usize, primary: bool, disabled: bool, existing: Option<f32>) -> bool {
    id == POLL && primary && !disabled && existing.is_none()
}

pub(crate) unsafe fn timer(hwnd: HWND, id: usize) {
    match id {
        FIRST => {
            KillTimer(hwnd, FIRST);
            SetTimer(hwnd, POLL, INTERVAL_MS, None);
        }
        FLUSH => {
            KillTimer(hwnd, FLUSH);
        }
        POLL => (),
        _ => return,
    }
    if !visible() || opt(Opt::NoPerformance) != 0 {
        if opt(Opt::NoPerformance) != 0 {
            cpu_sensor::stop();
        }
        shutdown(hwnd);
        return;
    }
    SESSION.with_borrow_mut(|session| {
        let Some(m) = session else { return };
        let changed = m.receive();
        if should_auto_start(
            id,
            hwnd == bar() && !PREVIEW.load(Relaxed),
            opt(Opt::NoCpuSensor) != 0,
            m.view.cpu_temp,
        ) {
            cpu_sensor::request_start(true);
        }
        if changed || id == POLL {
            refresh_bar(&m.view);
            if is_open(Kind::Performance) && !FH.get().is_null() {
                InvalidateRect(FH.get(), null(), 0);
            }
        }
        if id != FLUSH {
            m.poll(id == FIRST);
        }
    });
}

pub(crate) fn menu_at(x: i32) {
    let hide = t!("Скрыть монитор","Hide performance monitor",ja:"モニターを非表示",pt:"Ocultar monitor",zh:"关闭性能监视器");
    let settings = t!("Настройки панели","Taskbar settings",ja:"タスクバー設定",pt:"Configurações da barra",zh:"任务栏设置");
    menu_with_backdrop(x, None, vec![MItem::new(hide), MItem::new(settings)], false, |i| unsafe {
        if i == 0 {
            set_opt(Opt::NoPerformance, 1);
            relook(true);
        } else {
            bar_settings();
        }
    });
}

#[derive(Default, PartialEq)]
struct Readout {
    loads: [String; 3],
    temperatures: [String; 2],
}

fn missing_cpu_label(status: Status, auto: bool) -> &'static str {
    match status {
        Status::Starting => t!("Ждём","Wait",ja:"待機",pt:"…",zh:"等待中"),
        Status::Cancelled => t!("Нет","UAC",ja:"未許可",pt:"UAC",zh:"未授权"),
        Status::DriverFailed(_) => t!("Др.","Drv",ja:"失敗",pt:"Drv",zh:"驱动"),
        Status::Failed => t!("Сбой","Error",ja:"失敗",pt:"Erro",zh:"失败"),
        Status::NoSensor => t!("Н/Д","N/A",ja:"未取得",pt:"N/D",zh:"无读数"),
        Status::Off if !auto => t!("Выкл","Off",ja:"オフ",pt:"Off",zh:"已关"),
        Status::Off | Status::Active => "—",
    }
}

impl From<&View> for Readout {
    fn from(view: &View) -> Self {
        let cpu = view.system.back().copied().unwrap_or_default();
        let gpu = view.gpu().map(|(_, g)| g);
        Self {
            loads: [cpu.cpu, gpu.and_then(|g| g.usage), cpu.memory.map(Memory::percent)].map(percent),
            temperatures: [
                view.temperature().map_or_else(
                    || missing_cpu_label(cpu_sensor::status(), opt(Opt::NoCpuSensor) == 0).to_owned(),
                    |t| format!("{t:.0}°C"),
                ),
                gpu.and_then(|g| g.temperature)
                    .map_or_else(|| "—".into(), |t| format!("{t:.0}°C")),
            ],
        }
    }
}

thread_local! {
    static READOUT: RefCell<Readout> = RefCell::new(Readout::default());
}

fn font_len(v: i32) -> i32 {
    let pct = match opt(Opt::FontPct) {
        0 => 100,
        n => n.clamp(85, 125) as i32,
    };
    sc((v * pct + 50) / 100)
}

pub(crate) fn width() -> i32 {
    if opt(Opt::NoPerformance) != 0 {
        0
    } else if vert() {
        font_len(112)
    } else {
        font_len(166)
    }
}

/// Leave space for pinned apps and tray buttons on small screens. The
/// smallest option still opens the complete panel.
pub(crate) fn fitted_width(room: i32) -> i32 {
    let full = width();
    if full == 0 || vert() || room >= full {
        return full;
    }
    [122, 78, 46]
        .into_iter()
        .map(font_len)
        .find(|&w| w <= room)
        .unwrap_or(font_len(46))
}

/// Fixed-width columns prevent fluctuating utilization from moving nearby
/// click targets. Only preformatted values are touched during magnification.
pub(crate) unsafe fn paint_bar(dc: HDC, rc: RECT, hot: i32) {
    if rc.left >= rc.right || rc.top >= rc.bottom {
        return;
    }
    if glass() || clear() {
        let tint = if clear() {
            rgb(18, 22, 30)
        } else {
            mix(rgb(255, 255, 255), rgb(18, 22, 30), GLASS_DARK_T.get())
        };
        fill_a(dc, inset(rc, sc(1)), tint, if clear() { 95 } else { 76 }, sc(14));
    }
    glow(
        dc,
        PERFORMANCE,
        hot == PERFORMANCE || is_open(Kind::Performance),
        rc,
        pal().bg,
        pal().hover,
        sc(9),
    );
    let [_, small, _, _] = bar_fonts();
    let old = SelectObject(dc, small);
    let (ink, dim) = (bar_ink(), bar_dim());
    let label = |s: &str, r: RECT, c, flags| text(dc, if s.is_empty() { "—" } else { s }, r, c, flags);
    READOUT.with_borrow(|data| {
        if vert() {
            for (i, name) in ["CPU", "GPU", "RAM"].iter().enumerate() {
                let top = rc.top + font_len(2 + 36 * i as i32);
                let mid = top + font_len(17);
                label(name, RECT { top, bottom: mid, ..rc }, dim, DT_CENTER);
                label(
                    &data.loads[i],
                    RECT {
                        top: mid,
                        bottom: mid + font_len(17),
                        ..rc
                    },
                    ink,
                    DT_CENTER,
                );
            }
        } else {
            let x = |v| rc.left + font_len(v);
            let mid = (rc.top + rc.bottom) / 2;
            let h = font_len(17).min((rc.bottom - rc.top) / 2);
            let at = |row: i32, l: i32, r: i32| RECT {
                left: x(l),
                right: x(r),
                top: mid + (row - 1) * h,
                bottom: mid + row * h,
            };
            let available = rc.right - rc.left;
            if available < font_len(78) {
                label("CPU", at(0, 0, 46), dim, DT_CENTER);
                label(&data.loads[0], at(1, 0, 46), ink, DT_CENTER);
                return;
            }
            let full = available >= font_len(166);
            for (i, name) in ["CPU", "GPU"].iter().enumerate() {
                let row = i as i32;
                label(name, at(row, 7, 36), dim, DT_LEFT);
                label(&data.loads[i], at(row, 36, 72), ink, DT_RIGHT);
                if full {
                    label(&data.temperatures[i], at(row, 74, 115), ink, DT_RIGHT);
                }
            }
            if available < font_len(122) {
                return;
            }
            let split = if full { 121 } else { 77 };
            fill_a(
                dc,
                RECT {
                    left: x(split),
                    right: x(split) + 1,
                    top: mid - h + sc(4),
                    bottom: mid + h - sc(4),
                },
                dim,
                78,
                0,
            );
            label("RAM", at(0, split + 2, split + 44), dim, DT_CENTER);
            label(&data.loads[2], at(1, split + 2, split + 44), ink, DT_CENTER);
        }
    });
    SelectObject(dc, old);
}

// Existing --dump-fly test utility. Only this offscreen path waits for samples.
pub(super) fn prepare_dump() {
    let mut m = Monitor::open(null_mut());
    thread::sleep(std::time::Duration::from_millis(WARMUP_MS as u64));
    m.poll(true);
    thread::sleep(std::time::Duration::from_millis(450));
    m.receive();
    SESSION.set(Some(m));
}

pub(super) fn controls() -> Vec<(RECT, Act)> {
    let mut hits = vec![
        (r(332, 10, 364, 42), Act::Monitor(Action::Close)),
        (r(241, 10, 326, 42), Act::Monitor(Action::Pin)),
        (r(238, 328, 364, 362), Act::Monitor(Action::Help)),
    ];
    if cpu_sensor::bundled() {
        if HELP.get() {
            hits.push((r(28, 153, 348, 190), Act::Monitor(Action::CpuSensor)));
        } else {
            hits.push((r(224, 84, 351, 130), Act::Monitor(Action::CpuDetails)));
        }
    }
    if !HELP.get() && SESSION.with_borrow(|s| s.as_ref().is_some_and(|m| m.view.count() > 1)) {
        hits.push((r(14, 146, 362, 231), Act::Monitor(Action::NextGpu)));
    }
    hits
}

pub(super) fn activate(action: Action) {
    match action {
        Action::Close => close(),
        Action::Pin => PINNED.set(!PINNED.get()),
        Action::Help => HELP.set(!HELP.get()),
        Action::CpuDetails => HELP.set(true),
        Action::CpuSensor => {
            if HELP.get() && cpu_sensor::bundled() {
                if cpu_sensor::running() {
                    set_opt(Opt::NoCpuSensor, 1);
                    cpu_sensor::stop();
                } else {
                    set_opt(Opt::NoCpuSensor, 0);
                    cpu_sensor::request_start(false);
                }
                SESSION.with_borrow(|s| {
                    if let Some(m) = s {
                        unsafe { refresh_bar(&m.view) }
                    }
                });
            }
        }
        Action::NextGpu => SESSION.with_borrow_mut(|session| {
            if let Some(m) = session {
                m.view.next_gpu();
                SELECTED.set(m.view.gpu().map(|(_, g)| g.id));
                unsafe { refresh_bar(&m.view) }
            }
        }),
    }
}

fn percent(value: Option<f32>) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{v:.0}%"))
}

fn degrees(value: Option<f32>) -> String {
    let label = t!("Темп.", "Temp", ja: "温度", pt: "Temp.", zh: "温度");
    match value {
        Some(v) => format!("{label}  {v:.0}°C"),
        None => format!("{label}  —"),
    }
}

fn memory_stats(value: Option<Memory>) -> (String, String) {
    let Some(m) = value else {
        return (String::new(), "—".into());
    };
    let gib = |v: u64| v as f64 / (1u64 << 30) as f64;
    let label = t!("Доступно", "Available", ja: "利用可能", pt: "Disponível", zh: "可用");
    (
        format!("{label} {:.1} GB", gib(m.total - m.used)),
        format!("{:.1} / {:.1} GB", gib(m.used), gib(m.total)),
    )
}

unsafe fn history(dc: HDC, rc: RECT, values: impl DoubleEndedIterator<Item = Option<f32>>, color: u32) {
    // One column per sample. Gaps, including the first rate sample, stay blank.
    let width = rc.right - rc.left;
    let height = rc.bottom - rc.top;
    let baseline = RECT {
        top: rc.bottom - 1,
        ..rc
    };
    fill_a(dc, baseline, color, 58, 0);
    for (j, value) in values.rev().take(HISTORY).enumerate() {
        let Some(percent) = value else { continue };
        let right = rc.right - j as i32 * width / HISTORY as i32;
        let left = rc.right - (j as i32 + 1) * width / HISTORY as i32 + sc(1);
        let h = (height as f32 * percent / 100.0).round() as i32;
        fill_a(
            dc,
            RECT {
                left,
                top: rc.bottom - h.max(sc(2)).min(height),
                right,
                bottom: rc.bottom,
            },
            color,
            if j == 0 { 255 } else { 155 },
            sc(3),
        );
    }
}

pub(super) unsafe fn draw(dc: HDC, pad: i32) {
    let [normal, small, glyph, title, _, semi, _, _] = fly_fonts();
    let (ink, dim, accent) = (fly_text(), fly_dim(), fly_accent());
    let rp = |l, t, rr, b| RECT {
        left: sc(l) + pad,
        top: sc(t) + pad,
        right: sc(rr) + pad,
        bottom: sc(b) + pad,
    };
    let label = |font, s: &str, rect, c, align| {
        SelectObject(dc, font);
        text(dc, s, rect, c, align);
    };
    let hover = |a| OVER.get() == Some(Act::Monitor(a));
    let button = |a, rect: RECT, on| {
        if hover(a) || on {
            fill_a(dc, rect, accent, if hover(a) { 44 } else { 26 }, sc(16));
        }
    };
    label(title, performance::title(), rp(21, 9, 237, 43), ink, DT_LEFT);
    button(Action::Pin, rp(241, 12, 326, 40), pinned());
    let pin = if pinned() {
        t!("Открепить","Unpin",ja:"固定解除",pt:"Desafixar",zh:"取消固定")
    } else {
        t!("Закрепить","Pin",ja:"固定",pt:"Fixar",zh:"固定")
    };
    label(
        semi,
        pin,
        rp(241, 10, 326, 42),
        if pinned() { accent } else { dim },
        DT_CENTER,
    );
    button(Action::Close, rp(333, 11, 363, 41), false);
    label(glyph, "\u{E711}", rp(332, 10, 364, 42), ink, DT_CENTER);
    let help = HELP.get();
    button(Action::Help, rp(238, 331, 364, 359), false);
    let link = if help {
        t!("Назад","Back",ja:"戻る",pt:"Voltar",zh:"返回监视器")
    } else {
        t!("О датчиках","Sensor info",ja:"センサー情報",pt:"Sensores",zh:"温度说明")
    };
    label(semi, link, rp(241, 328, 352, 362), accent, DT_RIGHT);
    let rate = t!("Каждые 2 с  ·  за минуту","Every 2 s  ·  Last minute",ja:"2 秒ごと  ·  直近 1 分間",pt:"A cada 2 s  ·  Último minuto",zh:"每 2 秒刷新  ·  最近 1 分钟");
    label(small, rate, rp(22, 328, 234, 362), dim, DT_LEFT);

    if help {
        card_surface(dc, rp(14, 53, 362, 324), card(), sc(22), false);
        label(title, "CPU", rp(30, 66, 345, 96), ink, DT_LEFT);
        let status = cpu_sensor::status();
        let bundled = cpu_sensor::bundled();
        let fallback = SESSION.with_borrow(|session| session.as_ref().is_some_and(|m| m.view.cpu_temp.is_some()));
        let driver_error;
        let message = match status {
            _ if !bundled => {
                t!("Сборка без модуля","Reader not bundled in this build",ja:"このビルドには温度計がありません",pt:"Leitor ausente nesta compilação",zh:"当前开发版未打包内置测温模块")
            }
            Status::Active => {
                t!("Датчик активен","Built-in CPU sensor active",ja:"内蔵センサーで測定中",pt:"Sensor integrado ativo",zh:"正在使用内置传感器读取温度")
            }
            Status::Starting => {
                t!("Ожидание датчика…","Waiting for permission or data…",ja:"許可またはデータを待っています",pt:"Aguardando permissão ou dados…",zh:"正在等待授权或传感器返回数据…")
            }
            Status::Cancelled => {
                t!("Запрос отменён","Permission was declined",ja:"許可されませんでした",pt:"Autorização cancelada",zh:"已取消授权，其他读数不受影响")
            }
            Status::NoSensor => {
                t!("Нет данных датчика","No compatible reading available",ja:"有効な温度を取得できません",pt:"Nenhuma leitura disponível",zh:"未读到有效温度，可能受硬件或驱动限制")
            }
            Status::DriverFailed(code) => {
                let reason = t!("Не удалось загрузить HAWK","HAWK driver failed to open",ja:"HAWK ドライバーの起動に失敗",pt:"Falha ao abrir o driver HAWK",zh:"HAWK 驱动未能打开");
                driver_error = if code == 0 {
                    reason.to_owned()
                } else {
                    format!("{reason} · Windows {code}")
                };
                &driver_error
            }
            Status::Failed => {
                t!("Ошибка запуска датчика","Could not start the sensor",ja:"センサーを起動できませんでした",pt:"Não foi possível iniciar o sensor",zh:"测温模块启动失败，请检查系统兼容性")
            }
            Status::Off if fallback => {
                t!("Внешний датчик активен","Using an existing sensor provider",ja:"既存のセンサーを使用中",pt:"Usando um sensor disponível",zh:"已有温度读数，无需再启用内置测温")
            }
            Status::Off if opt(Opt::NoCpuSensor) != 0 => {
                t!("Автозапуск отключён","Automatic readings are off",ja:"自動測定はオフです",pt:"Leitura automática desligada",zh:"已关闭自动测温，重新启用后将随 Dock 启动")
            }
            Status::Off => {
                t!("Проверка датчика…","Checking available CPU sensors…",ja:"CPU センサーを確認中…",pt:"Verificando sensores da CPU…",zh:"正在检测温度来源，随后自动启动测温")
            }
        };
        label(normal, message, rp(30, 97, 347, 120), ink, DT_LEFT);
        if bundled {
            let note = if cpu_sensor::running() {
                t!("Остановка отключит автозапуск","Stopping also disables automatic startup",ja:"停止すると自動測定もオフになります",pt:"Parar também desativa o início automático",zh:"停止后将关闭自动测温，下次启动仍生效")
            } else {
                t!("Драйвер HAWK • права админа","Temporary HAWK driver • Admin access",ja:"一時ドライバー HAWK · 管理者権限が必要",pt:"Driver HAWK temporário • Administrador",zh:"每次启用需管理员授权，临时加载 HAWK 驱动")
            };
            label(small, note, rp(30, 121, 349, 146), dim, DT_LEFT);
            let command = if cpu_sensor::running() {
                t!("Остановить датчик","Stop CPU reader",ja:"温度計を停止",pt:"Parar leitura da CPU",zh:"停止内置测温")
            } else {
                t!("Включить датчик","Enable CPU temperature",ja:"CPU 温度を有効化",pt:"Ativar temperatura da CPU",zh:"启用 CPU 测温")
            };
            fill_a(
                dc,
                rp(28, 153, 348, 190),
                accent,
                if hover(Action::CpuSensor) { 55 } else { 27 },
                sc(16),
            );
            label(semi, command, rp(29, 153, 347, 190), accent, DT_CENTER);
        }
        fill_a(dc, rp(30, 201, 346, 202), dim, 45, 0);
        label(title, "GPU", rp(30, 212, 345, 242), ink, DT_LEFT);
        let lines = [
            t!("Температуру сообщает драйвер GPU.","The graphics driver supplies the temperature.",ja:"GPU 温度はドライバーから取得します",pt:"A temperatura vem do driver de vídeo.",zh:"GPU 温度由显卡驱动提供，部分显卡不支持"),
            t!("Нажмите на GPU для переключения карт.","Click the GPU row to switch graphics cards.",ja:"GPU 行を押してカードを切り替えます",pt:"Clique em GPU para alternar entre placas.",zh:"有多张显卡时，点击 GPU 区域切换"),
            t!("Прочерк означает отсутствие данных.","A dash means no reading is available.",ja:"「—」は取得できない項目です",pt:"Um traço indica leitura indisponível.",zh:"「—」表示暂时读不到数据"),
        ];
        for (i, line) in lines.iter().enumerate() {
            let y = 244 + i as i32 * 22;
            label(normal, line, rp(30, y, 347, y + 22), dim, DT_LEFT);
        }
        return;
    }
    SESSION.with_borrow(|s| {
        if let Some(m) = s {
            draw_readings(dc, pad, &m.view);
        }
    });
}

unsafe fn draw_readings(dc: HDC, pad: i32, view: &View) {
    let [_, small, _, bold, _, semi, _, _] = fly_fonts();
    let (ink, dim) = (fly_text(), fly_dim());
    let latest = view.system.back().copied().unwrap_or_default();
    let memory = latest.memory;
    let (available, capacity) = memory_stats(memory);
    let gpu = view.gpu();
    let multi = view.count() > 1;
    let temperature = gpu.and_then(|(_, g)| g.temperature);
    let cpu_color = rgb(38, 119, 226);
    let gpu_color = rgb(119, 87, 217);
    let mem_color = rgb(0, 149, 127);
    let cpu_temperature = view.temperature();
    let offer_cpu = cpu_temperature.is_none() && cpu_sensor::bundled();
    let row = |y: i32, name: &str, model: &str, usage: Option<f32>, extra: &str, color: u32, action: bool| {
        let rc = |l, t, r, b| RECT {
            left: pad + sc(l),
            top: pad + sc(y + t),
            right: pad + sc(r),
            bottom: pad + sc(y + b),
        };
        let hot = action && OVER.get() == Some(Act::Monitor(Action::NextGpu));
        card_surface(dc, rc(14, 0, 362, 85), card(), sc(22), hot);
        fill(dc, rc(29, 16, 36, 23), color, sc(7));
        SelectObject(dc, semi);
        text(dc, name, rc(43, 6, 97, 32), ink, DT_LEFT);
        SelectObject(dc, small);
        text(dc, model, rc(99, 6, if action { 280 } else { 346 }, 32), dim, DT_RIGHT);
        if action && let Some((index, _)) = gpu {
            fill_a(dc, rc(290, 8, 350, 31), fly_accent(), if hot { 48 } else { 24 }, sc(14));
            text(
                dc,
                &format!("{} / {}  ›", index + 1, view.count()),
                rc(290, 7, 350, 31),
                fly_accent(),
                DT_CENTER,
            );
        }
        SelectObject(dc, bold);
        text(dc, &percent(usage), rc(29, 34, 87, 74), ink, DT_LEFT);
        SelectObject(dc, semi);
        if y == 53 && offer_cpu {
            let text_color = fly_accent();
            let hint = match cpu_sensor::status() {
                Status::Starting => t!("Запуск…","Starting…",ja:"起動中…",pt:"Iniciando…",zh:"正在启动…"),
                Status::Cancelled => t!("Нет доступа ›","Retry ›",ja:"再試行 ›",pt:"Tentar ›",zh:"未授权  ›"),
                Status::DriverFailed(_) => t!("Драйвер ›","Driver error ›",ja:"ドライバー ›",pt:"Driver ›",zh:"驱动失败  ›"),
                Status::Failed | Status::NoSensor => {
                    t!("Нет данных ›","No data ›",ja:"取得不可 ›",pt:"Sem dados ›",zh:"暂无读数  ›")
                }
                _ => t!("Включить ›","Enable temp ›",ja:"温度を有効化 ›",pt:"Ativar temp. ›",zh:"启用测温  ›"),
            };
            if OVER.get() == Some(Act::Monitor(Action::CpuDetails)) {
                fill_a(dc, rc(225, 38, 350, 70), text_color, 28, sc(14));
            }
            text(dc, hint, rc(226, 34, 342, 74), text_color, DT_RIGHT);
        } else {
            text(dc, extra, rc(226, 34, 346, 74), ink, DT_RIGHT);
        }
        rc(86, 39, 219, 69)
    };
    let chart = row(
        53,
        "CPU",
        &view.cpu_name,
        latest.cpu,
        &degrees(cpu_temperature),
        cpu_color,
        false,
    );
    history(dc, chart, view.system.iter().map(|s| s.cpu), cpu_color);
    let card = gpu.map(|(_, card)| card);
    let chart = row(
        146,
        "GPU",
        card.map_or("—", |g| &g.name),
        card.and_then(|g| g.usage),
        &degrees(temperature),
        gpu_color,
        multi,
    );
    if let Some(card) = card {
        history(
            dc,
            chart,
            view.graphics
                .iter()
                .map(|cards| cards.iter().find(|c| c.id == card.id)?.usage),
            gpu_color,
        );
    }
    let chart = row(
        239,
        t!("Память","Memory",ja:"メモリ",pt:"Memória",zh:"内存"),
        &available,
        memory.map(Memory::percent),
        &capacity,
        mem_color,
        false,
    );
    history(
        dc,
        chart,
        view.system.iter().map(|s| s.memory.map(Memory::percent)),
        mem_color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_reading_only_on_primary_tick_without_a_provider() {
        assert!(should_auto_start(POLL, true, false, None));
        assert!(!should_auto_start(POLL, false, false, None));
        assert!(!should_auto_start(POLL, true, true, None));
        assert!(!should_auto_start(POLL, true, false, Some(40.0)));
        assert!(!should_auto_start(FIRST, true, false, None));
        assert!(!should_auto_start(FLUSH, true, false, None));
        assert_ne!(
            missing_cpu_label(Status::Cancelled, true),
            missing_cpu_label(Status::NoSensor, true)
        );
        assert_ne!(
            missing_cpu_label(Status::DriverFailed(5), true),
            missing_cpu_label(Status::NoSensor, true)
        );
    }

    #[test]
    fn a_missing_sensor_never_looks_like_zero() {
        assert_eq!(percent(None), "—");
        assert_eq!(percent(Some(0.0)), "0%");
        assert!(degrees(None).ends_with('—'));
        assert!(degrees(Some(102.0)).ends_with("102°C"));
        let empty = Readout::from(&View::default());
        assert_eq!(empty.temperatures, ["—", "—"]);
        assert_eq!(empty.loads, ["—", "—", "—"]);
    }

    #[test]
    fn flyout_controls_keep_their_own_hit_targets() {
        let saved = SCALE.get();
        for scale in [1.0, 1.25, 1.5, 2.0] {
            SCALE.set(scale);
            for (x, y, action) in [(347, 26, Action::Close), (280, 26, Action::Pin), (306, 343, Action::Help)] {
                let hit = act_at(Kind::Performance, sc(x), sc(y));
                assert!(hit.is_some_and(|(_, a)| a == Act::Monitor(action)));
            }
            assert!(act_at(Kind::Performance, sc(196), sc(86)).is_none());
            assert!(act_at(Kind::Performance, sc(196), sc(185)).is_none());
            let hit = |x, y| act_at(Kind::Performance, sc(x), sc(y)).map(|(_, a)| a);
            if cpu_sensor::bundled() {
                assert!(hit(278, 105) == Some(Act::Monitor(Action::CpuDetails)));
                activate(Action::CpuDetails);
                assert!(hit(278, 105).is_none());
                assert!(hit(173, 175) == Some(Act::Monitor(Action::CpuSensor)));
                assert!(!cpu_sensor::running());
                activate(Action::Help);
            }
            assert!(hit(173, 175).is_none());
        }
        SCALE.set(saved);
    }
}
