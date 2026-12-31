//! Bounded local diagnostic events. No window titles, application names,
//! handles, input values, paths or screen contents are written.
use std::io::Write;
use std::sync::{
    OnceLock,
    mpsc::{SyncSender, sync_channel},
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
                let mut batch = Vec::with_capacity(1024);
                while let Ok(first) = rx.recv() {
                    // Drain only events already queued. Never delay a single
                    // click or leave a log handle open while idle.
                    let events = std::iter::once(first).chain(rx.try_iter()).take(64);
                    let _ = append_batch(&path, &mut sequence, &mut batch, events);
                }
            })
            .ok()?;
        Some(tx)
    });
    if let Some(tx) = tx {
        let _ = tx.try_send(kind);
    }
}

const HEADER: &[u8] = concat!("-- Dock ", env!("CARGO_PKG_VERSION"), " launcher 1 --\n").as_bytes();
const MAX_BYTES: u64 = 16 * 1024;

fn append_batch(
    path: &std::path::Path,
    sequence: &mut u32,
    batch: &mut Vec<u8>,
    events: impl Iterator<Item = &'static str>,
) -> std::io::Result<()> {
    batch.clear();
    batch.extend_from_slice(HEADER);
    let mut next = *sequence;
    for kind in events {
        next = next.wrapping_add(1);
        writeln!(batch, "{next} {kind}")?;
    }
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let len = log.metadata()?.len();
    let mut start = if len == 0 || *sequence == 0 {
        0
    } else {
        HEADER.len()
    };
    if len.saturating_add((batch.len() - start) as u64) > MAX_BYTES {
        // An append-only Windows handle cannot truncate the file.
        drop(log);
        log = std::fs::File::create(path)?;
        start = 0;
    }
    log.write_all(&batch[start..])?;
    *sequence = next;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_batches_keep_order_and_rotate_before_the_limit() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "WinRust-click-{}-{}.log",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut seq = 0;
        let mut buf = Vec::new();
        let mut write = |items: &[&'static str]| {
            append_batch(&path, &mut seq, &mut buf, items.iter().copied()).unwrap()
        };
        write(&["press", "release", "raise"]);
        write(&["requested", "foreground"]);
        let first = std::fs::read(&path).unwrap();
        assert_eq!(
            first,
            [
                HEADER,
                b"1 press\n2 release\n3 raise\n4 requested\n5 foreground\n"
            ]
            .concat()
        );
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_BYTES - 1)
            .unwrap();
        write(&["press", "release"]);
        let rotated = std::fs::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(rotated, [HEADER, b"6 press\n7 release\n"].concat());
    }
}
