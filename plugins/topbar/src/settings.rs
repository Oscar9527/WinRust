//! topbar: the bar's settings window (the gear, "Bar settings" in the bar's right-click menu): sections on the left, the
//! rows of the chosen one on the right, drawn like rust-settings in the WinRust style. Every change applies at once.
//! Keys: Up/Down move, Left/Right pick in a row of choices, Enter/Space switch, Tab goes between the two sides, Esc closes.
use super::*;
use std::rc::Rc;
#[path = "settings/monitor.rs"]
mod readouts;
mod scroll;
const MONITOR_TAB: usize = 2;

const CLASS: &str = "WinRustBarSettings"; // fg_covers() never takes it for a fullscreen app
const SIDE_W: i32 = 220; // the section list, logical px
const NAV_TOP: i32 = 62;
const NAV_H: i32 = 40;
const TOP: i32 = 76; // the first row under the section title
const ROW: i32 = 44;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Side(usize),
    Row(usize),
    Chip(usize, usize),
    Slider(usize, i32, i32),
}

enum Kind {
    Head,
    Radio(bool),
    Toggle(bool),
    Choice(Vec<String>, Option<usize>), // chips at the right end, the current one lit
    Metrics(Vec<String>, u32),
    Slider(i32, i32, i32),            // min, max, cur
    Action,
    Danger,
}

struct Row {
    label: String,
    hint: String,
    kind: Kind,
    visible: bool,
    confirm: bool, // a second click does it ("click again")
    act: Rc<dyn Fn(usize)>, // the chip's index for a Choice, 0 otherwise
}

impl Row {
    fn new(label: impl Into<String>, kind: Kind, act: impl Fn(usize) + 'static) -> Row {
        Row { label: label.into(), hint: String::new(), kind, visible: true, confirm: false, act: Rc::new(act) }
    }
    fn hint(mut self, h: impl Into<String>) -> Row {
        self.hint = h.into();
        self
    }
    fn when(mut self, visible: bool) -> Row {
        self.visible = visible;
        self
    }
    fn live(&self) -> bool {
        !matches!(self.kind, Kind::Head)
    }
}

fn head(label: &str) -> Row {
    Row::new(label, Kind::Head, |_| {})
}
fn radio(label: impl Into<String>, on: bool, f: impl Fn() + 'static) -> Row {
    Row::new(label, Kind::Radio(on), move |_| f())
}
fn toggle(label: &str, on: bool, f: impl Fn() + 'static) -> Row {
    Row::new(label, Kind::Toggle(on), move |_| f())
}
fn choice<T: Copy + PartialEq + 'static>(label: &str, opts: &[(T, String)], cur: T, f: impl Fn(T) + 'static) -> Row {
    let vals: Vec<T> = opts.iter().map(|o| o.0).collect();
    Row::new(label, Kind::Choice(opts.iter().map(|o| o.1.clone()).collect(), vals.iter().position(|&v| v == cur)), move |i| {
        if let Some(&v) = vals.get(i) {
            f(v)
        }
    })
}
fn slider(label: &str, min: i32, max: i32, cur: i32, f: impl Fn(i32) + 'static) -> Row {
    Row::new(label, Kind::Slider(min, max, cur.clamp(min, max)), move |v| f((v as i32).clamp(min, max)))
}
fn slider_value_at(x: i32, left: i32, right: i32, min: i32, max: i32) -> i32 {
    if right <= left || max <= min {
        return min;
    }
    let frac = ((x - left) as f32 / (right - left) as f32).clamp(0.0, 1.0);
    (min as f32 + frac * (max - min) as f32).round() as i32
}
fn flip(o: Opt) {
    crate::set_opt(o, (crate::opt(o) == 0) as u32);
}

thread_local! {
    static WIN: Cell<HWND> = const { Cell::new(null_mut()) };
    static SEC: Cell<usize> = const { Cell::new(0) };
    static FOCUS: Cell<Option<usize>> = const { Cell::new(None) }; // the keyboard's row in the content
    static CHIP: Cell<usize> = const { Cell::new(0) };
    static IN_SIDE: Cell<bool> = const { Cell::new(true) }; // the keyboard is in the section list
    static KEYS: Cell<bool> = const { Cell::new(false) }; // the last input was a key: the focus ring shows
    static HOVER: Cell<Option<Hit>> = const { Cell::new(None) };
    static SCROLL: Cell<i32> = const { Cell::new(0) }; // logical px
    static ARMED: Cell<bool> = const { Cell::new(false) }; // a confirm row was clicked once
    static DRAG_SLIDER: Cell<Option<(usize, i32, i32)>> = const { Cell::new(None) };
    static HITS: RefCell<Vec<(RECT, Hit)>> = const { RefCell::new(Vec::new()) }; // what the last paint drew where
}

fn window_title() -> String {
    format!("{} · WinRust Dock {}", title(), env!("CARGO_PKG_VERSION"))
}

fn title() -> &'static str {
    t!("Настройки дока", "Dock settings", ja: "Dock の設定", pt: "Configurações do Dock", zh: "Dock 设置")
}

/// Glyph, name and description of each settings section.
fn sections() -> [(&'static str, &'static str, &'static str); 6] {
    [
        ("\u{E740}", t!("Положение и размер", "Position and size", ja: "位置とサイズ", pt: "Posição e tamanho", zh: "外观与布局"), t!("У какого края экрана и насколько крупно", "Which edge of the screen, and how big", ja: "画面のどの端に置くか、どのくらいの大きさか", pt: "Em qual borda da tela e de que tamanho", zh: "调整 Dock 的位置、大小和毛玻璃效果")),
        ("\u{E8A9}", t!("Кнопки на панели", "Dock buttons", ja: "バーのボタン", pt: "Botões na barra", zh: "按钮与动效"), t!("Где они стоят и какие видны", "Where they sit and which are shown", ja: "ボタンの位置と表示するもの", pt: "Onde ficam e quais aparecem", zh: "选择常用按钮和鼠标悬停时的动效")),
        ("\u{E9D9}", performance::title(), t!("Выберите показания для панели", "Choose the readings shown on your Dock", ja:"Dock の表示項目を選択",pt:"Escolha os indicadores do Dock",zh:"选择底栏显示的指标，单击读数可查看近一分钟的趋势")),
        ("\u{E7F4}", t!("Окна и уведомления", "Windows and notifications", ja: "ウィンドウと通知", pt: "Janelas e notificações", zh: "窗口与通知"), t!("Как ведут себя окна, мониторы и уведомления", "How windows, monitors and notifications behave", ja: "ウィンドウ、モニター、通知の動作", pt: "Como janelas, monitores e notificações se comportam", zh: "管理窗口切换、多显示器和通知")),
        ("\u{E774}", t!("Язык", "Language", ja: "言語", pt: "Idioma", zh: "语言"), t!("Язык всех программ WinRust", "The language of every WinRust program", ja: "すべての WinRust プログラムの言語", pt: "O idioma de todos os programas da WinRust", zh: "选择 Dock 和开始菜单使用的语言")),
        ("\u{E777}", t!("Сброс", "Reset", ja: "リセット", pt: "Restaurar", zh: "重置"), t!("Вернуть настройки дока по умолчанию", "Restore Dock preferences to their defaults", ja: "Dock の設定を既定値に戻す", pt: "Restaurar as preferências do Dock", zh: "将 Dock 设置恢复默认值")),
    ]
}

pub(crate) fn side_name(s: i18n::style::Side) -> &'static str {
    use i18n::style::Side::*;
    match s {
        Bottom => t!("Снизу", "Bottom", ja: "下", pt: "Embaixo", zh: "底部"),
        Top => t!("Сверху", "Top", ja: "上", pt: "Em cima", zh: "顶部"),
        Left => t!("Слева", "Left", ja: "左", pt: "Esquerda", zh: "左侧"),
        Right => t!("Справа", "Right", ja: "右", pt: "Direita", zh: "右侧"),
    }
}

pub(crate) fn size_name(n: u8) -> &'static str {
    match n {
        0 => t!("Маленькая", "Small", ja: "小", pt: "Pequena", zh: "小"),
        2 => t!("Большая", "Large", ja: "大", pt: "Grande", zh: "大"),
        _ => t!("Обычная", "Normal", ja: "通常", pt: "Normal", zh: "正常"),
    }
}

pub(crate) unsafe fn glass_status_changed() {
    let h = WIN.get();
    if !h.is_null() {
        InvalidateRect(h, null(), 0);
    }
}

fn auto_glass_hint(mode: u32) -> &'static str {
    if matches!(mode, 1 | 2) || native_glass::failure().is_some() {
        ""
    } else if native_glass::active() {
        t!("Сейчас в реальном времени", "Using live blur", ja:"リアルタイムを使用中", pt:"Desfoque em tempo real", zh:"当前使用实时毛玻璃")
    } else {
        t!("Экономный режим", "Using lightweight mode", ja:"省負荷を使用中", pt:"Modo leve em uso", zh:"当前使用轻量透明")
    }
}

fn glass_hint() -> &'static str {
    match native_glass::failure() {
        Some(native_glass::Failure::HighContrast) =>
            t!("Включена высокая контрастность","High contrast is on",ja:"ハイコントラストが有効です",pt:"Alto contraste ativo",zh:"高对比度模式下使用轻量透明"),
        Some(native_glass::Failure::RemoteSession) =>
            t!("Удалённый сеанс","Remote desktop session",ja:"リモート接続中です",pt:"Área de trabalho remota",zh:"远程桌面会话中使用轻量透明"),
        _ => t!("Сбой эффекта Windows","Windows could not apply blur",ja:"Windows のぼかしを適用できません",pt:"O Windows não aplicou o desfoque",zh:"系统未能应用模糊，暂用轻量透明"),
    }
}

/// Repaints the bar in the new look; `moved` = its place or size may have changed too.
pub(crate) unsafe fn relook(moved: bool) {
    let bar = BAR.load(Relaxed) as HWND;
    if bar.is_null() { return; }
    monitor::sync(bar);
    place(bar);
    if moved {
        fs_update(bar);
        bar_anim(bar);
    }
    second::invalidate();
    InvalidateRect(bar, null(), 0);
}

/// Secondary bars use a fixed alpha cap. The main Dock has a per-pixel mask.
pub(crate) unsafe fn apply_opacity(hwnd: HWND) {
    let pct = i18n::style::bar_opacity().min(80);
    SetLayeredWindowAttributes(hwnd, 0, (255 * pct as u32 / 100) as u8, LWA_ALPHA);
}

fn pct(v: impl std::fmt::Display) -> String {
    format!("{v} %")
}

fn ui_font_label(face: &str) -> String {
    match face {
        "" => t!("Авто", "Auto", ja: "自動", pt: "Automático", zh: "自动").to_string(),
        "PingFang SC" | "苹方-简" => t!("PingFang SC", "PingFang SC", ja: "PingFang SC", pt: "PingFang SC", zh: "苹果苹方").to_string(),
        "Noto Sans SC" => t!("Noto Sans SC", "Noto Sans SC", ja: "Noto Sans SC", pt: "Noto Sans SC", zh: "思源黑体").to_string(),
        "Microsoft YaHei UI" => t!("Microsoft YaHei UI", "Microsoft YaHei UI", ja: "Microsoft YaHei UI", pt: "Microsoft YaHei UI", zh: "微软雅黑").to_string(),
        "DengXian" => t!("DengXian", "DengXian", ja: "DengXian", pt: "DengXian", zh: "等线").to_string(),
        _ => face.to_string(),
    }
}

/// The rows of section `s`, with what each one does.
unsafe fn rows(s: usize) -> Vec<Row> {
    use i18n::style::{self as st, Side};
    let mut controls = match s {
        0 => {
            let sides: Vec<_> = [Side::Bottom, Side::Top, Side::Left, Side::Right].into_iter().map(|s| (s, side_name(s).to_string())).collect();
            let blur_mode = crate::opt(Opt::BlurMode);
            let dock_aligns = [
                (1u32, t!("Слева", "Left", ja: "左", pt: "Esquerda", zh: "靠左").to_string()),
                (0u32, t!("По центру", "Center", ja: "中央", pt: "Centro", zh: "居中").to_string()),
                (2u32, t!("Справа", "Right", ja: "右", pt: "Direita", zh: "靠右").to_string()),
            ];
            let dock_gaps = [
                (1u32, "0 px".to_string()),
                (0u32, "2 px".to_string()),
                (2u32, "4 px".to_string()),
                (3u32, "8 px".to_string()),
                (4u32, "12 px".to_string()),
            ];
            let autohide_modes = [
                (st::AutoHide::Off, t!("Выкл", "Off", ja: "オフ", pt: "Desligado", zh: "关闭").to_string()),
                (st::AutoHide::Smart, t!("Когда перекрыта окном", "When covered", ja: "ウィンドウに重なる時", pt: "Ao cobrir", zh: "窗口遮挡时").to_string()),
                (st::AutoHide::Always, t!("Всегда скрывать", "Always", ja: "常に隠す", pt: "Sempre", zh: "始终自动隐藏").to_string()),
            ];
            let delays: Vec<_> = [500u32, 1000, 2000, 5000].into_iter().map(|ms| (ms, tf!("{} с", "{} s", ja: "{} 秒", pt: "{} s", zh: "{} 秒", ms as f32 / 1000.0))).collect();
            let sizes: Vec<_> = (0..3u8).map(|n| (n, size_name(n).to_string())).collect();
            let icons: Vec<_> = [50u8, 60, 70, 80, 90, 100].into_iter().map(|v| (v, pct(v))).collect();
            let texts: Vec<_> = [85u32, 100, 110, 125].into_iter().map(|v| (v, pct(v))).collect();
            let mut font_opts: Vec<(&'static str, String)> = vec![("", ui_font_label(""))];
            for f in st::installed_ui_fonts() {
                font_opts.push((f, ui_font_label(f)));
            }
            vec![
                head(t!("Положение", "Position", ja: "位置", pt: "Posição", zh: "位置")),
                toggle(t!("Показывать панель задач Windows", "Show Windows taskbar", ja: "Windows タスクバーを表示", pt: "Mostrar barra de tarefas do Windows", zh: "同时显示 Windows 任务栏"), crate::opt(Opt::ShowWindowsBar) != 0, || {
                    flip(Opt::ShowWindowsBar);
                    relook(true);
                }),
                choice(t!("Где панель", "Where the bar is", ja: "バーの位置", pt: "Onde fica a barra", zh: "Dock 位置"), &sides, st::side(), |s| {
                    st::set_side(s);
                    relook(true);
                }),
                choice(t!("Выравнивание дока", "Dock alignment", ja: "ドックの配置", pt: "Alinhamento do dock", zh: "水平对齐"), &dock_aligns, crate::opt(Opt::DockAlign), |v| {
                    crate::set_opt(Opt::DockAlign, v);
                    relook(true);
                }).when(dock()),
                choice(t!("Отступ дока от края", "Dock edge distance", ja: "ドックの端からの余白", pt: "Distância da borda", zh: "距屏幕边缘"), &dock_gaps, crate::opt(Opt::DockGap), |v| {
                    crate::set_opt(Opt::DockGap, v);
                    relook(true);
                }).when(dock()),
                choice(t!("Автоматически скрывать панель", "Auto-hide taskbar", ja: "タスクバーを自動的に隠す", pt: "Ocultar barra automaticamente", zh: "自动隐藏 Dock"), &autohide_modes, st::autohide_mode(), |m| {
                    st::set_autohide_mode(m); // the reserved strip comes or goes with it
                    relook(true);
                }),
                choice(t!("Прятать, если включено, через", "When hiding is on, hide after", ja: "自動的に隠すまでの時間", pt: "Com ocultação ativa, esconder após", zh: "隐藏延迟"), &delays, match crate::opt(Opt::HideDelay) { 0 => 2000, v => v }, |ms| {
                    crate::set_opt(Opt::HideDelay, if ms == 2000 { 0 } else { ms })
                }).when(st::autohide_mode() != st::AutoHide::Off),
                choice(t!("Размытие", "Dock blur", ja:"ぼかし",pt:"Desfoque",zh:"背景模糊"), &[
                    (0u32, t!("Авто","Auto",ja:"自動",pt:"Auto",zh:"自动").to_string()),
                    (1, t!("В реальном времени","Real time",ja:"リアルタイム",pt:"Tempo real",zh:"实时毛玻璃").to_string()),
                    (2, t!("Экономный","Lightweight",ja:"省負荷",pt:"Leve",zh:"轻量透明").to_string()),
                ], match blur_mode { value @ 1..=2=>value,_=>0 }, |mode| {
                    crate::set_opt(Opt::BlurMode, mode);
                    native_glass::refresh(BAR.load(Relaxed) as HWND);
                }).hint(auto_glass_hint(blur_mode)).when(dock()),
                Row::new(t!("Повторить размытие","Retry live blur",ja:"ぼかしを再試行",pt:"Tentar desfoque novamente",zh:"重试实时毛玻璃"),Kind::Action,|_| {
                    native_glass::refresh(BAR.load(Relaxed) as HWND);
                }).hint(glass_hint())
                  .when(dock() && blur_mode != 2 && native_glass::failure().is_some()),
                choice(t!("Интенсивность оттенка", "Dock tint strength", ja: "Dock の色の濃さ", pt: "Intensidade da cor", zh: "背景着色强度"), &[100u8, 85, 70, 55, 40].map(|v| (v, pct(v))), st::bar_opacity(), |v| {
                    st::set_bar_opacity(v);
                    relook(false);
                }),
                head(t!("Размер", "Size", ja: "サイズ", pt: "Tamanho", zh: "大小")),
                choice(t!("Панель", "Bar", ja: "バー", pt: "Barra", zh: "Dock 大小"), &sizes, st::bar_size(), |n| {
                    st::set_bar_size(n);
                    relook(true);
                }),
                choice(t!("Значки", "Icons", ja: "アイコン", pt: "Ícones", zh: "图标"), &icons, st::icon_size(), |v| {
                    st::set_icon_size(v);
                    reload_icons();
                    relook(false);
                }),
                slider(t!("Плотность значков", "Icon compactness", ja: "アイコンの間隔", pt: "Compactação dos ícones", zh: "图标紧凑度"), 0, 100, crate::icon_compact_pct(), |v| {
                    let stored = if v == 50 { 0 } else { (v as u32) + 1 };
                    if crate::opt(Opt::IconCompact) != stored {
                        crate::set_opt(Opt::IconCompact, stored);
                        relook(true);
                    }
                }),
                choice(t!("Текст", "Text", ja: "文字", pt: "Texto", zh: "文字"), &texts, match crate::opt(Opt::FontPct) { 0 => 100, p => p }, |v| {
                    crate::set_opt(Opt::FontPct, if v == 100 { 0 } else { v });
                    crate::evict_gp_font_cache();
                    relook(false);
                }),
                choice(t!("Шрифт интерфейса", "UI font", ja: "UI フォント", pt: "Fonte da interface", zh: "界面字体"), &font_opts, st::ui_font_choice(), |face| {
                    st::set_ui_font_choice(face);
                    crate::evict_gp_font_cache();
                    relook(false);
                }),
            ]
        }
        1 => {
            let tb = |f: fn()| move || {
                f();
                relook(true);
            };
            vec![
                head(t!("Меню «Пуск» WinRust", "WinRust Start menu", ja: "WinRust スタート メニュー", pt: "Menu Iniciar do WinRust", zh: "开始菜单与交互")),
                toggle(t!("Показывать кнопку Windows", "Show Start button", ja: "Windows ボタンを表示", pt: "Mostrar botão do Windows", zh: "显示开始按钮"), crate::opt(Opt::ShowStart) != 0, tb(|| { flip(Opt::ShowStart); LAST_WAVE.set(None); second::invalidate(); })),
                toggle(t!("Увеличение значков Dock", "Magnify glass Dock icons", ja: "Dock アイコンを拡大", pt: "Ampliar ícones do Dock", zh: "悬停放大图标"), crate::opt(Opt::NoMagnify) == 0, tb(|| { flip(Opt::NoMagnify); LAST_WAVE.set(None); second::invalidate(); })).when(glass_magnify()),
                head(t!("Какие видны", "Which are shown", ja: "表示するボタン", pt: "Quais aparecem", zh: "快捷按钮")),
                toggle(t!("Поиск", "Search", ja: "検索", pt: "Pesquisa", zh: "搜索"), crate::opt(Opt::NoSearch) == 0, tb(|| {
                    flip(Opt::NoSearch);
                    if opt(Opt::NoSearch) != 0 { set_opt(Opt::SearchPill, 0); }
                })),
                toggle(t!("Широкое поле поиска", "Wide search field", ja: "幅の広い検索ボックス", pt: "Campo de pesquisa largo", zh: "宽搜索框"), opt(Opt::SearchPill) != 0 && opt(Opt::NoSearch) == 0, tb(|| {
                    let enable = opt(Opt::NoSearch) != 0 || opt(Opt::SearchPill) == 0;
                    if enable { set_opt(Opt::NoSearch, 0); }
                    set_opt(Opt::SearchPill, u32::from(enable));
                })).when(!vert()),
                toggle(t!("Представление задач", "Task View", ja: "タスク ビュー", pt: "Visão de Tarefas", zh: "任务视图"), crate::opt(Opt::NoTaskView) == 0, tb(|| flip(Opt::NoTaskView))),
                toggle(t!("Кнопки перезагрузки и выключения", "Restart and shut down buttons", ja: "再起動とシャットダウンのボタン", pt: "Botões de reiniciar e desligar", zh: "重启和关机按钮"), crate::power_shown(), tb(|| crate::set_power_shown(!crate::power_shown()))),
                Row::new(performance::title(), Kind::Action, |_| monitor_settings())
                    .hint(t!("Настроить показания","Choose readings",ja:"表示項目の設定",pt:"Escolher indicadores",zh:"自定义监控项目")),
                toggle(t!("Сенсорная клавиатура", "Touch keyboard", ja: "タッチ キーボード", pt: "Teclado virtual", zh: "触摸键盘"), crate::opt(Opt::Keyboard) != 0, tb(|| flip(Opt::Keyboard))),
                // this window stays one right click on the bar away
                toggle(t!("Шестерёнка", "Settings gear", ja: "設定の歯車", pt: "Engrenagem", zh: "设置齿轮"), crate::opt(Opt::NoGear) == 0, tb(|| flip(Opt::NoGear))).hint(t!("эти настройки есть и по ПКМ на панели", "also on right-click on the bar", ja: "バーの右クリックでも開けます", pt: "também no botão direito da barra", zh: "也可右键 Dock 打开设置")),
            ]
        }
        MONITOR_TAB => readouts::rows(),
        3 => {
            let mut rows = Vec::new();
            if !LEGACY_TASKBAR {
                rows.push(head(t!("Рабочий стол", "Desktop", ja: "デスクトップ", pt: "Área de trabalho", zh: "桌面")));
                rows.push(toggle(t!("Повторять Win+D при сбое", "Retry Win+D if nothing changes", ja: "Win+D が効かないときに再試行", pt: "Repetir Win+D se nada mudar", zh: "Win+D 无响应时重试一次"), show_desktop::enabled(), || {
                    set_opt(Opt::DesktopRetry, if show_desktop::enabled() { 2 } else { 1 });
                    show_desktop::sync();
                }).hint(t!("Отслеживает Win+D без перехвата ввода", "Detects Win+D in the background without blocking input", ja: "入力を遮らずにバックグラウンドで Win+D を検出", pt: "Detecta Win+D em segundo plano sem bloquear a entrada", zh: "在后台识别 Win+D，不拦截按键")));
            }
            if LEGACY_TASKBAR {
                rows.extend([
                    head(t!("Окна", "Windows", ja: "ウィンドウ", pt: "Janelas", zh: "窗口")),
                    toggle(
                        t!("Двойной клик по рабочему столу скрывает значки", "Double-click empty desktop to hide icons", ja: "デスクトップ空白のダブルクリックでアイコンを隠す", pt: "Duplo clique na área de trabalho oculta ícones", zh: "双击桌面空白处隐藏/显示图标"),
                        st::desk_dblclick_hide(),
                        || st::set_desk_dblclick_hide(!st::desk_dblclick_hide()),
                    ),
                    toggle(t!("Прилипают к краям экрана и друг к другу", "Snap to screen edges and to each other", ja: "画面の端やほかのウィンドウに吸着", pt: "Grudam nas bordas da tela e umas nas outras", zh: "吸附到屏幕边缘和其他窗口"), crate::stick(), || crate::set_stick(!crate::stick())),
                    Row::new(t!("Разложить открытые окна плиткой", "Tile the open windows", ja: "開いているウィンドウを並べて表示", pt: "Organizar as janelas abertas lado a lado", zh: "平铺打开的窗口"), Kind::Action, |_| {
                        DestroyWindow(WIN.get()); // an action on the windows: this one gets out of the way, as the menu did
                        tile_windows();
                    })
                    .hint("Ctrl+Alt+T"),
                ]);
            }
            rows.extend([
                head(t!("Несколько мониторов", "Several monitors", ja: "複数のモニター", pt: "Vários monitores", zh: "多显示器")),
                toggle(t!("Панель на каждом мониторе", "A bar on every monitor", ja: "すべてのモニターにバー", pt: "Uma barra em cada monitor", zh: "每个显示器都有任务栏"), second::enabled(), || {
                    second::set_enabled(!second::enabled());
                    refresh_windows();
                    relook(true);
                }),
                toggle(t!("Панель каждого монитора: только его окна", "Each bar shows only its monitor's windows", ja: "各モニターのバーはそのモニターのウィンドウだけ", pt: "Cada barra mostra só as janelas do seu monitor", zh: "每个任务栏只显示本显示器的窗口"), crate::opt(Opt::OwnMonitor) != 0, || {
                    flip(Opt::OwnMonitor);
                    refresh_windows();
                    relook(true);
                }).when(second::enabled()),
                toggle(t!("Клик по кнопке с несколькими окнами показывает превью", "Clicking a button with several windows shows previews", ja: "複数ウィンドウのボタンをクリックするとプレビュー", pt: "Clicar num botão com várias janelas mostra miniaturas", zh: "点击多窗口按钮时显示预览"), crate::opt(Opt::ClickPreview) != 0, || flip(Opt::ClickPreview)),
            ]);
            if LEGACY_TASKBAR {
                rows.extend([
                    toggle(t!("Alt+Tab показывает окна только своего монитора", "Alt+Tab shows only the windows of its monitor", ja: "Alt+Tab はそのモニターのウィンドウだけを表示", pt: "Alt+Tab mostra só as janelas do próprio monitor", zh: "Alt+Tab 只显示本显示器上的窗口"), st::alttab_per_monitor(), || st::set_alttab_per_monitor(!st::alttab_per_monitor())),
                    toggle(t!("PrtSc снимает выбранную область", "PrtSc captures a region", ja: "PrtSc で範囲を切り取る", pt: "PrtSc captura uma região", zh: "PrtSc 截取所选区域"), crate::opt(Opt::PrtScRegion) != 0, || flip(Opt::PrtScRegion)),
                    toggle(t!("Крупные карточки Alt+Tab", "Large Alt+Tab cards", ja: "Alt+Tab のカードを大きく", pt: "Cartões grandes no Alt+Tab", zh: "Alt+Tab 大卡片"), crate::opt(Opt::BigAltTab) != 0, || flip(Opt::BigAltTab)),
                    toggle(t!("Alt+Tab: выбор окна мышью при наведении", "Alt+Tab: hovering picks a window", ja: "Alt+Tab: ポインターを重ねて選択", pt: "Alt+Tab: passar o mouse seleciona", zh: "Alt+Tab：鼠标悬停即选中"), crate::opt(Opt::NoAltHover) == 0, || flip(Opt::NoAltHover)),
                    head(t!("Уведомления", "Notifications", ja: "通知", pt: "Notificações", zh: "通知")),
                    toggle(t!("Всплывают у часов (без Проводника)", "Pop up by the clock (without Explorer)", ja: "時計のそばに表示 (エクスプローラーなし)", pt: "Aparecem perto do relógio (sem o Explorer)", zh: "在时钟旁弹出（无资源管理器时）"), crate::opt(Opt::NoToasts) == 0, || flip(Opt::NoToasts)),
                ]);
            }
            rows
        }
        4 => {
            use i18n::Lang::*;
            let mut v = vec![head(t!("Язык всех программ WinRust", "The language of every WinRust program", ja: "すべての WinRust プログラムの言語", pt: "O idioma de todos os programas da WinRust", zh: "选择 Dock 和开始菜单使用的语言"))];
            v.extend([En, Ru, Ja, Pt, Zh, Cs].into_iter().map(|l| {
                radio(l.name(), l == lang!(), move || {
                    i18n::set_lang(l);
                    InvalidateRect(BAR.load(Relaxed) as HWND, null(), 0);
                })
            }));
            v
        }
        _ => vec![
            head(t!("По умолчанию", "Defaults", ja: "既定値", pt: "Padrões", zh: "默认值")),
            Row {
                confirm: true,
                ..Row::new(t!("Сбросить всё по умолчанию", "Reset everything to defaults", ja: "すべて初期設定に戻す", pt: "Restaurar tudo ao padrão", zh: "将所有设置恢复默认"), Kind::Danger, |_| {
                    i18n::style::reset_all();
                    st::set_ui_font_choice("");
                    set_power_shown(true);
                    second::set_enabled(true);
                    crate::OPTS.iter().for_each(|o| crate::set_opt(o.0, u32::from(matches!(o.0,Opt::ShowStart))));
                    show_desktop::sync();
                    evict_gp_font_cache();
                    reload_icons();
                    refresh_windows();
                    LAST_WAVE.set(None);
                    relook(true);
                })
            },
        ],
    };
    controls.retain(|r| r.visible);
    controls
}

/// The next row the keyboard can stand on after `from`, downwards or upwards; stays put at the ends.
fn step(live: &[bool], from: Option<usize>, down: bool) -> Option<usize> {
    let mut i = from;
    loop {
        i = match (i, down) {
            (None, true) => Some(0),
            (None, false) => live.len().checked_sub(1),
            (Some(k), true) => (k + 1 < live.len()).then_some(k + 1),
            (Some(k), false) => k.checked_sub(1),
        };
        match i {
            None => return from.or_else(|| live.iter().position(|&l| l)),
            Some(k) if live[k] => return Some(k),
            _ => {}
        }
    }
}

/// How far `n` rows can scroll in a content area `h` logical px high.
fn max_scroll(n: usize, h: i32) -> i32 {
    (TOP + ROW * n as i32 + 24 - h).max(0)
}

/// The scroll that shows row `i` whole, moving as little as possible from `now`.
fn keep_visible(now: i32, i: usize, h: i32) -> i32 {
    let (t, b) = (ROW * i as i32, TOP + ROW * (i as i32 + 1) + 12);
    now.min(t).max(b - h)
}

/// Opens the window, or brings the open one to the front.
pub(crate) unsafe fn monitor_settings() {
    bar_settings();
    let h=WIN.get();
    if !h.is_null() {
        IN_SIDE.set(true);
        goto(h, MONITOR_TAB);
    }
}

pub(crate) unsafe fn bar_settings() {
    let w = WIN.get();
    if !w.is_null() && IsWindow(w) != 0 {
        if IsIconic(w) != 0 {
            ShowWindow(w, SW_RESTORE);
        }
        SetForegroundWindow(w);
        return;
    }
    fly::close(); // a flyout still open (the clock's, a menu) fades out
    let (hi, class) = (GetModuleHandleW(null()), wide(CLASS));
    let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hi, hIcon: LoadIconW(hi, 1 as _), hCursor: LoadCursorW(null_mut(), IDC_ARROW), lpszClassName: class.as_ptr(), ..zeroed() };
    RegisterClassW(&wc); // 0 the second time: the class is there already
    // in the middle of the monitor the bar is on
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromWindow(BAR.load(Relaxed) as HWND, MONITOR_DEFAULTTOPRIMARY), &mut mi);
    let a = mi.rcWork;
    let (ww, wh) = (sc(840).min(a.right - a.left), sc(600).min(a.bottom - a.top));
    SEC.set(0);
    FOCUS.set(None);
    IN_SIDE.set(true);
    SCROLL.set(0);
    ARMED.set(false);
    HOVER.set(None);
    let h = CreateWindowExW(0, class.as_ptr(), wide(&window_title()).as_ptr(), WS_OVERLAPPEDWINDOW & !WS_MAXIMIZEBOX, a.left + (a.right - a.left - ww) / 2, a.top + (a.bottom - a.top - wh) / 2, ww, wh, null_mut(), null_mut(), hi, null());
    if h.is_null() {
        return;
    }
    WIN.set(h);
    frame(h);
    ShowWindow(h, SW_SHOW);
    SetForegroundWindow(h);
}

/// Title bar and border in the style's colours (Windows 11; older Windows keeps its own), as in rust-settings.
unsafe fn frame(h: HWND) {
    let p = pal();
    let set = |attr: u32, v: u32| windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(h, attr, &v as *const u32 as _, 4);
    set(20, !style().light() as u32); // dark caption buttons, except on the light styles
    set(35, mix(p.bg, p.text, 0.03)); // caption: one surface with the section list
    set(36, p.text);
    set(34, mix(p.bg, p.text, 0.1));
    set(33, if style().square() { 1 } else { 2 });
}

/// The content height in logical px.
unsafe fn content_h(h: HWND) -> i32 {
    let mut rc: RECT = zeroed();
    GetClientRect(h, &mut rc);
    (rc.bottom as f32 / SCALE.get()) as i32
}

unsafe fn goto(h: HWND, s: usize) {
    if s != SEC.get() {
        SEC.set(s);
        FOCUS.set(None);
        SCROLL.set(0);
        ARMED.set(false);
        CHIP.set(0);
        HOVER.set(None);
        HITS.with_borrow_mut(Vec::clear);
    }
    InvalidateRect(h, null(), 0);
}

/// Runs row `i` (chip `opt` of a row of choices; a click beside the chips only puts the focus there) and shows the result.
fn activation_value(kind: &Kind, selected: Option<usize>) -> Option<usize> {
    match (kind, selected) {
        (Kind::Choice(options, current), None) if !options.is_empty() => Some(current.map_or(0, |v| (v + 1) % options.len())),
        (Kind::Choice(..) | Kind::Slider(..) | Kind::Metrics(..), value) => value,
        _ => Some(0),
    }
}

pub(super) unsafe fn report_save_failure(h: HWND) {
    if i18n::style::take_save_error() {
        DRAG_SLIDER.set(None);
        if GetCapture() == h { ReleaseCapture(); }
        let text = t!("Не удалось сохранить настройки. Проверьте права доступа к %APPDATA%.", "Could not save settings. Check write access to %APPDATA%.", ja: "設定を保存できません。%APPDATA% の権限を確認してください。", pt: "Não foi possível salvar. Verifique as permissões de %APPDATA%.", zh: "设置未能保存，请检查当前账户对 %APPDATA% 的写入权限。");
        MessageBoxW(h, wide(text).as_ptr(), wide(&window_title()).as_ptr(), MB_OK | MB_ICONWARNING);
    }
}

unsafe fn activate(h: HWND, i: usize, opt: Option<usize>) {
    let Some(r) = rows(SEC.get()).into_iter().nth(i).filter(Row::live) else { return };
    let armed = ARMED.replace(false);
    if r.confirm && !armed {
        ARMED.set(true);
    } else if let Some(value) = activation_value(&r.kind, opt) {
        (r.act)(value);
        report_save_failure(h);
    }
    if IsWindow(h) == 0 {
        return; // the action closed the window
    }
    SetWindowTextW(h, wide(&window_title()).as_ptr()); // the language may have changed
    frame(h);
    InvalidateRect(h, null(), 0);
}

unsafe fn key(h: HWND, vk: u16) {
    let rs = rows(SEC.get());
    let live: Vec<bool> = rs.iter().map(Row::live).collect();
    let n = sections().len();
    FOCUS.set(FOCUS.get().filter(|&i| live.get(i).copied().unwrap_or(false)));
    KEYS.set(true);
    match vk {
        VK_ESCAPE => {
            DestroyWindow(h);
            return;
        }
        VK_TAB => IN_SIDE.set(!IN_SIDE.get()),
        VK_UP | VK_DOWN if IN_SIDE.get() => goto(h, if vk == VK_UP { SEC.get().saturating_sub(1) } else { (SEC.get() + 1).min(n - 1) }),
        VK_RIGHT | VK_RETURN if IN_SIDE.get() => IN_SIDE.set(false),
        VK_UP | VK_DOWN | VK_HOME | VK_END if !IN_SIDE.get() => {
            let to = match vk {
                VK_HOME => step(&live, None, true),
                VK_END => step(&live, None, false),
                _ => step(&live, FOCUS.get(), vk == VK_DOWN),
            };
            FOCUS.set(to);
            CHIP.set(0);
        }
        VK_LEFT | VK_RIGHT if !IN_SIDE.get() => match FOCUS.get().and_then(|i| rs.get(i).map(|r| (i, &r.kind))) {
            Some((_, Kind::Metrics(o, _))) => {
                CHIP.set(if vk == VK_LEFT { CHIP.get().saturating_sub(1) } else { (CHIP.get()+1).min(o.len().saturating_sub(1)) });
            }
            Some((i, Kind::Choice(o, cur))) => {
                let c = cur.unwrap_or(0);
                let to = if vk == VK_LEFT { c.saturating_sub(1) } else { (c + 1).min(o.len() - 1) };
                if Some(to) != *cur {
                    activate(h, i, Some(to));
                }
            }
            Some((i, Kind::Slider(min, max, cur))) => {
                let step_v = if vk == VK_LEFT { -5 } else { 5 };
                let to = (cur + step_v).clamp(*min, *max);
                if to != *cur {
                    activate(h, i, Some(to as usize));
                }
            }
            _ if vk == VK_LEFT => IN_SIDE.set(true),
            _ => {}
        },
        VK_RETURN | VK_SPACE if !IN_SIDE.get() => {
            if let Some(i) = FOCUS.get() {
                let selected = matches!(rs[i].kind, Kind::Metrics(..)).then_some(CHIP.get());
                activate(h, i, selected);
            }
        }
        _ => return,
    }
    if !IN_SIDE.get() {
        FOCUS.set(FOCUS.get().or_else(|| step(&live, None, true)));
        if let Some(i) = FOCUS.get() {
            SCROLL.set(keep_visible(SCROLL.get(), i, content_h(h)));
        }
    }
    InvalidateRect(h, null(), 0);
}

fn hit_in(hits: &[(RECT, Hit)], x: i32, y: i32) -> Option<Hit> {
    hits.iter().rev().find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map(|&(_, h)| h)
}

unsafe fn hit(x: i32, y: i32) -> Option<Hit> {
    HITS.with_borrow(|v| hit_in(v, x, y))
}

unsafe fn paint(h: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let wdc = BeginPaint(h, &mut ps);
    let mut cr: RECT = zeroed();
    GetClientRect(h, &mut cr);
    let (cw, ch) = (cr.right, cr.bottom);
    let (dc, bmp) = (CreateCompatibleDC(wdc), CreateCompatibleBitmap(wdc, cw, ch));
    let old = SelectObject(dc, bmp);
    SetBkMode(dc, TRANSPARENT as i32);
    let p = pal();
    let (card, side, line) = (card(), rgb(234, 241, 250), rgb(219, 228, 239));
    let hover_c = mix(card, p.accent, 0.045);
    let (face, gface) = (wide(ui_face()), wide(winrust_common::style::icon_face()));
    let font = |f: &[u16], px: i32, wt: i32| CreateFontW(-sc(px), 0, 0, 0, wt, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr());
    let (f_body, f_title, f_small, f_head, f_glyph) = (font(&face, 14, 400), font(&face, 21, 600), font(&face, 12, 400), font(&face, 13, 600), font(&gface, 15, 400));
    let of = SelectObject(dc, f_body);
    let hov = HOVER.get();
    let keys = KEYS.get();
    let ring = |r: RECT, rad: i32| {
        fill(dc, r, p.accent, rad);
        fill(dc, RECT { left: r.left + sc(2), top: r.top + sc(2), right: r.right - sc(2), bottom: r.bottom - sc(2) }, card, rad - sc(4));
    };
    let mut hits = Vec::new();
    fill(dc, cr, p.bg, 0);
    winrust_common::style::backdrop(dc, RECT { left: sc(SIDE_W), ..cr }, SCALE.get());
    fill(dc, RECT { right: sc(SIDE_W), ..cr }, side, 0);
    fill(dc, RECT { left: sc(SIDE_W), right: sc(SIDE_W) + 1, ..cr }, line, 0);

    // The same resource supplies the window, shortcuts and navigation header.
    let icon=LoadImageW(GetModuleHandleW(null()),1 as _,IMAGE_ICON,sc(34),sc(34),LR_SHARED) as HICON;
    DrawIconEx(dc,sc(16),sc(12),icon,sc(34),sc(34),0,null_mut(),DI_NORMAL);
    SelectObject(dc,f_head);
    text(dc,"WinRust Dock",RECT{left:sc(59),top:sc(10),right:sc(SIDE_W-8),bottom:sc(32)},p.text,DT_LEFT);
    SelectObject(dc,f_small);
    text(dc,env!("CARGO_PKG_VERSION"),RECT{left:sc(59),top:sc(30),right:sc(SIDE_W-8),bottom:sc(48)},p.dim,DT_LEFT);

    // the section list
    let secs = sections();
    for (i, (glyph, name, _)) in secs.iter().enumerate() {
        let r = RECT { left: sc(10), top: sc(NAV_TOP + NAV_H * i as i32), right: sc(SIDE_W - 10), bottom: sc(NAV_TOP + NAV_H * (i as i32 + 1) - 2) };
        let sel = i == SEC.get();
        if sel || hov == Some(Hit::Side(i)) {
            fill(dc, r, if sel { card } else { mix(side, p.accent, 0.06) }, rr(16));
        }
        if sel && keys && IN_SIDE.get() {
            fill(dc, RECT { top: r.bottom - sc(2), ..r }, p.accent, 0);
        }
        SelectObject(dc, f_glyph);
        text(dc, glyph, RECT { left: r.left + sc(12), right: r.left + sc(36), ..r }, if sel { p.accent } else { p.dim }, DT_CENTER);
        SelectObject(dc, f_body);
        text(dc, name, RECT { left: r.left + sc(46), ..r }, if sel { p.text } else { mix(p.dim, p.text, 0.5) }, DT_LEFT);
        hits.push((r, Hit::Side(i)));
    }

    // the chosen section
    let (cl, crt) = (sc(SIDE_W + 28), cw - sc(28));
    let (_, name, sub) = secs[SEC.get().min(secs.len() - 1)];
    SelectObject(dc, f_title);
    text(dc, name, RECT { left: cl, top: sc(14), right: crt, bottom: sc(48) }, p.text, DT_LEFT);
    SelectObject(dc, f_small);
    text(dc, sub, RECT { left: cl, top: sc(44), right: crt, bottom: sc(65) }, p.dim, DT_LEFT);
    let rs = rows(SEC.get());
    let limit=max_scroll(rs.len(),(ch as f32/SCALE.get()) as i32);
    let scroll=SCROLL.get().clamp(0,limit);
    SCROLL.set(scroll);
    let saved = SaveDC(dc);
    IntersectClipRect(dc, sc(SIDE_W) + 1, sc(TOP - 8), cw, ch);
    let y_of = |i: usize| sc(TOP + ROW * i as i32 - scroll);
    // one card behind each run of rows between captions
    let mut i = 0;
    while i < rs.len() {
        if !rs[i].live() {
            i += 1;
            continue;
        }
        let s = i;
        while i < rs.len() && rs[i].live() {
            i += 1;
        }
        fill(dc, RECT { left: cl, top: y_of(s), right: crt, bottom: y_of(i) }, card, rr(22));
    }
    for (i, r) in rs.iter().enumerate() {
        let rc = RECT { left: cl, top: y_of(i), right: crt, bottom: y_of(i + 1) };
        if rc.bottom < 0 || rc.top > ch {
            continue;
        }
        if let Kind::Head = r.kind {
            SelectObject(dc, f_head);
            text(dc, &r.label, RECT { left: cl + sc(4), top: rc.bottom - sc(30), right: crt, bottom: rc.bottom - sc(6) }, p.dim, DT_LEFT);
            continue;
        }
        if i > 0 && rs[i - 1].live() {
            fill(dc, RECT { left: cl + sc(16), top: rc.top, right: crt - sc(16), bottom: rc.top + 1 }, line, 0);
        }
        let focused = keys && !IN_SIDE.get() && FOCUS.get() == Some(i);
        let inner = RECT { left: rc.left + sc(4), top: rc.top + sc(3), right: rc.right - sc(4), bottom: rc.bottom - sc(3) };
        if focused {
            ring(inner, rr(12));
        }
        if hov == Some(Hit::Row(i)) && !matches!(r.kind, Kind::Slider(..)) {
            fill(dc, if focused { RECT { left: inner.left + sc(2), top: inner.top + sc(2), right: inner.right - sc(2), bottom: inner.bottom - sc(2) } } else { inner }, hover_c, rr(10));
        }
        let (lx, mut rx) = (rc.left + sc(16), rc.right - sc(16));
        let cy = (rc.top + rc.bottom) / 2;
        hits.push((rc, Hit::Row(i))); // chips below are pushed afterwards so hit() finds them first
        let mut label_c = p.text;
        match &r.kind {
            Kind::Radio(on) => {
                let d = sc(9);
                fill(dc, RECT { left: rx - 2 * d, top: cy - d, right: rx, bottom: cy + d }, if *on { p.accent } else { mix(card, p.text, 0.35) }, 2 * d);
                fill(dc, RECT { left: rx - 2 * d + sc(2), top: cy - d + sc(2), right: rx - sc(2), bottom: cy + d - sc(2) }, card, 2 * d);
                if *on {
                    fill(dc, RECT { left: rx - d - sc(4), top: cy - sc(4), right: rx - d + sc(4), bottom: cy + sc(4) }, p.accent, sc(8));
                    label_c = p.accent;
                }
                rx -= sc(30);
            }
            Kind::Toggle(on) => {
                let (w, th) = (sc(40), sc(22));
                let tr = RECT { left: rx - w, top: cy - th / 2, right: rx, bottom: cy - th / 2 + th };
                fill(dc, tr, if *on { p.accent } else { rgb(188,198,211) }, th);
                let k = th - sc(6);
                let kx = if *on { tr.right - k - sc(3) } else { tr.left + sc(3) };
                fill(dc, RECT { left: kx, top: tr.top + sc(3), right: kx + k, bottom: tr.top + sc(3) + k }, on_accent(), k);
                rx -= w + sc(14);
            }
            Kind::Choice(opts, _) | Kind::Metrics(opts, _) => {
                SelectObject(dc, f_small);
                let multi=matches!(r.kind,Kind::Metrics(..));
                let mut ws:Vec<i32>=opts.iter().map(|o|(text_size(dc,f_small,o).0+sc(if multi{34}else{22})).max(sc(if multi{67}else{48}))).collect();
                // Keep the full choice group in the content pane, including
                // translated labels, extra installed fonts and small displays.
                let gap=sc(if multi {6} else {2});
                let gaps = gap * (ws.len() as i32 - 1).max(0);
                let budget = (rx - lx - sc(96) - gaps).max(ws.len() as i32);
                let natural = ws.iter().sum::<i32>();
                if natural > budget {
                    for w in &mut ws { *w = (*w * budget / natural).max(1); }
                }
                let mut x = rx - ws.iter().sum::<i32>() - gaps;
                let pill = sc(if multi {28} else {25});
                if !multi {
                    fill(dc,RECT{left:x-sc(2),top:cy-pill/2-sc(2),right:rx+sc(2),bottom:cy-pill/2+pill+sc(2)},rgb(235,239,245),rr(16));
                }
                for (k, o) in opts.iter().enumerate() {
                    let pr = RECT { left: x, top: cy - pill / 2, right: x + ws[k], bottom: cy - pill / 2 + pill };
                    let on = match &r.kind {
                        Kind::Metrics(_, mask) => mask & (1 << k) != 0,
                        Kind::Choice(_, cur) => *cur == Some(k),
                        _ => false,
                    };
                    let hot=hov==Some(Hit::Chip(i,k));
                    let color=if on {rgb(0,86,195)} else {rgb(57,70,91)};
                    let mut label=pr;
                    if multi {
                        fill(dc,pr,if on {rgb(212,232,255)} else if hot {rgb(223,232,245)} else {rgb(239,243,248)},rr(14));
                        if on && ws[k] >= sc(58) {
                            SelectObject(dc,f_glyph);
                            text(dc,"\u{E73E}",RECT{left:pr.left+sc(5),right:pr.left+sc(24),..pr},color,DT_CENTER);
                            SelectObject(dc,f_small);
                            label.left+=sc(16);
                        }
                    } else if on || hot {
                        if on {fill(dc,RECT{bottom:pr.bottom+sc(1),..pr},rgb(211,220,232),rr(13));}
                        fill(dc,pr,if on {card} else {rgb(222,230,241)},rr(13));
                    }
                    text(dc,o,label,color,DT_CENTER);
                    if focused && matches!(r.kind, Kind::Metrics(..)) && CHIP.get()==k {
                        fill(dc, RECT {top:pr.bottom+sc(2),bottom:pr.bottom+sc(4),..pr},p.accent,0);
                    }
                    hits.push((pr, Hit::Chip(i, k)));
                    x += ws[k] + gap;
                }
                rx -= ws.iter().sum::<i32>() + gaps + sc(12);
            }
            Kind::Slider(min, max, cur) => {
                SelectObject(dc, f_small);
                let val_txt = pct(*cur);
                let val_w = text_size(dc, f_small, "100 %").0.max(sc(42));
                text(dc, &val_txt, RECT { left: rx - val_w, right: rx, ..rc }, p.text, DT_RIGHT);
                let tr = rx - val_w - sc(12);
                let tw = sc(164);
                let tl = tr - tw;
                let th = sc(6);
                fill(dc, RECT { left: tl, top: cy - th / 2, right: tr, bottom: cy - th / 2 + th }, mix(card, p.text, 0.16), th);
                let frac = if *max > *min { (*cur - *min) as f32 / (*max - *min) as f32 } else { 0.0 }.clamp(0.0, 1.0);
                let kx = tl + (frac * tw as f32).round() as i32;
                if kx > tl {
                    fill(dc, RECT { left: tl, top: cy - th / 2, right: kx.max(tl + th), bottom: cy - th / 2 + th }, p.accent, th);
                }
                let kr = sc(8);
                fill(dc, RECT { left: kx - kr, top: cy - kr, right: kx + kr, bottom: cy + kr }, p.accent, kr * 2);
                fill(dc, RECT { left: kx - kr + sc(2), top: cy - kr + sc(2), right: kx + kr - sc(2), bottom: cy + kr - sc(2) }, on_accent(), kr * 2);
                hits.push((RECT { left: tl - kr, top: rc.top + sc(4), right: tr + kr, bottom: rc.bottom - sc(4) }, Hit::Slider(i, tl, tr)));
                rx = tl - sc(14);
            }
            Kind::Action => {
                SelectObject(dc, f_glyph);
                text(dc, "\u{E76C}", RECT { left: rx - sc(16), right: rx, ..rc }, p.dim, DT_RIGHT);
                rx -= sc(26);
            }
            Kind::Danger => label_c = i18n::style::BAD,
            Kind::Head => {}
        }
        let hint = if r.confirm && ARMED.get() { t!("Нажмите ещё раз, чтобы подтвердить", "Click again to confirm", ja: "もう一度クリックして確定", pt: "Clique de novo para confirmar", zh: "再次点击以确认") } else { r.hint.as_str() };
        let mut hint_w = 0;
        if !hint.is_empty() {
            // Keep the label and choices intact on narrow windows. text_size
            // selects its font into the DC, so measure the hint last.
            let choice = matches!(&r.kind, Kind::Choice(..));
            let room = if choice { rx - lx - text_size(dc, f_body, &r.label).0 - sc(20) } else { (rx - lx) / 2 };
            let width = text_size(dc, f_small, hint).0;
            if !choice || width <= room {
                hint_w = width.min(room);
                text(dc, hint, RECT { left: rx - hint_w, right: rx, ..rc }, if r.confirm { i18n::style::BAD } else { p.dim }, DT_RIGHT);
                hint_w += sc(12);
            }
        }
        SelectObject(dc, f_body);
        text(dc, &r.label, RECT { left: lx, right: rx - hint_w, ..rc }, label_c, DT_LEFT);
    }
    RestoreDC(dc, saved);
    scroll::paint(dc,cw,ch,limit,scroll);
    let top = sc(TOP - 8); // rows scrolled under the title take no clicks
    hits.retain_mut(|(r, h)| {
        if matches!(h, Hit::Side(_)) {
            return true;
        }
        r.top = r.top.max(top);
        r.bottom = r.bottom.min(ch);
        r.left = r.left.max(sc(SIDE_W) + 1);
        r.right = r.right.min(cw);
        r.bottom > r.top && r.right > r.left
    });
    HITS.set(hits);
    BitBlt(wdc, 0, 0, cw, ch, dc, 0, 0, SRCCOPY);
    SelectObject(dc, of);
    for f in [f_body, f_title, f_small, f_head, f_glyph] {
        DeleteObject(f);
    }
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    EndPaint(h, &ps);
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, (lp >> 16 & 0xFFFF) as i16 as i32);
    match msg {
        WM_PAINT => paint(h),
        WM_ERASEBKGND => return 1,
        WM_SIZE => {
            InvalidateRect(h, null(), 0);
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp as *mut MINMAXINFO);
            mm.ptMinTrackSize = POINT { x: sc(620), y: sc(420) };
        }
        WM_MOUSEMOVE => {
            if scroll::drag(h,y) {return 0;}
            if let Some((row_i, tl, tr)) = DRAG_SLIDER.get() {
                if let Some(Row { kind: Kind::Slider(min, max, _), .. }) = rows(SEC.get()).into_iter().nth(row_i) {
                    let v = slider_value_at(x, tl, tr, min, max);
                    activate(h, row_i, Some(v as usize));
                }
                return 0;
            }
            let mut te = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut te);
            let now = hit(x, y);
            if HOVER.replace(now) != now {
                InvalidateRect(h, null(), 0);
            }
        }
        WM_MOUSELEAVE => {
            if HOVER.replace(None).is_some() {
                InvalidateRect(h, null(), 0);
            }
        }
        WM_LBUTTONDOWN => {
            KEYS.set(false);
            if scroll::down(h,x,y) {return 0;}
            match hit(x, y) {
                Some(Hit::Side(s)) => {
                    IN_SIDE.set(true);
                    goto(h, s);
                }
                Some(Hit::Row(i)) => {
                    IN_SIDE.set(false);
                    FOCUS.set(Some(i));
                    CHIP.set(0);
                    activate(h, i, None);
                }
                Some(Hit::Chip(i, k)) => {
                    IN_SIDE.set(false);
                    FOCUS.set(Some(i));
                    CHIP.set(k);
                    activate(h, i, Some(k));
                }
                Some(Hit::Slider(i, tl, tr)) => {
                    IN_SIDE.set(false);
                    FOCUS.set(Some(i));
                    DRAG_SLIDER.set(Some((i, tl, tr)));
                    SetCapture(h);
                    if let Some(Row { kind: Kind::Slider(min, max, _), .. }) = rows(SEC.get()).into_iter().nth(i) {
                        let v = slider_value_at(x, tl, tr, min, max);
                        activate(h, i, Some(v as usize));
                    }
                }
                None => {}
            }
        }
        WM_LBUTTONUP => {
            if DRAG_SLIDER.take().is_some() || scroll::end(h) {
                ReleaseCapture();
            }
        }
        WM_CAPTURECHANGED => {
            scroll::end(h);
            DRAG_SLIDER.set(None);
        }
        WM_MOUSEWHEEL => {
            let d = (wp >> 16) as i16 as i32;
            SCROLL.set((SCROLL.get() - d * ROW / 120 * 2).max(0)); // paint clamps the bottom end
            HOVER.set(None);
            InvalidateRect(h, null(), 0);
        }
        WM_KEYDOWN => key(h, wp as u16),
        WM_DESTROY => {
            scroll::clear();
            DRAG_SLIDER.set(None);
            WIN.set(null_mut());
            HITS.set(Vec::new());
        }
        m if m == i18n::style::msg() => {
            i18n::style::reload(); // the bar's own window procedure may not have run yet
            SetWindowTextW(h, wide(&window_title()).as_ptr());
            frame(h);
            InvalidateRect(h, null(), 0);
        }
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_skip_captions_and_stop_at_the_ends() {
        let live = [false, true, true, false, true];
        assert_eq!(step(&live, None, true), Some(1)); // the caption on top is skipped
        assert_eq!(step(&live, Some(2), true), Some(4));
        assert_eq!(step(&live, Some(4), true), Some(4)); // the last row stays
        assert_eq!(step(&live, Some(1), false), Some(1)); // so does the first
        assert_eq!(step(&live, None, false), Some(4));
        assert_eq!(step(&[false], None, true), None);
    }

    #[test]
    fn scrolling_keeps_the_focused_row_in_view() {
        assert_eq!(max_scroll(3, 600), 0);
        assert_eq!(max_scroll(20, 600), TOP + ROW * 20 + 24 - 600);
        assert_eq!(keep_visible(0, 2, 600), 0); // already in view
        let s = keep_visible(0, 19, 600);
        assert!(TOP + ROW * 20 - s <= 600 && s > 0); // scrolled down just enough
        assert_eq!(keep_visible(s, 0, 600), 0); // and back up for the first row
    }

    #[test]
    fn hit_in_prefers_chip_over_containing_row() {
        let row_r = RECT { left: 248, top: 120, right: 800, bottom: 164 };
        let chip_r = RECT { left: 560, top: 128, right: 680, bottom: 156 };
        let hits = vec![(row_r, Hit::Row(2)), (chip_r, Hit::Chip(2, 1))];
        assert_eq!(hit_in(&hits, 600, 140), Some(Hit::Chip(2, 1)));
        assert_eq!(hit_in(&hits, 300, 140), Some(Hit::Row(2)));
        assert_eq!(hit_in(&hits, 100, 140), None);
    }

    #[test]
    fn auto_blur_explains_the_current_material_only_for_automatic_mode() {
        assert!(!native_glass::active());
        assert!(!auto_glass_hint(0).is_empty());
        assert_eq!(auto_glass_hint(u32::MAX), auto_glass_hint(0));
        assert!(auto_glass_hint(1).is_empty());
        assert!(auto_glass_hint(2).is_empty());
    }

    #[test]
    fn every_section_has_a_title_and_rows() {
        assert_eq!(title(), "Настройки дока");
        assert!(window_title().ends_with(env!("CARGO_PKG_VERSION")));
        for s in 0..sections().len() {
            assert!(unsafe { rows(s) }.iter().any(Row::live), "section {s} has nothing to change");
        }
    }

    #[test]
    fn controls_apply_and_reload_in_a_private_profile() {
        const CHILD: &str = "WINRUST_SETTINGS_TEST_PROFILE";
        if let Some(profile) = std::env::var_os(CHILD) {
            assert_eq!(std::env::var_os("APPDATA").unwrap(), profile);
            assert_eq!(BAR.load(Relaxed), 0);
            assert!(glass_magnify());
            for (index, (option, name)) in OPTS.iter().enumerate() {
                assert_eq!(*option as usize, index, "{name}");
                assert_eq!(opt(*option), u32::from(matches!(option, Opt::ShowStart)));
            }
            // Exercise the actual row callbacks. Rebuild rows after each
            // action, exactly as a settings repaint does.
            for section in [0, 1, MONITOR_TAB, 3] {
                let controls = unsafe { rows(section) };
                for control in controls {
                    let read = || unsafe { rows(section) }.into_iter().find(|r| r.label == control.label).unwrap();
                    match control.kind {
                        Kind::Toggle(before) => {
                            (control.act)(0);
                            assert!(matches!(read().kind, Kind::Toggle(v) if v != before), "{}", control.label);
                            (control.act)(0);
                            assert!(matches!(read().kind, Kind::Toggle(v) if v == before), "{}", control.label);
                        }
                        Kind::Choice(options, Some(original)) => {
                            for (i, label) in options.iter().enumerate() {
                                (control.act)(i);
                                assert!(matches!(read().kind, Kind::Choice(_, Some(v)) if v == i), "{} / {}", control.label, label);
                            }
                            (control.act)(original);
                        }
                        Kind::Metrics(opts, initial) => {
                            for k in 0..opts.len() {
                                (control.act)(k);
                                assert!(matches!(read().kind, Kind::Metrics(_, mask) if mask == initial ^ (1<<k)));
                                (control.act)(k);
                                assert!(matches!(read().kind, Kind::Metrics(_, mask) if mask == initial));
                            }
                        }
                        Kind::Slider(_, _, original) => {
                            (control.act)(73);
                            assert!(matches!(read().kind, Kind::Slider(_, _, 73)));
                            (control.act)(original as usize);
                        }
                        _ => {}
                    }
                    assert!(!i18n::style::take_save_error(), "{}", control.label);
                }
            }
            let buttons = unsafe { rows(1) };
            assert!(!buttons.iter().any(|r| matches!(r.label.as_str(), "Виджеты" | "Загрузка процессора" | "Занятая память")));
            assert_eq!(unsafe {rows(MONITOR_TAB)}.iter().any(|r| r.label == "Автозапуск датчика CPU"), performance::cpu_sensor::bundled());
            assert_eq!(opt(Opt::NoCpuSensor), 0);
            let wide_search = buttons.iter().find(|r| r.label == "Широкое поле поиска").unwrap();
            set_opt(Opt::NoSearch, 1);
            (wide_search.act)(0);
            assert_eq!((opt(Opt::NoSearch), opt(Opt::SearchPill)), (0, 1));
            assert_eq!(lead_keys().iter().filter(|&&k| k == SEARCH).count(), 4);
            return;
        }
        let dir = std::env::temp_dir().join(format!("winrust-settings-{}-{}", std::process::id(), unsafe { now_ms() }));
        std::fs::create_dir(&dir).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("controls_apply_and_reload_in_a_private_profile")
            .env(CHILD, &dir).env("APPDATA", &dir).env("ProgramData", dir.join("shared"))
            .env_remove("WINRUST_STYLE").status().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(status.success());
    }

    #[test]
    fn choice_labels_and_keyboard_advance_but_explicit_chips_win() {
        let options = vec!["a".into(), "b".into()];
        let choice = Kind::Choice(options.clone(), Some(0));
        assert_eq!(activation_value(&choice, None), Some(1));
        assert_eq!(activation_value(&choice, Some(0)), Some(0));
        assert_eq!(activation_value(&Kind::Choice(options, Some(1)), None), Some(0));
        assert_eq!(activation_value(&Kind::Slider(0, 100, 45), None), None);
    }

    #[test]
    fn slider_value_clamps_and_interpolates() {
        assert_eq!(slider_value_at(50, 100, 260, 0, 100), 0);
        assert_eq!(slider_value_at(100, 100, 260, 0, 100), 0);
        assert_eq!(slider_value_at(180, 100, 260, 0, 100), 50);
        assert_eq!(slider_value_at(260, 100, 260, 0, 100), 100);
        assert_eq!(slider_value_at(320, 100, 260, 0, 100), 100);
    }
}
