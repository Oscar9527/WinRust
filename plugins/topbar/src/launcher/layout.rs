use super::*;

pub(super) const W: i32 = 708;
pub(super) const H: i32 = 578;
pub(super) const PINS_PER_PAGE: usize = 6;

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub scale: f32,
}
impl Layout {
    pub fn fit(area: RECT, limit: RECT, scale: f32) -> Self {
        let scale = scale
            .min((limit.right - limit.left).max(1) as f32 / W as f32)
            .min((limit.bottom - limit.top).max(1) as f32 / H as f32);
        let w = (W as f32 * scale).round() as i32;
        let h = (H as f32 * scale).round() as i32;
        let x = (area.left + (area.right - area.left - w) / 2)
            .clamp(limit.left, (limit.right - w).max(limit.left));
        let y = (area.top + (area.bottom - area.top - h) / 2)
            .clamp(limit.top, (limit.bottom - h).max(limit.top));
        Self { x, y, w, h, scale }
    }
    pub unsafe fn current() -> Self {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..zeroed()
        };
        if GetMonitorInfoW(mon, &mut info) == 0 {
            info.rcMonitor = RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            };
            info.rcWork = info.rcMonitor;
        }
        let mut limit = info.rcWork;
        if mon == MonitorFromWindow(BAR.load(Relaxed) as HWND, MONITOR_DEFAULTTONEAREST) {
            if !vert() {
                let margin = dock_pad().1.max(sc(6));
                if at_top() {
                    limit.top = limit.top.max(bar_top() + bar_h() + margin);
                } else {
                    limit.bottom = limit.bottom.min(bar_top() - margin);
                }
            } else if i18n::style::side() == i18n::style::Side::Left {
                limit.left = limit.left.max(info.rcMonitor.left + bar_h());
            } else {
                limit.right = limit.right.min(info.rcMonitor.right - bar_h());
            }
        }
        if limit.bottom <= limit.top || limit.right <= limit.left {
            limit = info.rcMonitor;
        }
        Self::fit(info.rcMonitor, limit, SCALE.get())
    }
    pub fn s(self, n: i32) -> i32 {
        (n as f32 * self.scale).round() as i32
    }
    pub fn rect(self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: self.s(x),
            top: self.s(y),
            right: self.s(x + w),
            bottom: self.s(y + h),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn center_keeps_space_for_magnified_icons_on_small_and_offset_displays() {
        for (l, w, h) in [
            (0, 1366, 768),
            (-1920, 1920, 1080),
            (0, 3060, 1238),
            (0, 1280, 720),
        ] {
            for factor in [1.0, 1.25, 1.5, 2.0] {
                let area = RECT {
                    left: l,
                    right: l + w,
                    top: -12,
                    bottom: h - 12,
                };
                let limit = RECT {
                    bottom: h - 12 - (108.0 * factor) as i32,
                    ..area
                };
                let b = Layout::fit(area, limit, factor);
                assert!(b.x >= l && b.y >= area.top && b.y + b.h <= limit.bottom);
                assert!((b.x * 2 + b.w - (2 * l + w)).abs() <= 1);
                assert!(
                    b.y + b.h == limit.bottom
                        || (b.y * 2 + b.h - area.top - area.bottom).abs() <= 1
                );
            }
        }
    }
}
