//! One source of truth for hit-testing, keyboard selection and pagination.
//! A program occurs once per screen. Typing also searches pinned programs.
use super::{App, catalog};
use std::collections::HashSet;

pub(super) const COLS: usize = 6;

#[derive(Default, PartialEq, Eq)]
pub(super) struct Grid {
    pins: Vec<usize>,
    apps: Vec<usize>,
    pub pin_page: usize,
    pub page: usize,
    pub selected: Option<usize>,
}

impl Grid {
    pub fn new(apps: &[App], pins: &[String], query: &str) -> Self {
        if !query.trim().is_empty() {
            let results = catalog::search(apps, query);
            return Self { selected: results.first().copied(), apps: results, ..Self::default() };
        }
        // Old shortcuts may have been removed. Never leave empty cells for them.
        let mut seen = HashSet::with_capacity(pins.len());
        let pins = pins
            .iter()
            .filter_map(|t| apps.iter().position(|app| &app.target == t))
            .filter(|&i| seen.insert(i))
            .collect();
        Self { pins, apps: (0..apps.len()).filter(|i| !seen.contains(i)).collect(), ..Self::default() }
    }
    pub fn has_pins(&self) -> bool {
        !self.pins.is_empty()
    }
    fn per_page(&self, pins: bool) -> usize {
        if pins {
            COLS
        } else if self.has_pins() {
            COLS * 3
        } else {
            COLS * 4
        }
    }
    fn items(&self, pins: bool) -> &[usize] {
        if pins { &self.pins } else { &self.apps }
    }
    pub fn count(&self, pins: bool) -> usize {
        self.items(pins).len()
    }
    pub fn pages(&self, pins: bool) -> usize {
        self.count(pins).div_ceil(self.per_page(pins))
    }
    pub fn page(&self, pins: bool) -> usize {
        if pins { self.pin_page } else { self.page }
    }
    pub fn visible(&self, pins: bool) -> &[usize] {
        let all = self.items(pins);
        let size = self.per_page(pins);
        let from = (size * self.page(pins)).min(all.len());
        &all[from..(from + size).min(all.len())]
    }
    pub fn current(&self) -> Option<usize> {
        self.selected.or_else(|| self.visible(true).first().or(self.visible(false).first()).copied())
    }
    pub fn repin(&mut self, apps: &[App], pins: &[String], query: &str, index: usize) {
        let mut next = Self::new(apps, pins, query);
        next.page = self.page.min(next.pages(false).saturating_sub(1));
        next.pin_page = next
            .pins
            .iter()
            .position(|&i| i == index)
            .map_or(self.pin_page.min(next.pages(true).saturating_sub(1)), |p| p / COLS);
        if !query.trim().is_empty() {
            next.selected = self.selected;
        }
        *self = next;
    }
    pub fn change_page(&mut self, pins: bool, delta: i32) -> bool {
        let count = self.pages(pins);
        if count < 2 {
            return false;
        }
        let page = if pins { &mut self.pin_page } else { &mut self.page };
        *page = (*page as i32 + delta).rem_euclid(count as i32) as usize;
        self.selected = self.visible(pins).first().copied();
        true
    }
    pub fn navigate(&mut self, step: i32) {
        let Some(index) = self.selected else {
            self.selected = self.current();
            return;
        };
        let pins = self.visible(true);
        let apps = self.visible(false);
        let down = step == COLS as i32;
        let up = step == -(COLS as i32);
        if let Some(i) = pins.iter().position(|&id| id == index) {
            self.selected = if up || (step < 0 && i == 0) {
                Some(index)
            } else if down || (step > 0 && i + 1 == pins.len()) {
                apps.get(if down { i } else { 0 }).or(apps.last()).copied().or(Some(index))
            } else {
                Some(pins[(i as i32 + step) as usize])
            };
            return;
        }
        let Some(i) = apps.iter().position(|&id| id == index) else {
            self.selected = None;
            return;
        };
        let next = i as i32 + step;
        if next < 0 {
            if self.page > 0 {
                self.page -= 1;
                let prev = self.visible(false);
                self.selected = Some(prev[(prev.len() as i32 + next) as usize]);
            } else if !pins.is_empty() {
                self.selected = Some(pins[if up { i.min(pins.len() - 1) } else { pins.len() - 1 }]);
            }
        } else if let Some(&id) = apps.get(next as usize) {
            self.selected = Some(id);
        } else if self.page + 1 < self.pages(false) {
            self.page += 1;
            let page = self.visible(false);
            self.selected = page.get(next as usize % COLS).or(page.last()).copied();
        } else {
            self.selected = apps.last().copied();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn data() -> Vec<App> {
        (0..50).map(|i| App::new(format!("编辑器 {i:02}"), format!("app{i:02}"))).collect()
    }
    #[test]
    fn pinned_targets_are_unique_still_searchable_and_paging_is_complete() {
        let apps = data();
        let pins: Vec<_> = ["app02", "missing", "app02", "app44"].map(str::to_owned).into();
        let mut g = Grid::new(&apps, &pins, "");
        assert_eq!(g.visible(true), &[2, 44]);
        assert_eq!(g.visible(false).len(), 18);
        let mut seen = g.visible(true).to_vec();
        for _ in 0..g.pages(false) {
            seen.extend_from_slice(g.visible(false));
            assert!(g.change_page(false, 1));
        }
        seen.sort_unstable();
        assert_eq!(seen, (0..50).collect::<Vec<_>>());
        assert_eq!(g.page, 0);
        assert_eq!(Grid::new(&apps, &pins, "编辑器 44").current(), Some(44));
        assert_eq!(Grid::new(&apps, &[], "").visible(false).len(), 24);
    }
    #[test]
    fn keyboard_tracks_visible_apps_across_partial_pages_and_repin() {
        let apps = data();
        let mut g = Grid::new(&apps, &["app40".into(), "app45".into()], "");
        g.navigate(1);
        assert_eq!(g.current(), Some(40));
        g.navigate(1);
        g.navigate(COLS as i32);
        assert_eq!(g.current(), Some(1));
        g.navigate(-(COLS as i32));
        assert_eq!(g.current(), Some(45));
        for _ in 0..65 {
            g.navigate(1);
            assert!(
                g.visible(true).contains(&g.current().unwrap()) || g.visible(false).contains(&g.current().unwrap())
            );
        }
        g.repin(&apps, &[], "", 40);
        assert!(g.page < g.pages(false));
        assert!(g.visible(false).contains(&g.current().unwrap()));
        let mut g = Grid::new(&apps, &[], "编辑器");
        g.change_page(false, 1);
        g.navigate(1);
        let selected = g.current();
        g.repin(&apps, &["app25".into()], "编辑器", 25);
        assert_eq!(g.current(), selected);
        assert_eq!(g.page, 1);
    }
}
