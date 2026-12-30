//! Optional text pills supplied by user mods via %LOCALAPPDATA%\WinRust\widgets.txt.
//! CPU and RAM readings belong exclusively to the performance monitor.
use super::*;
use std::sync::Mutex;

static TEXTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static STAMP: Mutex<Option<std::time::SystemTime>> = Mutex::new(None);

fn file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|a| PathBuf::from(a).join(r"WinRust\widgets.txt"))
}

fn texts() -> Vec<String> {
    TEXTS.lock().unwrap().clone()
}

/// Poll the mod file timestamp once a second. Reload only when it changes.
pub(crate) fn poll() -> bool {
    let Some(f) = file() else { return false };
    let stamp = std::fs::metadata(&f).and_then(|m| m.modified()).ok();
    if *STAMP.lock().unwrap() == stamp {
        return false;
    }
    *STAMP.lock().unwrap() = stamp;
    let new = parse(&std::fs::read_to_string(&f).unwrap_or_default());
    let mut t = TEXTS.lock().unwrap();
    let changed = *t != new;
    *t = new;
    changed
}

/// At most 6 widgets of at most 40 characters: a mod must not push the tray off the bar.
fn parse(s: &str) -> Vec<String> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| l.chars().take(40).collect()).take(6).collect()
}

const PAD: i32 = 10; // inside a pill, each side
const GAP: i32 = 4;

/// The width the widgets take on the bar (0 without any, or on a side bar).
pub(crate) fn width() -> i32 {
    let t = texts();
    if t.is_empty() || vert() {
        return 0;
    }
    unsafe {
        let [_, f_small, _, _] = bar_fonts();
        let dc = CreateCompatibleDC(null_mut());
        let w: i32 = t.iter().map(|s| text_size(dc, f_small, s).0 + 2 * sc(PAD) + sc(GAP)).sum();
        DeleteDC(dc);
        w + sc(GAP)
    }
}

pub(crate) unsafe fn paint(dc: HDC, x0: i32, top: i32, bot: i32) {
    let t = texts();
    if t.is_empty() || vert() {
        return;
    }
    let [_, f_small, _, _] = bar_fonts();
    let mut x = x0 + sc(GAP);
    let (pt, pb) = (top + sc(4), bot - sc(4));
    for s in &t {
        let w = text_size(dc, f_small, s).0 + 2 * sc(PAD);
        if crate::glass() {
            crate::fill_a(dc, RECT { left: x, top: pt, right: x + w, bottom: pb }, rgb(255, 255, 255), 76, sc(8));
        } else if !crate::clear() {
            fill(dc, RECT { left: x, top: pt, right: x + w, bottom: pb }, mix(pal().bg, pal().hover, 0.8), sc(8));
        }
        SelectObject(dc, f_small);
        text(dc, s, RECT { left: x, top: pt, right: x + w, bottom: pb }, crate::bar_ink(), DT_CENTER);
        x += w + sc(GAP);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn caps() {
        let many = (0..9).map(|i| format!("w{i}")).collect::<Vec<_>>().join("\n");
        assert_eq!(super::parse(&many).len(), 6);
        assert_eq!(super::parse(&"x".repeat(80))[0].chars().count(), 40);
        assert_eq!(super::parse("\n  \nCPU 5%\n"), vec!["CPU 5%"]);
    }
}
