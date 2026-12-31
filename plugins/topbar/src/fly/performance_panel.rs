//! Inline Dock readout and shared details flyout. The primary bar owns the
//! sampling session even while the optional details window is closed.
use super::*;
use crate::performance::cpu_sensor::{self, Status};
use crate::performance::{
    Memory, Monitor, View,
    options::{self, Metric, Metrics},
};
mod inline;
use inline::{READOUT, Readout};
pub(crate) use inline::{fitted_width, paint_bar, width};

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
    Settings,
    CpuDetails,
    CpuSensor,
}

thread_local! {
    static SESSION: RefCell<Option<Monitor>> = const { RefCell::new(None) };
    static SELECTED: Cell<Option<u64>> = const { Cell::new(None) };
    static FLUSH_PENDING: Cell<bool> = const { Cell::new(false) };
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
    is_open(Kind::Performance) || (!FULLSCREEN.load(Relaxed) && !DESK_HIDE.load(Relaxed))
}

pub(crate) unsafe fn sync(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let enabled = opt(Opt::NoPerformance) == 0;
    let inline = Metrics::current();
    if !enabled || !inline.cpu_reader() || opt(Opt::NoCpuSensor) != 0 {
        cpu_sensor::stop();
    }
    let metrics = inline.with_details(is_open(Kind::Performance));
    if !enabled || !visible() || metrics == Metrics::empty() {
        if SESSION.with_borrow(Option::is_some) {
            shutdown(hwnd);
        }
        return;
    }
    let interval = options::interval_ms();
    let reset_timer = SESSION.with_borrow_mut(|slot| {
        if let Some(m) = slot {
            if m.metrics == metrics && m.interval == interval {
                return false;
            }
            let reset = m.interval != interval
                || m.metrics.has(Metric::Cpu) != metrics.has(Metric::Cpu)
                || m.metrics.has(Metric::Gpu) != metrics.has(Metric::Gpu);
            m.configure(hwnd, metrics);
            refresh_bar(&m.view);
            reset
        } else {
            let mut m = Monitor::open(hwnd, metrics);
            m.view.select_on_start(SELECTED.get());
            *slot = Some(m);
            true
        }
    });
    if !reset_timer {
        return;
    }
    KillTimer(hwnd, POLL);
    if SetTimer(hwnd, FIRST, WARMUP_MS, None) == 0 {
        SetTimer(hwnd, POLL, interval, None);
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
        sync(bar());
        InvalidateRect(bar(), null(), 0);
    }
}

pub(crate) unsafe fn shutdown(hwnd: HWND) {
    FLUSH_PENDING.set(false);
    SESSION.set(None);
    inline::release();
    if !hwnd.is_null() {
        for timer in [POLL, FLUSH, FIRST] {
            KillTimer(hwnd, timer);
        }
    }
}

pub(crate) unsafe fn updated(hwnd: HWND) {
    if SESSION.with_borrow(Option::is_none) {
        return;
    }
    // Coalesce CPU, temperature and GPU completions into a single repaint.
    if !FLUSH_PENDING.replace(true) && SetTimer(hwnd, FLUSH, 50, None) == 0 {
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

// Wait for the asynchronous provider probe, or its bounded timeout. Preview
// windows and offscreen captures must never start an elevated reader.
fn should_auto_start(id: usize, primary: bool, disabled: bool, probe_complete: bool, existing: Option<f32>) -> bool {
    id == POLL && primary && !disabled && probe_complete && existing.is_none()
}

pub(crate) unsafe fn timer(hwnd: HWND, id: usize) {
    // A WM_TIMER already queued before KillTimer may arrive after the last
    // metric was disabled. Don't let FIRST rearm polling on an empty session.
    if SESSION.with_borrow(Option::is_none) {
        if is_timer(id) {
            KillTimer(hwnd, id);
        }
        FLUSH_PENDING.set(false);
        return;
    }
    match id {
        FIRST => {
            KillTimer(hwnd, FIRST);
            SetTimer(hwnd, POLL, options::interval_ms(), None);
        }
        FLUSH => {
            FLUSH_PENDING.set(false);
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
        let metrics = Metrics::current();
        let needs_power = metrics.has(Metric::CpuPower) && cpu_sensor::power_watts().is_none();
        if should_auto_start(
            id,
            hwnd == bar() && !PREVIEW.load(Relaxed),
            opt(Opt::NoCpuSensor) != 0 || !metrics.cpu_reader(),
            m.temperature_probe_complete(),
            if needs_power { None } else { m.view.temperature() },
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
    let hide =
        t!("Скрыть монитор","Hide performance monitor",ja:"モニターを非表示",pt:"Ocultar monitor",zh:"关闭性能监视器");
    let customize =
        t!("Показатели","Customize readings",ja:"表示項目を変更",pt:"Personalizar indicadores",zh:"自定义监控项目");
    menu_with_backdrop(x, None, vec![MItem::new(customize), MItem::new(hide)], false, |i| unsafe {
        if i == 0 {
            monitor_settings();
        } else {
            set_opt(Opt::NoPerformance, 1);
            relook(true);
        }
    });
}

// Existing --dump-fly test utility. Only this offscreen path waits for samples.
pub(super) fn prepare_dump() {
    let mut m = Monitor::open(null_mut(), Metrics::current().with_details(true));
    thread::sleep(std::time::Duration::from_millis(WARMUP_MS as u64));
    m.poll(true);
    thread::sleep(std::time::Duration::from_millis(450));
    m.receive();
    SESSION.set(Some(m));
}

pub(super) fn controls() -> Vec<(RECT, Act)> {
    let mut hits = vec![
        (r(199, 10, 233, 42), Act::Monitor(Action::Settings)),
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
        Action::Settings => unsafe {
            close();
            monitor_settings();
        },
        Action::Close => close(),
        Action::Pin => PINNED.set(!PINNED.get()),
        Action::Help => HELP.set(!HELP.get()),
        Action::CpuDetails => HELP.set(true),
        Action::CpuSensor => {
            if HELP.get() && cpu_sensor::bundled() {
                if !Metrics::current().cpu_reader() {
                    unsafe {
                        close();
                        monitor_settings();
                    }
                    return;
                }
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
    (format!("{label} {:.1} GB", gib(m.total - m.used)), format!("{:.1} / {:.1} GB", gib(m.used), gib(m.total)))
}

unsafe fn history(dc: HDC, rc: RECT, values: impl DoubleEndedIterator<Item = Option<f32>>, color: u32) {
    // One column per sample. Gaps, including the first rate sample, stay blank.
    let width = rc.right - rc.left;
    let height = rc.bottom - rc.top;
    let baseline = RECT { top: rc.bottom - 1, ..rc };
    fill_a(dc, baseline, color, 58, 0);
    let count = options::history_len();
    for (j, value) in values.rev().take(count).enumerate() {
        let Some(percent) = value else { continue };
        let right = rc.right - j as i32 * width / count as i32;
        let left = rc.right - (j as i32 + 1) * width / count as i32 + sc(1);
        let h = (height as f32 * percent / 100.0).round() as i32;
        fill_a(
            dc,
            RECT { left, top: rc.bottom - h.max(sc(2)).min(height), right, bottom: rc.bottom },
            color,
            if j == 0 { 255 } else { 155 },
            sc(3),
        );
    }
}

pub(super) unsafe fn draw(dc: HDC, pad: i32) {
    let [normal, small, glyph, title, _, semi, _, _] = fly_fonts();
    let (ink, dim, accent) = (fly_text(), fly_dim(), fly_accent());
    let rp = |l, t, rr, b| RECT { left: sc(l) + pad, top: sc(t) + pad, right: sc(rr) + pad, bottom: sc(b) + pad };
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
    label(title, performance::title(), rp(21, 9, 198, 43), ink, DT_LEFT);
    button(Action::Settings, rp(201, 11, 231, 41), false);
    label(glyph, "\u{E713}", rp(199, 10, 233, 42), ink, DT_CENTER);
    button(Action::Pin, rp(241, 12, 326, 40), pinned());
    let pin = if pinned() {
        t!("Открепить","Unpin",ja:"固定解除",pt:"Desafixar",zh:"取消固定")
    } else {
        t!("Закрепить","Pin",ja:"固定",pt:"Fixar",zh:"固定")
    };
    label(semi, pin, rp(241, 10, 326, 42), if pinned() { accent } else { dim }, DT_CENTER);
    button(Action::Close, rp(333, 11, 363, 41), false);
    label(glyph, "\u{E711}", rp(332, 10, 364, 42), ink, DT_CENTER);
    let help = HELP.get();
    button(Action::Help, rp(238, 331, 364, 359), false);
    let link = if help {
        t!("Назад","Back",ja:"戻る",pt:"Voltar",zh:"返回监视器")
    } else {
        t!("О датчиках","Sensor info",ja:"センサー情報",pt:"Sensores",zh:"传感器说明")
    };
    label(semi, link, rp(241, 328, 352, 362), accent, DT_RIGHT);
    let rate = tf!("{} с · за минуту","{} s · Last minute",ja:"{} 秒 · 直近 1 分",pt:"{} s · Último minuto",zh:"每 {} 秒刷新 · 近 1 分钟", options::interval_ms()/1000);
    label(small, &rate, rp(22, 328, 234, 362), dim, DT_LEFT);

    if help {
        card_surface(dc, rp(14, 53, 362, 324), sc(22), false);
        label(title, "CPU", rp(30, 66, 345, 96), ink, DT_LEFT);
        let status = cpu_sensor::status();
        let bundled = cpu_sensor::bundled();
        let fallback = SESSION.with_borrow(|session| session.as_ref().is_some_and(|m| m.view.cpu_temp.is_some()));
        let driver_error;
        let message = match status {
            _ if !Metrics::current().cpu_reader() => {
                t!("Датчики CPU отключены","CPU sensors are disabled",ja:"CPU センサーはオフです",pt:"Sensores da CPU desativados",zh:"未选择 CPU 温度或功耗，传感器已暂停")
            }
            _ if !bundled => {
                t!("Сборка без модуля","Reader not bundled in this build",ja:"このビルドには温度計がありません",pt:"Leitor ausente nesta compilação",zh:"当前开发版未打包内置测温模块")
            }
            Status::Active => {
                t!("Датчик активен","Built-in CPU sensor active",ja:"内蔵センサーで測定中",pt:"Sensor integrado ativo",zh:"内置 CPU 传感器已运行")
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
                driver_error = if code == 0 { reason.to_owned() } else { format!("{reason} · Windows {code}") };
                &driver_error
            }
            Status::Failed => {
                t!("Ошибка запуска датчика","Could not start the sensor",ja:"センサーを起動できませんでした",pt:"Não foi possível iniciar o sensor",zh:"传感器模块启动失败，请检查系统兼容性")
            }
            Status::Off if fallback => {
                t!("Внешний датчик активен","Using an existing sensor provider",ja:"既存のセンサーを使用中",pt:"Usando um sensor disponível",zh:"已有外部温度读数，功耗需内置传感器")
            }
            Status::Off if opt(Opt::NoCpuSensor) != 0 => {
                t!("Автозапуск отключён","Automatic readings are off",ja:"自動測定はオフです",pt:"Leitura automática desligada",zh:"已关闭自动采样，可在下方重新启用")
            }
            Status::Off => {
                t!("Проверка датчика…","Checking available CPU sensors…",ja:"CPU センサーを確認中…",pt:"Verificando sensores da CPU…",zh:"正在检测 CPU 温度与功耗来源")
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
            let command = if !Metrics::current().cpu_reader() {
                t!("Настроить датчики","Choose metrics",ja:"表示項目を選ぶ",pt:"Escolher métricas",zh:"选择温度或功耗指标")
            } else if cpu_sensor::running() {
                t!("Остановить датчик","Stop CPU reader",ja:"温度計を停止",pt:"Parar leitura da CPU",zh:"停止 CPU 传感器")
            } else {
                t!("Включить датчик","Enable CPU sensor",ja:"CPU 温度を有効化",pt:"Ativar temperatura da CPU",zh:"启用 CPU 传感器")
            };
            fill_a(dc, rp(28, 153, 348, 190), accent, if hover(Action::CpuSensor) { 55 } else { 27 }, sc(16));
            label(semi, command, rp(29, 153, 347, 190), accent, DT_CENTER);
        }
        fill_a(dc, rp(30, 201, 346, 202), dim, 45, 0);
        label(title, "GPU", rp(30, 212, 345, 242), ink, DT_LEFT);
        let lines = [
            t!("Мощность GPU требует NVIDIA NVML.","GPU power requires NVIDIA NVML.",ja:"GPU 電力は NVIDIA NVML に対応",pt:"Potência requer NVIDIA NVML.",zh:"显卡功耗需 NVIDIA 驱动支持 NVML"),
            t!("Нажмите на GPU для переключения карт.","Click the GPU row to switch graphics cards.",ja:"GPU 行を押してカードを切り替えます",pt:"Clique em GPU para alternar entre placas.",zh:"有多张显卡时，点击 GPU 区域切换"),
            t!("Прочерк означает отсутствие данных.","A dash means no reading is available.",ja:"「—」は取得できない項目です",pt:"Um traço indica leitura indisponível.",zh:"「—」表示暂时无数据，休眠显卡不唤醒"),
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
    let metrics = Metrics::current();
    let power = |value| format!("{}  {}", t!("Мощн.", "Power", ja:"電力", pt:"Pot.", zh:"功耗"), inline::watts(value));
    let cpu_power = metrics.has(Metric::CpuPower).then(|| power(cpu_sensor::power_watts()));
    let gpu_power = metrics.has(Metric::GpuPower).then(|| power(gpu.and_then(|(_, g)| g.power)));
    let discharge = metrics.has(Metric::Discharge).then(|| {
        format!(
            "{}  {}",
            t!("АКБ", "Battery", ja:"電池", pt:"Bateria", zh:"电池"),
            inline::battery_label(latest.battery)
        )
    });
    let offer_cpu = cpu_temperature.is_none() && cpu_sensor::bundled() && metrics.cpu_reader();
    let row = |y: i32,
               name: &str,
               model: &str,
               usage: Option<f32>,
               extra: &str,
               second: Option<&str>,
               color: u32,
               action: bool| {
        let rc =
            |l, t, r, b| RECT { left: pad + sc(l), top: pad + sc(y + t), right: pad + sc(r), bottom: pad + sc(y + b) };
        let hot = action && OVER.get() == Some(Act::Monitor(Action::NextGpu));
        card_surface(dc, rc(14, 0, 362, 85), sc(22), hot);
        fill(dc, rc(29, 16, 36, 23), color, sc(7));
        SelectObject(dc, semi);
        text(dc, name, rc(43, 6, 97, 32), ink, DT_LEFT);
        SelectObject(dc, small);
        text(dc, model, rc(99, 6, if action { 280 } else { 346 }, 32), dim, DT_RIGHT);
        if action && let Some((index, _)) = gpu {
            fill_a(dc, rc(290, 8, 350, 31), fly_accent(), if hot { 48 } else { 24 }, sc(14));
            text(dc, &format!("{} / {}  ›", index + 1, view.count()), rc(290, 7, 350, 31), fly_accent(), DT_CENTER);
        }
        SelectObject(dc, bold);
        text(dc, &percent(usage), rc(29, 34, 87, 74), ink, DT_LEFT);
        SelectObject(dc, semi);
        let first = if let Some(value) = second {
            SelectObject(dc, small);
            text(dc, value, rc(212, 54, 346, 77), ink, DT_RIGHT);
            rc(212, 31, 346, 54)
        } else {
            rc(212, 34, 346, 74)
        };
        if y == 53 && offer_cpu {
            let text_color = fly_accent();
            let hint = match cpu_sensor::status() {
                Status::Starting => t!("Запуск…","Starting…",ja:"起動中…",pt:"Iniciando…",zh:"正在启动…"),
                Status::Cancelled => t!("Нет доступа ›","Retry ›",ja:"再試行 ›",pt:"Tentar ›",zh:"未授权  ›"),
                Status::DriverFailed(_) => {
                    t!("Драйвер ›","Driver error ›",ja:"ドライバー ›",pt:"Driver ›",zh:"驱动失败  ›")
                }
                Status::Failed | Status::NoSensor => {
                    t!("Нет данных ›","No data ›",ja:"取得不可 ›",pt:"Sem dados ›",zh:"暂无读数  ›")
                }
                _ => t!("Включить ›","Enable temp ›",ja:"温度を有効化 ›",pt:"Ativar temp. ›",zh:"CPU 传感器  ›"),
            };
            if OVER.get() == Some(Act::Monitor(Action::CpuDetails)) {
                fill_a(dc, rc(222, 30, 351, 78), text_color, 28, sc(14));
            }
            text(dc, hint, first, text_color, DT_RIGHT);
        } else {
            text(dc, extra, first, ink, DT_RIGHT);
        }
        rc(89, 39, 202, 69)
    };
    let chart =
        row(53, "CPU", &view.cpu_name, latest.cpu, &degrees(cpu_temperature), cpu_power.as_deref(), cpu_color, false);
    history(dc, chart, view.system.iter().map(|s| s.cpu), cpu_color);
    let card = gpu.map(|(_, card)| card);
    let chart = row(
        146,
        "GPU",
        card.map_or("—", |g| &g.name),
        card.and_then(|g| g.usage),
        &degrees(temperature),
        gpu_power.as_deref(),
        gpu_color,
        multi,
    );
    if let Some(card) = card {
        history(dc, chart, view.graphics.iter().map(|cards| cards.iter().find(|c| c.id == card.id)?.usage), gpu_color);
    }
    let chart = row(
        239,
        t!("Память","Memory",ja:"メモリ",pt:"Memória",zh:"内存"),
        &available,
        memory.map(Memory::percent),
        &capacity,
        discharge.as_deref(),
        mem_color,
        false,
    );
    history(dc, chart, view.system.iter().map(|s| s.memory.map(Memory::percent)), mem_color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_reading_only_on_primary_tick_without_a_provider() {
        assert!(should_auto_start(POLL, true, false, true, None));
        assert!(!should_auto_start(POLL, true, false, false, None));
        assert!(!should_auto_start(POLL, false, false, true, None));
        assert!(!should_auto_start(POLL, true, true, true, None));
        assert!(!should_auto_start(POLL, true, false, true, Some(40.0)));
        assert!(!should_auto_start(FIRST, true, false, true, None));
        assert!(!should_auto_start(FLUSH, true, false, true, None));
    }

    #[test]
    fn a_missing_sensor_never_looks_like_zero() {
        assert_eq!(percent(None), "—");
        assert_eq!(percent(Some(0.0)), "0%");
        assert!(degrees(None).ends_with('—'));
        assert!(degrees(Some(102.0)).ends_with("102°C"));
    }

    #[test]
    fn flyout_controls_keep_their_own_hit_targets() {
        let saved = SCALE.get();
        for scale in [1.0, 1.25, 1.5, 2.0] {
            SCALE.set(scale);
            for (x, y, action) in [
                (216, 26, Action::Settings),
                (347, 26, Action::Close),
                (280, 26, Action::Pin),
                (306, 343, Action::Help),
            ] {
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
