//! Native EDIT positions are UTF-16 offsets. Convert once when input changes,
//! and let the layered window draw the same range as the edit control.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    start: usize,
    end: usize,
    first: usize,
}

pub(super) struct Field<'a> {
    pub text: &'a str,
    pub left: i32,
    pub right: i32,
}

impl Selection {
    pub fn read(query: &str, selection: u32, first: usize) -> Self {
        fn boundary(s: &str, units: usize) -> usize {
            let mut remaining = units;
            for (at, ch) in s.char_indices() {
                if remaining < ch.len_utf16() {
                    return at;
                }
                remaining -= ch.len_utf16();
            }
            s.len()
        }
        let a = boundary(query, (selection & 0xffff) as usize);
        let b = boundary(query, (selection >> 16) as usize);
        Self { start: a.min(b), end: a.max(b), first: boundary(query, first).min(a.max(b)) }
    }

    pub fn selected(self) -> bool {
        self.start != self.end
    }

    pub fn layout(self, query: &str, available: i32, measure: impl Fn(&str) -> i32) -> Field<'_> {
        let width = available.max(1);
        let mut first = self.first;
        let end = self.end;
        // A synchronous EN_CHANGE can arrive before the edit scrolls. Find the
        // longest fitting suffix without remeasuring the whole line per character.
        let mut right = measure(&query[first..end]);
        if right > width && (!self.selected() || first < self.start) {
            let mut high = if self.selected() { self.start } else { end };
            while first < high {
                let mid = query.floor_char_boundary(first + (high - first) / 2);
                if measure(&query[mid..end]) <= width {
                    high = mid;
                } else {
                    first = query.ceil_char_boundary(mid + 1);
                }
            }
            right = measure(&query[first..end]);
        }
        let left = if !self.selected() {
            right
        } else if self.start <= first {
            0
        } else {
            measure(&query[first..self.start])
        };
        Field { text: &query[first..], left: left.clamp(0, width), right: right.clamp(0, width) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(s: &str, a: u32, b: u32, first: usize) -> Selection {
        Selection::read(s, a | b << 16, first)
    }

    fn width(s: &str) -> i32 {
        s.chars().count() as i32 * 10
    }

    #[test]
    fn partial_selection_and_utf16_positions() {
        let input = "a📂笔记b";
        let range = select(input, 1, 5, 0);
        let f = range.layout(input, 100, width);
        assert!(range.selected());
        assert_eq!((f.left, f.right), (10, 40));
        let reverse = select(input, 5, 1, 0);
        assert_eq!(reverse, range);
        assert_eq!(select(input, 2, 2, 0).layout(input, 100, width).left, 10);
        assert_eq!(select(input, 3, 3, 0).layout(input, 100, width).left, 20);
        let drift = select(input, 3, 60, 4).layout(input, 100, width);
        assert_eq!((drift.text, drift.left, drift.right), ("记b", 0, 20));
    }

    #[test]
    fn long_field_scrolls_by_chars_and_limits_measurements() {
        let input = "文a🚀".repeat(32);
        let calls = std::cell::Cell::new(0);
        let f = select(&input, 128, 128, 0).layout(&input, 36, |s| {
            calls.set(calls.get() + 1);
            width(s)
        });
        assert_eq!((f.text, f.left, f.right), ("文a🚀", 30, 30));
        assert!(calls.get() <= 11);
        let all = select(&input, 0, 128, 0).layout(&input, 120, width);
        assert_eq!((all.left, all.right), (0, 120));
    }
}
