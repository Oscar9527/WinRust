//! Thin settings scrollbar with a wider mouse target. Only visible when
//! content overflows. Window coordinates are pixels, offsets are logical.
use super::*;

#[derive(Clone, Copy)]
struct Track {
    top: i32,
    x: i32,
    length: i32,
    thumb: i32,
    limit: i32,
}
impl Track {
    fn layout(width: i32, height: i32, limit: i32) -> Option<Self> {
        let top = sc(TOP - 4);
        let length = height - top - sc(10);
        if limit <= 0 || length <= sc(36) {
            return None;
        }
        let viewport = height - sc(TOP - 8);
        let thumb = ((length as i64 * viewport as i64) / (viewport + sc(limit)).max(1) as i64) as i32;
        Some(Self { top, x: width - sc(10), length, thumb: thumb.clamp(sc(30), length - 1), limit })
    }
    fn y(&self, offset: i32) -> i32 {
        self.top + ((self.length - self.thumb) as i64 * offset.clamp(0, self.limit) as i64 / self.limit as i64) as i32
    }
    fn offset(&self, y: i32) -> i32 {
        let span = self.length - self.thumb;
        ((i64::from((y - self.top).clamp(0, span)) * i64::from(self.limit) + i64::from(span / 2)) / i64::from(span))
            as i32
    }
}
thread_local! {
    static TRACK:Cell<Option<Track>>=const{Cell::new(None)};
    static GRAB:Cell<Option<i32>>=const{Cell::new(None)};
}

pub(super) unsafe fn paint(dc: HDC, width: i32, height: i32, limit: i32, offset: i32) {
    let track = Track::layout(width, height, limit);
    TRACK.set(track);
    if let Some(t) = track {
        let y = t.y(offset);
        let thick = if GRAB.get().is_some() { sc(6) } else { sc(4) };
        let color = if GRAB.get().is_some() { pal().dim } else { mix(pal().bg, pal().dim, 0.38) };
        fill(
            dc,
            RECT { left: t.x - thick / 2, right: t.x + (thick + 1) / 2, top: y, bottom: y + t.thumb },
            color,
            thick,
        );
    }
}
pub(super) unsafe fn down(h: HWND, x: i32, y: i32) -> bool {
    let Some(t) = TRACK.get() else { return false };
    if (x - t.x).abs() > sc(9) || y < t.top || y >= t.top + t.length {
        return false;
    }
    let start = t.y(SCROLL.get());
    HOVER.set(None);
    if (start..start + t.thumb).contains(&y) {
        GRAB.set(Some(y - start));
        SetCapture(h);
    } else {
        let page = (content_h(h) - TOP - ROW).max(ROW);
        SCROLL.set((SCROLL.get() + if y < start { -page } else { page }).clamp(0, t.limit));
    }
    InvalidateRect(h, null(), 0);
    true
}
pub(super) unsafe fn drag(h: HWND, y: i32) -> bool {
    let Some(shift) = GRAB.get() else { return false };
    if let Some(t) = TRACK.get() {
        let next = t.offset(y - shift);
        if SCROLL.replace(next) != next {
            InvalidateRect(h, null(), 0);
        }
    }
    true
}
pub(super) unsafe fn end(h: HWND) -> bool {
    if GRAB.take().is_none() {
        return false;
    }
    InvalidateRect(h, null(), 0);
    true
}
pub(super) fn clear() {
    TRACK.set(None);
    GRAB.set(None);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thumb_reaches_both_ends_for_short_and_long_settings_pages() {
        assert!(Track::layout(700, 430, 0).is_none());
        assert!(Track::layout(700, 45, 30).is_none());
        for limit in [1, 6, 72, 820, 3000] {
            let t = Track::layout(820, 395, limit).unwrap();
            assert_eq!(t.offset(t.y(0)), 0);
            assert_eq!(t.offset(t.y(limit)), limit);
            let offsets = (-50..750).map(|y| t.offset(y));
            assert!(offsets.is_sorted());
            assert_eq!(t.offset(-500), 0);
            assert_eq!(t.offset(2000), limit);
        }
    }
}
