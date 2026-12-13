//! Default component selection for the installer window and `install all`.

pub(crate) const RUST_EXPLORER: &str = "rust-explorer";

pub(crate) fn selected_by_default(name: &str, installed: bool) -> bool {
    installed || name == "topbar"
}

/// The "Express" choice of the window: the recommended components (not the Explorer replacement, never the extras), and
/// everything already installed stays (express never removes anything).
pub(crate) fn express_pick(name: &str, bulk: bool, installed: bool) -> bool {
    installed || (bulk && selected_by_default(name, false))
}

/// What the window's button does with the switches: (to remove, to install). A switch says "I want this installed", so
/// only the difference is touched. `rows` is in install order; removal runs backwards.
pub(crate) fn plan(rows: &[usize], installed: impl Fn(usize) -> bool, wanted: impl Fn(usize) -> bool) -> (Vec<usize>, Vec<usize>) {
    let remove = rows.iter().rev().copied().filter(|&i| installed(i) && !wanted(i)).collect();
    let install = rows.iter().copied().filter(|&i| !installed(i) && wanted(i)).collect();
    (remove, install)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_touches_only_the_difference() {
        // 0 installed+wanted, 1 installed+unwanted, 2 new+wanted, 3 new+unwanted, 4 installed+unwanted
        let inst = [true, true, false, false, true];
        let want = [true, false, true, false, false];
        let (rm, add) = plan(&[0, 1, 2, 3, 4], |i| inst[i], |i| want[i]);
        assert_eq!(rm, vec![4, 1]); // backwards
        assert_eq!(add, vec![2]);
    }

    #[test]
    fn fresh_install_only_selects_dock() {
        assert!(selected_by_default("topbar", false));
        for name in [RUST_EXPLORER, "rust-explorer-app", "rust-search", "rust-settings", "purge"] {
            assert!(!selected_by_default(name, false));
            assert!(!express_pick(name, true, false));
        }
        assert!(express_pick("rust-settings", true, true));
        assert!(express_pick("debloat", false, true));
    }

    #[test]
    fn payload_excludes_desktop_replacement() {
        let payload = include_str!("../payload.txt");
        assert!(payload.contains("topbar.exe ="));
        assert!(!payload.contains("rust-explorer.exe") && !payload.contains("rs-shell.exe"));
    }
}
