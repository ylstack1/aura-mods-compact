//! `aura_mods.log`: append-only diagnostics, one line per event, flushed
//! after every line so a crash leaves the last lines on disk.

use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

static LOG: OnceLock<Mutex<std::fs::File>> = OnceLock::new();

/// Opens `<APP_ROOT>\aura_mods.log` for append. A file larger than 4 MiB is
/// rotated to `aura_mods.log.1` first. Errors go to stderr and leave logging
/// off; the game still starts.
pub fn init(path: &Path) {
    let rotate = std::fs::metadata(path).is_ok_and(|m| m.len() > 4 * 1024 * 1024);
    if rotate {
        let old = path.with_file_name("aura_mods.log.1");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(path, &old);
    }
    match std::fs::OpenOptions::new().create(true).append(true).open(path) {
        Ok(file) => {
            let _ = LOG.set(Mutex::new(file));
        }
        Err(e) => {
            eprintln!("aura_mods.log: cannot open {}: {e}", path.display());
        }
    }
}

/// Writes one line. Uses `try_lock` so a hook that runs inside a logging
/// thread never waits on itself; a missed line is better than a deadlock.
pub fn write(line: &str) {
    let Some(lock) = LOG.get() else {
        return;
    };
    let Ok(mut file) = lock.try_lock() else {
        return;
    };
    let _ = writeln!(file, "{line}");
    let _ = file.flush();
}
