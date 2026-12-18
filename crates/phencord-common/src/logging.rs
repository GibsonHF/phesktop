use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record};

const MAX_LOG_FILE_BYTES: u64 = 5 * 1024 * 1024;

fn rotated_log_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

fn open_log_file(path: &Path, truncate: bool) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true);
    if truncate {
        opts.write(true).truncate(true);
    } else {
        opts.append(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

struct RotatingLogWriter {
    path: PathBuf,
    file: Option<File>,
    written: u64,
    max_bytes: u64,
}

impl RotatingLogWriter {
    fn open(path: &Path, max_bytes: u64) -> std::io::Result<Self> {
        let file = open_log_file(path, false)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mut writer = Self {
            path: path.to_path_buf(),
            file: Some(file),
            written,
            max_bytes,
        };
        if writer.written >= writer.max_bytes {
            writer.rotate();
        }
        Ok(writer)
    }

    fn rotate(&mut self) {
        if let Some(mut f) = self.file.take() {
            let _ = f.flush();
        }
        let old_path = rotated_log_path(&self.path);
        let _ = fs::remove_file(&old_path);
        let _ = fs::rename(&self.path, &old_path);
        if let Ok(fresh) = open_log_file(&self.path, true) {
            self.file = Some(fresh);
            self.written = 0;
        }
    }

    fn write_entry(&mut self, bytes: &[u8]) {
        if self.written.saturating_add(bytes.len() as u64) > self.max_bytes {
            self.rotate();
        }
        if let Some(ref mut f) = self.file {
            if f.write_all(bytes).is_ok() {
                let _ = f.flush();
                self.written = self.written.saturating_add(bytes.len() as u64);
            }
        }
    }

    fn flush(&mut self) {
        if let Some(ref mut f) = self.file {
            let _ = f.flush();
        }
    }
}

fn debug_enabled() -> bool {
    std::env::var("PHENCORD_DEBUG").is_ok_and(|v| v.trim() == "1")
}

struct FileLogger {
    writer: Mutex<RotatingLogWriter>,
    stderr: bool,
    phencord_max_level: Level,
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        if metadata.target().starts_with("phencord") {
            metadata.level() <= self.phencord_max_level
        } else {
            metadata.level() <= Level::Warn
        }
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!(
            "[{secs}] [{:5}] [{}] {}\n",
            record.level(),
            record.target(),
            record.args()
        );
        if let Ok(mut w) = self.writer.lock() {
            w.write_entry(line.as_bytes());
        }
        if self.stderr {
            let _ = std::io::stderr().write_all(line.as_bytes());
        }
    }

    fn flush(&self) {
        if let Ok(mut w) = self.writer.lock() {
            w.flush();
        }
    }
}

static LOGGER_INIT: OnceLock<()> = OnceLock::new();

/// Initializes the size-capped rotating file logger once per process.
/// Defaults to `Info` level for `phencord*` targets; set `PHENCORD_DEBUG=1` to enable `Debug`.
pub fn init_file_logger(path: &Path, also_stderr: bool) {
    LOGGER_INIT.get_or_init(|| {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(writer) = RotatingLogWriter::open(path, MAX_LOG_FILE_BYTES) {
            let debug = debug_enabled();
            let phencord_max_level = if debug { Level::Debug } else { Level::Info };
            let filter = if debug {
                LevelFilter::Debug
            } else {
                LevelFilter::Info
            };
            let logger = Box::leak(Box::new(FileLogger {
                writer: Mutex::new(writer),
                stderr: also_stderr,
                phencord_max_level,
            }));
            if log::set_logger(logger).is_ok() {
                log::set_max_level(filter);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotating_writer_rotates_and_sets_permissions() {
        let dir = std::env::temp_dir().join(format!(
            "phencord-log-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("phencord.log");
        let old_path = dir.join("phencord.log.old");

        let mut writer = RotatingLogWriter::open(&log_path, 64).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&log_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        writer.write_entry(&[b'a'; 40]);
        assert!(!old_path.exists());
        writer.write_entry(&[b'b'; 40]);
        assert!(old_path.exists());
        assert_eq!(fs::read(&old_path).unwrap(), vec![b'a'; 40]);
        assert_eq!(fs::read(&log_path).unwrap(), vec![b'b'; 40]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&log_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
