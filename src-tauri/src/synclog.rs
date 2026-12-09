//! `sync.log` in the data folder: one line per history-sync step, so a sync
//! that never finishes can be diagnosed afterwards. Holds account names and
//! counts only — never keys, phrases, passwords or full addresses.
//!
//! Best effort: a write failure is ignored. The file is rotated to
//! `sync.log.1` once it passes [`MAX_BYTES`].

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub const FILE: &str = "sync.log";
const MAX_BYTES: u64 = 512 * 1024;

static WRITE: Mutex<()> = Mutex::new(());

/// Appends `<UTC time> <msg>` to `<dir>/sync.log`.
pub fn append(dir: &Path, msg: &str) {
    let _one_writer = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(FILE);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::rename(&path, dir.join(format!("{FILE}.1")));
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} {msg}", utc_now());
    }
}

fn utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_utc(secs)
}

/// `YYYY-MM-DD HH:MM:SSZ` for a unix time (civil-from-days, proleptic Gregorian).
fn format_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_utc() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(format_utc(1_794_725_567), "2026-11-15 06:52:47Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00:00Z");
    }

    #[test]
    fn appends_and_rotates() {
        let dir = std::env::temp_dir().join(format!("sol-wallet-synclog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        append(&dir, "first");
        append(&dir, "second");
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" first") && lines[1].ends_with(" second"));

        std::fs::write(dir.join(FILE), vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        append(&dir, "after rotation");
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(dir.join(format!("{FILE}.1")).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
