//! Classification rules, auto-organize layout packing, edge/gap snapping, and multi-monitor clamping.
use std::path::Path;
use windows_sys::Win32::Foundation::RECT;

use super::model::{Fence, FenceKind, RuleCat};

pub fn classify_row(name: &str, is_dir: bool) -> Option<RuleCat> {
    if name == crate::BIN {
        return None;
    }
    if is_dir {
        return Some(RuleCat::Folders);
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let cat = match ext.as_str() {
        "lnk" | "url" | "exe" | "bat" | "cmd" | "msi" | "appref-ms" | "com" | "msc" => RuleCat::Apps,
        "doc" | "docx" | "pdf" | "txt" | "md" | "xls" | "xlsx" | "ppt" | "pptx" | "csv" | "rtf"
        | "wps" | "epub" | "odt" | "ods" | "odp" | "log" | "json" | "xml" | "yaml" | "yml"
        | "ini" | "toml" => RuleCat::Docs,
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "ico" | "psd" | "raw" | "heic"
        | "tif" | "tiff" | "avif" => RuleCat::Images,
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "mp3" | "wav" | "flac" | "aac"
        | "ogg" | "m4a" | "wma" => RuleCat::Media,
        "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "iso" | "cab" => RuleCat::Archives,
        _ => RuleCat::Other,
    };
    Some(cat)
}

pub fn matches_fence(fence: &Fence, name: &str, is_dir: bool) -> bool {
    if !matches!(fence.kind, FenceKind::Virtual) || name == crate::BIN {
        return false;
    }
    if !is_dir && !fence.custom_exts.is_empty() {
        if let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str()) {
            let low = ext.to_ascii_lowercase();
            if fence.custom_exts.iter().any(|e| e.trim_start_matches('.').eq_ignore_ascii_case(&low)) {
                return true;
            }
        }
    }
    classify_row(name, is_dir).is_some_and(|c| fence.rules.contains(&c))
}

/// Packs auto-organized fences cleanly inside `(0, 0, work_w, work_h)` without overlaps.
/// Returns `(category, x, y, w, h)` in `desk::origin()`-relative coordinates.
pub fn layout_auto_organize(
    groups: &[(RuleCat, usize)],
    work_w: i32,
    work_h: i32,
    scale: f32,
) -> Vec<(RuleCat, i32, i32, i32, i32)> {
    if groups.is_empty() {
        return Vec::new();
    }
    let sc = |v: i32| ((v as f32 * scale).round() as i32).max(1);
    let margin = sc(16);
    let gap = sc(12);
    let usable_w = (work_w - margin * 2).max(160);
    let usable_h = (work_h - margin * 2).max(90);
    let min_w = sc(280).min(usable_w);
    let max_w = sc(380).min(usable_w);
    let min_h = sc(170).min(usable_h);
    let max_h = sc(360).min(usable_h);

    // Start with the normal-width columns. Add narrower columns only when
    // needed to keep every group at least physically reachable vertically.
    let normal_cols = ((usable_w + gap) / (min_w + gap)).clamp(1, 4) as usize;
    let physical_cols = ((usable_w + gap) / (160 + gap)).clamp(1, 4) as usize;
    let first_cols = groups.len().min(normal_cols).max(1);
    let last_cols = groups.len().min(physical_cols).max(first_cols);
    let cols = (first_cols..=last_cols)
        .find(|&candidate| {
            let max_groups_in_col = groups.len().div_ceil(candidate) as i32;
            max_groups_in_col * 90 + gap * (max_groups_in_col - 1) <= usable_h
        })
        .unwrap_or(last_cols);
    let available_col_w = (usable_w - gap * (cols as i32 - 1)) / cols as i32;
    let col_w = available_col_w.min(max_w);

    let mut col_y = vec![margin; cols];
    let mut col_groups: Vec<Vec<(usize, i32)>> = vec![Vec::new(); cols];

    for (group_index, &(_, count)) in groups.iter().enumerate() {
        // Balance group counts first, then choose the shortest column.
        let col = col_groups
            .iter()
            .enumerate()
            .min_by_key(|(i, placed)| (placed.len(), col_y[*i]))
            .map(|(i, _)| i)
            .unwrap_or(0);

        let cols_in_box = (col_w / sc(86)).max(2) as usize;
        let rows_needed = count.max(1).div_ceil(cols_in_box) as i32;
        let desired_h = sc(38) + rows_needed * sc(88) + sc(16);
        let preferred_h = desired_h.clamp(min_h, max_h);
        col_groups[col].push((group_index, preferred_h));
        col_y[col] += preferred_h + gap;
    }

    // Keep the preferred sizes when they fit. If a column is too tall, shrink
    // each box's extra height proportionally. Only use the physical
    // 90px minimum when even normal minimum-height boxes cannot fit.
    let mut out = vec![(groups[0].0, margin, margin, col_w, min_h); groups.len()];
    for (col, placed) in col_groups.iter().enumerate() {
        if placed.is_empty() {
            continue;
        }
        let available_h = (usable_h - gap * (placed.len() as i32 - 1)).max(0);
        let floor_h = if min_h * placed.len() as i32 <= available_h {
            min_h
        } else {
            90.min(min_h)
        };
        let preferred_total: i32 = placed.iter().map(|(_, h)| *h).sum();
        let content_budget = available_h.max(floor_h * placed.len() as i32);
        let reducible = preferred_total - floor_h * placed.len() as i32;
        let extra_budget = (content_budget - floor_h * placed.len() as i32).max(0);
        let mut y = margin;

        for &(group_index, preferred_h) in placed {
            let h = if preferred_total <= content_budget || reducible <= 0 {
                preferred_h
            } else {
                floor_h + ((preferred_h - floor_h) * extra_budget / reducible)
            };
            let x = margin + col as i32 * (col_w + gap);
            out[group_index] = (groups[group_index].0, x, y, col_w, h);
            y += h + gap;
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GuideLine {
    pub horizontal: bool,
    pub pos: i32,
    pub start: i32,
    pub end: i32,
}

/// Edge bits for resizing (`edge_mask == 0` means whole-rect move).
pub const EDGE_LEFT: u8 = 1;
pub const EDGE_TOP: u8 = 2;
pub const EDGE_RIGHT: u8 = 4;
pub const EDGE_BOTTOM: u8 = 8;

/// Snaps a moving or resizing rectangle to `work` edges (with `gap` inset) and `others` edges / `gap` offsets.
pub fn snap_rect(
    moving: RECT,
    others: &[RECT],
    work: RECT,
    threshold: i32,
    gap: i32,
    edge_mask: u8,
) -> (RECT, Vec<GuideLine>) {
    let mut r = moving;
    let mut guides = Vec::new();
    let w = (moving.right - moving.left).max(160);
    let h = (moving.bottom - moving.top).max(90);

    // Collect X candidates: (target_x, guide_y_start, guide_y_end)
    let mut x_cands: Vec<(i32, i32, i32)> = vec![
        (work.left, work.top, work.bottom),
        (work.left + gap, work.top, work.bottom),
        (work.right, work.top, work.bottom),
        (work.right - gap, work.top, work.bottom),
    ];
    let mut y_cands: Vec<(i32, i32, i32)> = vec![
        (work.top, work.left, work.right),
        (work.top + gap, work.left, work.right),
        (work.bottom, work.left, work.right),
        (work.bottom - gap, work.left, work.right),
    ];
    for o in others {
        let min_y = moving.top.min(o.top);
        let max_y = moving.bottom.max(o.bottom);
        let min_x = moving.left.min(o.left);
        let max_x = moving.right.max(o.right);
        x_cands.extend([
            (o.left, min_y, max_y),
            (o.right, min_y, max_y),
            (o.left - gap, min_y, max_y),
            (o.right + gap, min_y, max_y),
        ]);
        y_cands.extend([
            (o.top, min_x, max_x),
            (o.bottom, min_x, max_x),
            (o.top - gap, min_x, max_x),
            (o.bottom + gap, min_x, max_x),
        ]);
    }

    if edge_mask == 0 {
        // Whole box move: check left & right edges for X, top & bottom edges for Y.
        let mut best_dx: Option<(i32, i32, i32, i32)> = None; // (abs, signed_dx, guide_x, y0..y1)
        for &(tx, y0, y1) in &x_cands {
            for edge_x in [r.left, r.right] {
                let d = tx - edge_x;
                if d.abs() <= threshold && best_dx.is_none_or(|b| d.abs() < b.0) {
                    best_dx = Some((d.abs(), d, tx, y0));
                    let _ = y1;
                }
            }
        }
        if let Some((_, dx, gx, _)) = best_dx {
            r.left += dx;
            r.right = r.left + w;
            let span = x_cands.iter().find(|c| c.0 == gx).copied().unwrap_or((gx, r.top, r.bottom));
            guides.push(GuideLine {
                horizontal: false,
                pos: gx,
                start: span.1.min(r.top),
                end: span.2.max(r.bottom),
            });
        }

        let mut best_dy: Option<(i32, i32, i32)> = None;
        for &(ty, _, _) in &y_cands {
            for edge_y in [r.top, r.bottom] {
                let d = ty - edge_y;
                if d.abs() <= threshold && best_dy.is_none_or(|b| d.abs() < b.0) {
                    best_dy = Some((d.abs(), d, ty));
                }
            }
        }
        if let Some((_, dy, gy)) = best_dy {
            r.top += dy;
            r.bottom = r.top + h;
            let span = y_cands.iter().find(|c| c.0 == gy).copied().unwrap_or((gy, r.left, r.right));
            guides.push(GuideLine {
                horizontal: true,
                pos: gy,
                start: span.1.min(r.left),
                end: span.2.max(r.right),
            });
        }
    } else {
        // Resizing selected edges independently.
        if edge_mask & EDGE_LEFT != 0 {
            if let Some(&(tx, y0, y1)) = x_cands.iter().filter(|c| (c.0 - r.left).abs() <= threshold).min_by_key(|c| (c.0 - r.left).abs()) {
                if r.right - tx >= 160 {
                    r.left = tx;
                    guides.push(GuideLine { horizontal: false, pos: tx, start: y0.min(r.top), end: y1.max(r.bottom) });
                }
            }
        }
        if edge_mask & EDGE_RIGHT != 0 {
            if let Some(&(tx, y0, y1)) = x_cands.iter().filter(|c| (c.0 - r.right).abs() <= threshold).min_by_key(|c| (c.0 - r.right).abs()) {
                if tx - r.left >= 160 {
                    r.right = tx;
                    guides.push(GuideLine { horizontal: false, pos: tx, start: y0.min(r.top), end: y1.max(r.bottom) });
                }
            }
        }
        if edge_mask & EDGE_TOP != 0 {
            if let Some(&(ty, x0, x1)) = y_cands.iter().filter(|c| (c.0 - r.top).abs() <= threshold).min_by_key(|c| (c.0 - r.top).abs()) {
                if r.bottom - ty >= 90 {
                    r.top = ty;
                    guides.push(GuideLine { horizontal: true, pos: ty, start: x0.min(r.left), end: x1.max(r.right) });
                }
            }
        }
        if edge_mask & EDGE_BOTTOM != 0 {
            if let Some(&(ty, x0, x1)) = y_cands.iter().filter(|c| (c.0 - r.bottom).abs() <= threshold).min_by_key(|c| (c.0 - r.bottom).abs()) {
                if ty - r.top >= 90 {
                    r.bottom = ty;
                    guides.push(GuideLine { horizontal: true, pos: ty, start: x0.min(r.left), end: x1.max(r.right) });
                }
            }
        }
    }
    (r, guides)
}

/// Computes the non-destructive display rectangle of a fence against `monitors`.
/// When `rolled` is true, visibility clamping checks the rolled title bar height instead of the expanded height,
/// so bottom-docked rolled boxes are never pushed upward, and transient tiny/empty monitor states skip clamping.
pub fn effective_fence_rect(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    rolled: bool,
    title_h: i32,
    monitors: &[RECT],
) -> RECT {
    let w = w.max(160);
    let h = h.max(90);
    let valid_mons: Vec<RECT> = monitors
        .iter()
        .copied()
        .filter(|m| (m.right - m.left) >= 320 && (m.bottom - m.top) >= 240)
        .collect();
    if valid_mons.is_empty() {
        return RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
    }
    let vis_h = if rolled { title_h.max(24) } else { h };
    let vis_rect = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + vis_h,
    };
    let fits_some = valid_mons.iter().any(|m| {
        vis_rect.left >= m.left
            && vis_rect.top >= m.top
            && vis_rect.right <= m.right
            && vis_rect.bottom <= m.bottom
    });
    if fits_some {
        return RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
    }
    let min_vis_h = if rolled { title_h.max(24) } else { 90 };
    let clamped = clamp_rect_to_monitors_with_min(vis_rect, &valid_mons, 160, min_vis_h);
    let eff_h = if rolled {
        h
    } else {
        (clamped.bottom - clamped.top).max(90)
    };
    RECT {
        left: clamped.left,
        top: clamped.top,
        right: clamped.right,
        bottom: clamped.top + eff_h,
    }
}

/// Ensures a fence stays reachable inside at least one monitor's work area.
#[cfg(test)]
pub fn clamp_rect_to_monitors(r: RECT, monitors: &[RECT]) -> RECT {
    clamp_rect_to_monitors_with_min(r, monitors, 160, 90)
}

fn clamp_rect_to_monitors_with_min(r: RECT, monitors: &[RECT], min_w: i32, min_h: i32) -> RECT {
    if monitors.is_empty() {
        return r;
    }
    // Check if the title bar center or substantial area is already inside some monitor.
    let w = (r.right - r.left).max(min_w);
    let h = (r.bottom - r.top).max(min_h);
    let cx = r.left + w / 2;
    let cy = r.top + 16.min(h / 2);
    let best = monitors
        .iter()
        .copied()
        .find(|m| cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom)
        .unwrap_or_else(|| {
            *monitors
                .iter()
                .min_by_key(|m| {
                    let mx = (m.left + m.right) / 2;
                    let my = (m.top + m.bottom) / 2;
                    ((cx - mx) as i64).pow(2) + ((cy - my) as i64).pow(2)
                })
                .unwrap()
        });
    let mw = (best.right - best.left).max(min_w);
    let mh = (best.bottom - best.top).max(min_h);
    let cw = w.min(mw);
    let ch = h.min(mh);
    let x = r.left.max(best.left).min(best.right - cw);
    let y = r.top.max(best.top).min(best.bottom - ch);
    RECT {
        left: x,
        top: y,
        right: x + cw,
        bottom: y + ch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification_covers_all_categories_and_skips_bin() {
        assert_eq!(classify_row(crate::BIN, false), None);
        assert_eq!(classify_row("Projects", true), Some(RuleCat::Folders));
        assert_eq!(classify_row(r"C:\Users\Public\Desktop\Steam.lnk", false), Some(RuleCat::Apps));
        assert_eq!(classify_row("report.PDF", false), Some(RuleCat::Docs));
        assert_eq!(classify_row("wallpaper.webp", false), Some(RuleCat::Images));
        assert_eq!(classify_row("demo.mp4", false), Some(RuleCat::Media));
        assert_eq!(classify_row("backup.7z", false), Some(RuleCat::Archives));
        assert_eq!(classify_row("unknown.xyz", false), Some(RuleCat::Other));
    }

    #[test]
    fn custom_extensions_override_default_rules() {
        let mut f = Fence::new_virtual(1, "Rust".into(), 0, 0, 300, 200);
        f.custom_exts = vec!["rs".into(), "toml".into()];
        f.rules = vec![RuleCat::Folders];
        assert!(matches_fence(&f, "main.rs", false));
        assert!(matches_fence(&f, "Cargo.TOML", false));
        assert!(matches_fence(&f, "src", true));
        assert!(!matches_fence(&f, "notes.txt", false));
        assert!(!matches_fence(&f, crate::BIN, false));
    }

    #[test]
    fn auto_organize_produces_non_overlapping_rects_within_workarea() {
        let groups = vec![
            (RuleCat::Folders, 5),
            (RuleCat::Apps, 12),
            (RuleCat::Docs, 4),
            (RuleCat::Images, 7),
            (RuleCat::Archives, 2),
        ];
        let rects = layout_auto_organize(&groups, 1920, 1040, 1.0);
        assert_eq!(rects.len(), groups.len());
        for (i, &(_, x, y, w, h)) in rects.iter().enumerate() {
            assert!(x >= 0 && y >= 0 && x + w <= 1920 && y + h <= 1040, "out of bounds: {x},{y},{w},{h}");
            for &(_, x2, y2, w2, h2) in &rects[i + 1..] {
                let overlap = x < x2 + w2 && x + w > x2 && y < y2 + h2 && y + h > y2;
                assert!(!overlap, "boxes overlap");
            }
        }
    }

    fn assert_layout_fits(rects: &[(RuleCat, i32, i32, i32, i32)], work_w: i32, work_h: i32) {
        assert_eq!(rects.len(), 7);
        for (i, &(_, x, y, w, h)) in rects.iter().enumerate() {
            assert!(w >= 160 && h >= 90, "below physical minimum: {x},{y},{w},{h}");
            assert!(x >= 0 && y >= 0 && x + w <= work_w && y + h <= work_h,
                "out of bounds: {x},{y},{w},{h} in {work_w}x{work_h}");
            for &(_, x2, y2, w2, h2) in &rects[i + 1..] {
                let overlap = x < x2 + w2 && x + w > x2 && y < y2 + h2 && y + h > y2;
                assert!(!overlap, "boxes overlap: {x},{y},{w},{h} and {x2},{y2},{w2},{h2}");
            }
        }
    }

    #[test]
    fn auto_organize_fits_large_and_mixed_groups_at_high_dpi() {
        let categories = super::super::model::ALL_CATS;
        for (w, h, scale) in [(1366, 720, 1.25), (1920, 1040, 1.5), (1024, 680, 2.0), (800, 560, 2.0)] {
            for counts in [[80; 7], [1, 64, 2, 55, 61, 1, 90]] {
                let groups: Vec<_> = categories.into_iter().zip(counts).collect();
                let rects = layout_auto_organize(&groups, w, h, scale);
                assert!(rects.iter().map(|r| r.0).eq(categories));
                assert_layout_fits(&rects, w, h);
            }
        }
    }

    #[test]
    fn snap_rect_aligns_within_threshold_and_emits_guides() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        let other = RECT { left: 20, top: 20, right: 320, bottom: 260 };
        let moving = RECT { left: 329, top: 24, right: 629, bottom: 264 }; // 9px from other.right (within gap 12 +- threshold 8)
        let (snapped, guides) = snap_rect(moving, &[other], work, 8, 12, 0);
        assert_eq!(snapped.left, 332);
        assert_eq!(snapped.top, 20);
        assert_eq!(guides.len(), 2);
    }

    #[test]
    fn clamp_rect_pulls_offscreen_fence_onto_monitor() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        let off = RECT { left: 2500, top: -200, right: 2840, bottom: 40 };
        let clamped = clamp_rect_to_monitors(off, &[mon]);
        assert!(clamped.left >= 0 && clamped.right <= 1920);
        assert!(clamped.top >= 0 && clamped.bottom <= 1040);
    }

    #[test]
    fn effective_fence_rect_preserves_rolled_bottom_and_ignores_tiny_boot_screens() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1020 };
        // Inside monitor: returned untouched
        let normal = effective_fence_rect(20, 20, 475, 398, false, 32, &[mon]);
        assert_eq!((normal.left, normal.top, normal.right - normal.left, normal.bottom - normal.top), (20, 20, 475, 398));

        // Rolled box sitting near the bottom edge (title bar 980..1012 fits inside 1020, even though expanded height 400 would reach 1380)
        let rolled_bottom = effective_fence_rect(985, 980, 400, 400, true, 32, &[mon]);
        assert_eq!(rolled_bottom.left, 985);
        assert_eq!(rolled_bottom.top, 980);
        assert_eq!(rolled_bottom.bottom - rolled_bottom.top, 400);

        // Transient smaller monitor: clamps display only when off-screen
        let small_mon = RECT { left: 0, top: 0, right: 1280, bottom: 720 };
        let clamped_off = effective_fence_rect(1400, 800, 400, 300, false, 32, &[small_mon]);
        assert_eq!(clamped_off.left, 880);
        assert_eq!(clamped_off.top, 420);

        // Degenerate/tiny monitor during driver init (<320x240) must NOT clamp
        let tiny_mon = RECT { left: 0, top: 0, right: 100, bottom: 100 };
        let untouched = effective_fence_rect(1400, 800, 400, 300, false, 32, &[tiny_mon]);
        assert_eq!((untouched.left, untouched.top), (1400, 800));
    }
}
