//! Bounded local diagnostic events. No window titles, application names,
//! handles, input values, paths or screen contents are written.
use std::io::Write;
use std::sync::{
    mpsc::{sync_channel, SyncSender},
    OnceLock,
};

pub(super) fn event(kind: &'static str) {
    if cfg!(test) {
        return;
    }
    static OUT: OnceLock<Option<SyncSender<&'static str>>> = OnceLock::new();
    let tx = OUT.get_or_init(|| {
        let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("WinRust")
            .join("Dock-click.log");
        let (tx, rx) = sync_channel::<&'static str>(64);
        std::thread::Builder::new()
            .name("dock-click-status".into())
            .spawn(move || {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let mut sequence = 0u32;
                for item in rx {
                    let new_file = path.metadata().map_or(true, |m| m.len() >= 16384);
                    let Ok(mut log) = std::fs::OpenOptions::new()
                        .create(true)
                        .write(true)
                        .truncate(new_file)
                        .append(!new_file)
                        .open(&path)
                    else {
                        continue;
                    };
                    if sequence == 0 || new_file {
                        let _ = writeln!(log, "-- Dock 1.0.10 focus-check 5 --");
                    }
                    sequence = sequence.wrapping_add(1);
                    let _ = writeln!(log, "{sequence} {item}");
                }
            })
            .ok()?;
        Some(tx)
    });
    if let Some(tx) = tx {
        let _ = tx.try_send(kind);
    }
}
