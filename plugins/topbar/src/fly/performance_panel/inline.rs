//! The same plan measures and paints a readout. Sensor values never change
//! a hit target's position. On compact screens keep the user's first choice.
use super::*;
use crate::bar_readout::Labels;
use crate::performance::{
    Battery,
    options::{CPU, GPU, Metric, Metrics, RAM},
};
use Metric::*;

#[derive(Default, PartialEq, Hash)]
pub(super) struct Readout([String; 9]);

pub(super) fn watts(value: Option<f32>) -> String {
    match value {
        Some(w) if w.is_finite() && w > 0. && w < 0.1 => "<0.1 W".into(),
        Some(w) if w.is_finite() && (0.1..100.).contains(&w) => format!("{w:.1} W"),
        Some(w) if (100.0..=5000.).contains(&w) => format!("{w:.0} W"),
        _ => "— W".into(),
    }
}

pub(super) fn battery_label(battery: Battery) -> String {
    match battery {
        Battery::Discharge(w) => watts(Some(w)),
        Battery::Connected => t!("Сеть","AC",ja:"電源",pt:"AC",zh:"接电").into(),
        Battery::Unknown => "— W".into(),
    }
}

impl From<&View> for Readout {
    fn from(view: &View) -> Self {
        let latest = view.system.back().copied().unwrap_or_default();
        let gpu = view.gpu().map(|(_, g)| g);
        let metrics = Metrics::current();
        let mut out = Self::default();
        for group in GROUPS {
            for &metric in group.1 {
                if !metrics.has(metric) {
                    continue;
                }
                out.0[metric as usize] = match metric {
                    Cpu => percent(latest.cpu),
                    Gpu => percent(gpu.and_then(|g| g.usage)),
                    Memory => percent(latest.memory.map(crate::performance::Memory::percent)),
                    Used => latest.memory.map_or_else(
                        || "— GB".into(),
                        |m| {
                            let n = m.used as f64 / 1073741824.;
                            if n < 100. { format!("{n:.1} GB") } else { format!("{n:.0} GB") }
                        },
                    ),
                    CpuPower => watts(cpu_sensor::power_watts()),
                    GpuPower => watts(gpu.and_then(|g| g.power)),
                    Discharge => battery_label(latest.battery),
                    CpuTemp | GpuTemp => {
                        let t = if metric == CpuTemp { view.temperature() } else { gpu.and_then(|g| g.temperature) };
                        t.map_or_else(|| "—°".to_owned(), |v| format!("{v:.0}°C"))
                    }
                };
            }
        }
        out
    }
}

thread_local! {
    static LABELS:RefCell<Labels>=const{RefCell::new(Labels::empty())};
    pub(super) static READOUT: RefCell<Readout> = RefCell::new(Readout::default());
}

pub(super) fn release() {
    LABELS.set(Labels::empty());
    READOUT.set(Readout::default());
}

const GROUPS: [(&str, &[Metric]); 4] = [("CPU", &CPU), ("GPU", &GPU), ("RAM", &RAM), ("BAT", &[Discharge])];
const GAP: i32 = 8;
const GAUGE: i32 = 32;

fn digits(m: Metric) -> i32 {
    match m {
        Cpu | Gpu | Memory => 36,
        CpuTemp | GpuTemp => 43,
        Used => 57,
        _ => 55,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Hash)]
enum Mode {
    Rows,
    Tiles,
    Stack,
    Gauge,
}

#[derive(Clone, Copy)]
struct Plan {
    mode: Mode,
    size: i32,
    metrics: Metrics,
}

impl Plan {
    fn new(metrics: Metrics, vertical: bool, room: i32) -> Self {
        let mut rows = 0;
        let mut tiles = 0;
        let mut stack = 0;
        let mut count = 0;
        for (i, (_, group)) in GROUPS.iter().enumerate() {
            let mut chosen = group.iter().copied().filter(|&m| metrics.has(m));
            let Some(first) = chosen.next() else { continue };
            count += 1;
            let tile = digits(first).max(38) + GAP;
            tiles += tile;
            stack += 38 + chosen.clone().count() as i32 * 17;
            let row = digits(first) + chosen.map(digits).sum::<i32>();
            if i < 2 {
                rows = rows.max(35 + row);
            } else if i == 2 && metrics.has(Memory) && metrics.has(Used) {
                rows += 82;
            } else {
                rows += tile;
            }
        }
        let (mode, size) = if count == 0 {
            (Mode::Gauge, GAUGE)
        } else if vertical && stack + GAP <= room {
            (Mode::Stack, stack + GAP)
        } else if !vertical && rows + GAP <= room {
            (Mode::Rows, rows + GAP)
        } else if !vertical && tiles + GAP <= room {
            (Mode::Tiles, tiles + GAP)
        } else {
            (Mode::Gauge, GAUGE)
        };
        Self { mode, size, metrics }
    }
}

fn font_len(v: i32) -> i32 {
    let pct = match opt(Opt::FontPct) {
        0 => 100,
        n => n.clamp(85, 125) as i32,
    };
    sc((v * pct + 50) / 100)
}

fn fitted(room: i32) -> Plan {
    let metrics = Metrics::current();
    let mut plan = Plan::new(metrics, vert(), i32::MAX);
    if font_len(plan.size) > room {
        plan = Plan::new(metrics, vert(), plan.size - 1);
        if font_len(plan.size) > room {
            plan = Plan::new(metrics, vert(), 0);
        }
    }
    plan
}

pub(crate) fn width() -> i32 {
    fitted_width(i32::MAX)
}

pub(crate) fn fitted_width(room: i32) -> i32 {
    if opt(Opt::NoPerformance) != 0 { 0 } else { font_len(fitted(room).size) }
}

pub(crate) unsafe fn paint_bar(dc: HDC, rc: RECT, hot: i32) {
    if rc.left >= rc.right || rc.top >= rc.bottom {
        return;
    }
    let vertical = vert();
    let plan = fitted(if vertical { rc.bottom - rc.top } else { rc.right - rc.left });
    let hover = hv(PERFORMANCE, hot == PERFORMANCE || is_open(Kind::Performance));
    let ink = bar_ink();
    let dim = mix(bar_dim(), pal().accent, 0.65 * hover + 0.25 * press_t(PERFORMANCE));
    let key = READOUT.with_borrow(|text| key_of((plan.mode, plan.metrics, dim, ink, text)));
    LABELS.with_borrow_mut(|s| s.draw(dc, rc, key, |dc, r| paint_labels(dc, r, plan, dim, ink)));
}

unsafe fn paint_labels(dc: HDC, rc: RECT, plan: Plan, dim: u32, ink: u32) {
    let [_, small, glyph, _] = bar_fonts();
    let old = SelectObject(dc, small);
    if plan.mode == Mode::Gauge {
        SelectObject(dc, glyph);
        text(dc, "\u{E9D9}", rc, dim, DT_CENTER);
        SelectObject(dc, old);
        return;
    }

    let center = (rc.top + rc.bottom) / 2;
    let h = font_len(17).min((rc.bottom - rc.top) / 2);
    let at = |row: i32, l: i32, r: i32| RECT {
        left: rc.left + font_len(l),
        right: (rc.left + font_len(r)).min(rc.right),
        top: center + (row - 1) * h,
        bottom: center + row * h,
    };
    READOUT.with_borrow(|data| {
        let val = |m: Metric| {
            let s = &data.0[m as usize];
            if s.is_empty() { "—" } else { s.as_str() }
        };
        let mut start = GAP / 2;
        let mut edge = start;
        let both = plan.metrics.any(&CPU) && plan.metrics.any(&GPU);
        for (i, (name, group)) in GROUPS.into_iter().enumerate() {
            let mut chosen = group.iter().copied().filter(|&m| plan.metrics.has(m));
            let Some(first) = chosen.next() else { continue };
            if plan.mode == Mode::Stack {
                let line = |y| RECT { top: rc.top + font_len(y), bottom: rc.top + font_len(y + 17), ..rc };
                text(dc, name, line(start), dim, DT_CENTER);
                start += 17;
                for m in std::iter::once(first).chain(chosen) {
                    let compact = val(m).replace(" GB", "G").replace(" W", "W").replace("°C", "°");
                    text(dc, &compact, line(start), ink, DT_CENTER);
                    start += 17;
                }
                start += 4;
            } else if plan.mode == Mode::Rows && i < 2 {
                let line = |l, r| {
                    let mut b = at(i as i32, l, r);
                    if !both {
                        b.top = center - h;
                        b.bottom = center + h;
                    }
                    b
                };
                text(dc, name, line(start, start + 31), dim, DT_LEFT);
                let mut x = start + 30;
                for m in std::iter::once(first).chain(chosen) {
                    let next = x + digits(m);
                    text(dc, val(m), line(x, next), ink, DT_RIGHT);
                    x = next;
                }
                edge = edge.max(x + 5);
            } else {
                start = start.max(edge);
                if plan.mode == Mode::Rows && i == 2 && plan.metrics.has(Memory) && plan.metrics.has(Used) {
                    text(dc, name, at(0, start + 3, start + 39), dim, DT_LEFT);
                    text(dc, val(Memory), at(0, start + 38, start + 78), ink, DT_RIGHT);
                    text(dc, val(Used), at(1, start, start + 78), ink, DT_RIGHT);
                    start += 82;
                } else {
                    let end = start + digits(first).max(38) + GAP;
                    text(dc, name, at(0, start, end), dim, DT_CENTER);
                    text(dc, val(first), at(1, start, end), ink, DT_CENTER);
                    start = end;
                }
            }
        }
    });
    SelectObject(dc, old);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_layout_reserves_only_requested_columns() {
        let full = Plan::new(Metrics::from_bits(511), false, 1000);
        let default = Plan::new(Metrics::default(), false, 1000);
        assert!(default.size < full.size && default.size > GAUGE);
        for mask in 0..512 {
            let set = Metrics::from_bits(mask);
            for vert in [true, false] {
                let plan = Plan::new(set, vert, 1000);
                assert_eq!(plan.mode == Mode::Gauge, mask == 0);
                let tiny = Plan::new(set, vert, 45);
                assert!(tiny.size <= 45);
                assert_eq!(Plan::new(set, vert, plan.size).size, plan.size);
            }
        }
    }
    #[test]
    fn watts_have_units_and_unknown_is_not_zero() {
        assert_eq!(watts(None), "— W");
        assert_eq!(watts(Some(f32::NAN)), "— W");
        assert_eq!(watts(Some(-1.)), "— W");
        assert_eq!(watts(Some(0.03)), "<0.1 W");
        assert_eq!(watts(Some(18.79)), "18.8 W");
        assert_eq!(watts(Some(143.2)), "143 W");
        assert_eq!(watts(Some(2048.2)), "2048 W");
        assert_eq!(watts(Some(5001.)), "— W");
    }
}
