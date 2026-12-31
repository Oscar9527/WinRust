//! A second line of defence when the shell keeps its own position. Only
//! the part of a raised icon that would go under a visible panel is affected.
//! The bar, wave centres, running indicators and hit targets stay in place.
use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
struct Edge {
    left: i32,
    right: i32,
    bottom: i32,
}

thread_local! {
    static EDGE: Cell<Option<Edge>> = const { Cell::new(None) };
}

// Reuse the foreground/visibility events and the existing shell watch. Never
// enumerate shell windows from the per-icon paint loop.
pub(super) unsafe fn refresh(bar: HWND, foreground: HWND) {
    let edge = if !foreground.is_null()
        && !bar.is_null()
        && glass_magnify()
        && !at_top()
        && !native_taskbar::yielded()
    {
        obstacle(bar, foreground)
    } else {
        None
    };
    let previous = EDGE.replace(edge);
    if previous != edge && !bar.is_null() {
        InvalidateRect(bar, null(), 0);
    }
}

unsafe fn obstacle(bar: HWND, fg: HWND) -> Option<Edge> {
    let mut window = RECT::default();
    if GetWindowRect(bar, &mut window) == 0 {
        return None;
    }
    let pill = bar_top();
    let zone = RECT {
        left: window.left,
        right: window.right,
        top: pill - dock_pad().1 - sc(2),
        bottom: pill + bar_h(),
    };
    if let Some((w, r)) = visible_panel(fg)
        && menu_sized(w, r)
    {
        return intersects(zone, r).then_some(Edge {
            left: r.left,
            right: r.right,
            bottom: r.bottom,
        });
    }
    // Some hosts publish only a full-monitor window. Do not move it or
    // interpret it as the visible menu. Check the actual strip above the
    // Dock, and only constrain the wave if the shell covers that strip.
    let x = (zone.left + zone.right) / 2;
    let hit = WindowFromPoint(POINT {
        x,
        y: pill - sc(12),
    });
    if hit.is_null() {
        return None;
    }
    let root = GetAncestor(hit, GA_ROOT);
    if root.is_null() || kind(&exe_of(root)).is_none() {
        return None;
    }
    Some(Edge {
        left: zone.left,
        right: zone.right,
        bottom: pill,
    })
}

#[derive(Clone, Copy, Default)]
pub(crate) struct IconSpace {
    edge: Option<Edge>,
    floor: i32,
}

pub(crate) fn icon_space(window: RECT, pill_bottom: i32) -> IconSpace {
    IconSpace {
        edge: EDGE.get().map(|e| Edge {
            left: e.left - window.left - sc(2),
            right: e.right - window.left + sc(2),
            bottom: e.bottom - window.top + sc(2),
        }),
        floor: pill_bottom - sc(6),
    }
}

impl IconSpace {
    // Preserve the resting size. First reduce the lift, then limit only
    // excess zoom if a full-size magnified icon still cannot fit.
    pub(crate) fn fit(self, x: f32, top: f32, size: f32, base: f32) -> (f32, f32) {
        let Some(edge) = self.edge else {
            return (top, size);
        };
        if x + size * 0.5 <= edge.left as f32
            || x - size * 0.5 >= edge.right as f32
            || top >= edge.bottom as f32
        {
            return (top, size);
        }
        let ceiling = (edge.bottom as f32).min(self.floor as f32 - base.min(size));
        let fitted = size.min(self.floor as f32 - ceiling);
        (top.max(ceiling), fitted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_pixel_gap_keeps_zoom_visible_and_does_not_change_neighbors() {
        // 56px pill, bottom of Start 5px above it. Coordinates are relative
        // to the outer window with a 52px transparent drawing margin.
        let space = IconSpace {
            edge: Some(Edge {
                left: 98,
                right: 742,
                bottom: 49,
            }),
            floor: 102,
        };
        let base = 34.0;
        let peak = base * 1.88;
        let top = 78.0 - peak * 0.5 - (peak - base) * 0.82;
        let (y, size) = space.fit(410.0, top, peak, base);
        assert!(y >= 49.0 && y + size <= 102.0 && size > base);
        assert_eq!(space.fit(410.0, 61.0, base, base), (61.0, base));
        assert_eq!(space.fit(40.0, top, peak, base), (top, peak));
        assert_eq!(
            IconSpace::default().fit(410.0, top, peak, base),
            (top, peak)
        );
        assert_eq!(space.fit(98.0, 43.0, 42.0, base), (49.0, 42.0));
    }

    #[test]
    fn moving_the_bar_or_dismissing_the_menu_releases_the_constraint() {
        let window = RECT {
            left: -2000,
            top: 1000,
            right: -100,
            bottom: 1122,
        };
        EDGE.set(Some(Edge {
            left: -1450,
            right: -800,
            bottom: 1047,
        }));
        let space = icon_space(window, 108);
        assert_eq!(space.fit(600.0, 15.0, 64.0, 34.0), (49.0, 53.0));
        let moved = RECT {
            top: 1050,
            ..window
        };
        assert_eq!(
            icon_space(moved, 108).fit(600.0, 15.0, 64.0, 34.0),
            (15.0, 64.0)
        );
        unsafe {
            refresh(null_mut(), null_mut());
        }
        assert_eq!(
            icon_space(window, 108).fit(600.0, 15.0, 64.0, 34.0),
            (15.0, 64.0)
        );
    }
}
