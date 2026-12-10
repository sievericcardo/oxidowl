//! Atomic textfile exporter for node_exporter's `textfile` collector.
//!
//! [`write_atomic`] never opens the target for writing or truncation: it writes
//! a fresh, uniquely named file **in the same directory**, flushes it to disk,
//! sets mode `0o644` on unix, and then `rename`s it over the target.
//!
//! **Atomicity is claimed for POSIX only**: there a same-directory rename
//! atomically replaces the target, so a concurrent reader sees either the
//! complete old body or the complete new body — never a partial one. On
//! Windows, `std::fs::rename` replaces a file destination but this guarantee
//! is **not tested here**; no Windows atomicity is claimed.
//!
//! Unique temporary names include the PID and a process-local counter so two
//! exporters (or two processes writing the same directory) cannot collide;
//! `create_new` fails rather than reusing someone else's temporary file. Every
//! controlled error path removes the temporary file. If the caller-supplied
//! parent directory is missing, the call returns `Err` naming the path: a
//! missing collector directory is a write-time warning, never a startup error.

use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{Error, Result};

use super::{Registry, encode};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn io_error(path: &Path, error: std::io::Error) -> Error {
    Error::io(format!(
        "cannot write metrics textfile {}: {error}",
        path.display()
    ))
}

/// Write the registry's encoded snapshot atomically to `path`.
///
/// The target is replaced, never truncated in place. On error the existing
/// target is untouched and the error message names `path` (no credentials or
/// other secret data is included).
pub fn write_atomic(path: &Path, registry: &Registry) -> Result<()> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("metrics");
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temporary = parent.join(format!(".{stem}.tmp.{}.{sequence}", std::process::id()));

    let body = encode(&registry.snapshot());

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }

    let mut file = options
        .open(&temporary)
        .map_err(|error| io_error(path, error))?;
    if let Err(error) = file
        .write_all(body.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&temporary);
        return Err(io_error(path, error));
    }
    drop(file);

    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(io_error(path, error));
    }
    Ok(())
}
