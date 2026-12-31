//! Geometry shared by drawing, pointer hits and drag reordering. Only the
//! moving strip needs a frame. Idle buttons use the normal integer layout.
use super::magnify_scale;

#[derive(Default)]
pub(super) struct Frame {
    slots: Vec<Slot>,  // screen order, including every cell of a wide search box
    order: Vec<usize>, // indices of icons in paint order
    left: f32,
    left_exp: f32,
    right_exp: f32,
}

struct Slot {
    key: i32,
    scale: f32,
    center: f32,
    right: f32,
}

pub(super) struct Row {
    pub first_center: f32,
    pub step: f32,
    pub icon: f32,
    /// Live acrylic stays fixed. A lightweight mask can grow into the margins.
    pub margins: Option<(f32, f32)>,
}

impl Frame {
    pub(super) fn rebuild(&mut self, row: Row, keys: impl Iterator<Item = i32>, cursor: f32, strength: f32) {
        self.slots.clear();
        self.order.clear();
        let mut total = 0.0;
        for (index, key) in keys.enumerate() {
            let center = row.first_center + index as f32 * row.step;
            let scale = if key >= 0 {
                self.order.push(index);
                magnify_scale(center - cursor, row.step * 3.0, 0.88, strength)
            } else {
                1.0
            };
            let extra = (row.icon * (scale - 1.0)).max(0.0);
            total += extra;
            self.slots.push(Slot { key, scale, center, right: 0.0 });
        }
        self.left = row.first_center - 0.5 * row.step;
        if let Some((max_left, max_right)) = row.margins {
            let width = (total * 0.78).min(max_left + max_right);
            let half = (0.5 * width).min(max_left);
            self.right_exp = (width - half).min(max_right);
            self.left_exp = (width - self.right_exp).min(max_left);
            self.left -= self.left_exp;
            let factor = if total > 1e-4 { width / total } else { 0.0 };
            let mut offset = 0.0;
            for slot in &mut self.slots {
                let extra = row.icon * (slot.scale - 1.0) * factor;
                slot.center = slot.center - self.left_exp + offset + 0.5 * extra;
                slot.right = slot.center + 0.5 * (row.step + extra);
                offset += extra;
            }
        } else {
            self.fit(&row, cursor, total);
        }
        // A single shared boundary between neighbours prevents rounding holes.
        // Sort only the paint indices; the hit map stays in screen order.
        self.order.sort_unstable_by_key(|&index| ((self.slots[index].scale * 1000.0) as i32, index));
    }

    // Repeatedly resizing live acrylic can stall Windows' compositor. Borrow
    // space from the existing icon gaps instead. Budget each side separately
    // to keep the icon under the cursor anchored, including near either end.
    fn fit(&mut self, row: &Row, cursor: f32, total: f32) {
        self.left_exp = 0.0;
        self.right_exp = 0.0;
        let n = self.order.len() as f32;
        let mut x = self.left;
        let split = self.slots.len() - self.order.len();
        let (controls, icons) = self.slots.split_at_mut(split);
        for slot in controls {
            x += row.step;
            slot.right = x;
        }
        if icons.is_empty() {
            return;
        }
        let before = ((cursor - x) / row.step).clamp(0.0, n);
        let after = n - before;
        let part = |i: usize| (before - i as f32).clamp(0.0, 1.0);
        let left: f32 = icons.iter().enumerate().map(|(i, s)| part(i) * (s.scale - 1.0) * row.icon).sum();
        let right = (total - left).max(0.0);
        let gap = (row.step - row.icon).max(0.0);
        let spare = (gap - (gap * 0.2).clamp(1.0, 3.0)).max(0.0);
        let limit = |budget: f32, request: f32| if request > budget { budget / request } else { 1.0 };
        // The slot crossing the cursor blends the two gap reductions.
        // Its centre can shift by a further quarter of their difference.
        let drift = (0.28 * row.step - 0.25 * spare).max(0.0);
        let scale =
            limit(n * spare, total).min(limit(before * spare + drift, left)).min(limit(after * spare + drift, right));
        let used = total * scale;
        let take_left = (left * scale).max(used - after * spare).min(before * spare);
        let gap_left = if before > 0.0 { take_left / before } else { 0.0 };
        let gap_right = if after > 0.0 { (used - take_left) / after } else { 0.0 };
        let end = x + n * row.step;
        for (i, slot) in icons.iter_mut().enumerate() {
            slot.scale = 1.0 + (slot.scale - 1.0) * scale;
            let shrink = gap_right + part(i) * (gap_left - gap_right);
            let width = row.step - shrink + (slot.scale - 1.0) * row.icon;
            slot.center = x + width * 0.5;
            x += width;
            slot.right = x;
        }
        // Avoid accumulated rounding at the boundary with the tray.
        if let Some(last) = icons.last_mut() {
            last.right = end;
        }
    }

    pub(super) fn expansion(&self) -> (i32, i32) {
        (self.left_exp.round() as i32, self.right_exp.round() as i32)
    }

    pub(super) fn icon(&self, position: usize) -> Option<(usize, f32, f32)> {
        let slot = &self.slots[*self.order.get(position)?];
        Some((slot.key as usize, slot.scale, slot.center))
    }

    pub(super) fn hit(&self, x: f32, inside: bool) -> Option<i32> {
        if x < self.left {
            return None;
        }
        let slot = self.slots.get(self.slots.partition_point(|s| s.right <= x))?;
        (inside || slot.key >= 0).then_some(slot.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SEARCH, TASKVIEW};

    fn row() -> Row {
        Row { first_center: 120.0, step: 42.0, icon: 34.0, margins: Some((56.0, 56.0)) }
    }

    #[test]
    fn dock_wave_expands_without_overlap_and_anchors_hovered_icon() {
        let mut wave = Frame::default();
        let cursor = row().first_center + 3.0 * row().step;
        wave.rebuild(row(), 0..7, cursor, 1.0);
        let focus = &wave.slots[3];
        assert!((focus.scale - 1.88).abs() < 1e-4);
        assert!((focus.center - cursor).abs() < 1e-3);
        assert!((wave.left_exp - wave.right_exp).abs() < 1e-3);
        assert!((10.0..=56.0).contains(&wave.left_exp));
        assert_eq!(wave.icon(6).unwrap().0, 3);
        for pair in wave.slots.windows(2) {
            let need = 0.5 * row().icon * (pair[0].scale + pair[1].scale);
            assert!(pair[1].center - pair[0].center >= need);
        }
    }

    #[test]
    fn dock_wave_hit_intervals_never_overlap_taskview_and_first_app() {
        let mut wave = Frame::default();
        let keys = [SEARCH, SEARCH, SEARCH, SEARCH, TASKVIEW, 1, 2, 3];
        wave.rebuild(row(), keys.into_iter(), row().first_center + 4.0 * row().step, 1.0);
        assert_eq!(wave.hit(wave.slots[4].center, false), None);
        assert_eq!(wave.hit(wave.slots[5].center, false), Some(1));
        assert_eq!(wave.hit(wave.left - 0.01, true), None);
        for (i, slot) in wave.slots.iter().enumerate() {
            assert_eq!(wave.hit(slot.center, true), Some(keys[i]));
            assert_eq!(wave.hit(slot.right - 0.01, true), Some(keys[i]));
            assert_eq!(wave.hit(slot.right, true), keys.get(i + 1).copied());
            if keys[i] < 0 {
                let original = row().first_center + i as f32 * row().step;
                assert_eq!((original - slot.center).round() as i32, wave.expansion().0);
            }
        }
    }

    #[test]
    fn dock_wave_interior_slide_has_zero_pill_jitter() {
        let mut wave = Frame::default();
        let keys = [SEARCH, SEARCH, TASKVIEW, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let mut min_left = f32::INFINITY;
        let mut max_left = f32::NEG_INFINITY;
        for step in 0..=252 {
            let cursor = row().first_center + 6.0 * row().step + step as f32 * 0.5;
            wave.rebuild(row(), keys.into_iter(), cursor, 1.0);
            assert!((wave.left_exp - wave.right_exp).abs() < 1e-4);
            min_left = min_left.min(wave.left_exp);
            max_left = max_left.max(wave.left_exp);
            for pair in wave.slots.windows(2) {
                let need = 0.5 * row().icon * (pair[0].scale + pair[1].scale);
                assert!(pair[1].center - pair[0].center >= need);
                assert!((pair[0].right - (2.0 * pair[1].center - pair[1].right)).abs() < 1e-3);
            }
            for (slot, key) in wave.slots.iter().zip(keys) {
                assert_eq!(wave.hit(slot.center, true), Some(key));
            }
        }
        assert!(max_left - min_left < 1e-3);
    }

    #[test]
    fn reusing_frame_drops_stale_hits_and_preserves_order_of_equal_scales() {
        let mut wave = Frame::default();
        wave.rebuild(row(), 0..42, 120.0, 1.0);
        let buffers = (wave.slots.as_ptr(), wave.order.as_ptr());
        let old_end = wave.slots.last().unwrap().center;
        for _ in 0..120 {
            wave.rebuild(row(), [SEARCH, 1, 2, 3].into_iter(), 200.0, 0.0);
            assert_eq!(wave.hit(old_end, true), None);
            assert_eq!(wave.expansion(), (0, 0));
            assert_eq!((wave.slots.as_ptr(), wave.order.as_ptr()), buffers);
            assert_eq!(wave.icon(0), Some((1, 1.0, 162.0)));
            assert_eq!(wave.icon(2), Some((3, 1.0, 246.0)));
            assert_eq!(wave.icon(3), None);
        }
        wave.rebuild(row(), std::iter::empty(), 120.0, 1.0);
        assert!(wave.hit(120.0, true).is_none());
        assert!(wave.icon(0).is_none());
    }

    #[test]
    fn live_glass_keeps_controls_stationary_and_the_hovered_icon_clickable() {
        let mut wave = Frame::default();
        for count in [1, 2, 3, 6, 9, 15, 28] {
            for &(step, icon) in &[(42.0, 34.0), (52.0, 42.0), (28.0, 22.0), (66.0, 53.0)] {
                let lead = [SEARCH, SEARCH, SEARCH, SEARCH, TASKVIEW];
                let first = row().first_center + lead.len() as f32 * step;
                let end = first + (count as f32 - 0.5) * step;
                for k in 0..count {
                    let cursor = first + step * k as f32;
                    for power in [0.0, 0.2, 0.85, 1.0] {
                        let keys = lead.into_iter().chain(1..=count);
                        wave.rebuild(Row { step, icon, margins: None, ..row() }, keys, cursor, power);
                        assert_eq!(wave.expansion(), (0, 0));
                        assert_eq!(wave.hit(cursor, false), Some(k + 1));
                        assert_eq!(wave.hit(end, true), None);
                        assert_eq!(wave.hit(end - 0.01, true), Some(count));
                        for (i, ctrl) in wave.slots.iter().take(lead.len()).enumerate() {
                            assert_eq!(ctrl.center, row().first_center + i as f32 * step);
                        }
                        let apps = &wave.slots[lead.len()..];
                        for pair in apps.windows(2) {
                            let need = 0.5 * icon * (pair[0].scale + pair[1].scale);
                            assert!(pair[1].center - pair[0].center >= need + 0.99);
                        }
                        let hovered = &apps[k as usize];
                        assert!(
                            (hovered.center - cursor).abs() < step * 0.29,
                            "n={count} k={k} step={step} power={power} shift={}",
                            hovered.center - cursor
                        );
                        if power > 0.0 {
                            assert!(hovered.scale > 1.0);
                        }
                        if k == 7 && count == 15 && step == 42.0 && power == 1.0 {
                            assert!((hovered.scale - 1.88).abs() < 1e-4);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn narrow_screen_respects_independent_expansion_limits() {
        let mut wave = Frame::default();
        for (left, right) in [(0.0, 0.0), (1.0, 11.0), (8.0, 2.0)] {
            wave.rebuild(Row { margins: Some((left, right)), ..row() }, 0..6, 204.0, 1.0);
            assert_eq!(wave.expansion(), (left as i32, right as i32));
            for slot in &wave.slots {
                assert_eq!(wave.hit(slot.center, true), Some(slot.key));
            }
        }
    }
}
