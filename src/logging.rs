//! Minimal logger on stderr, no extra dependencies.
//!
//! * When stderr really is the systemd journal, lines carry a `<N>` priority prefix so the
//!   journal files them under the right level; elsewhere they are plain `LEVEL target: message`.
//! * Crema's own targets (`crema_*`) use the configured level; dependencies (zbus, GPUI, wgpu, …)
//!   use a separate, quieter level, because they are very chatty at info.
//! * Control characters are replaced, so a hostile PAM message can't forge log lines or inject
//!   terminal escape sequences.

use log::{Level, LevelFilter, Log, Metadata, Record};
use std::{
    fs::{self, File},
    io::Write,
    os::{fd::AsFd, unix::fs::OpenOptionsExt},
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicU8, Ordering},
    },
};

static APP_LEVEL: AtomicU8 = AtomicU8::new(LevelFilter::Info as u8);
static DEP_LEVEL: AtomicU8 = AtomicU8::new(LevelFilter::Warn as u8);

fn from_u8(v: u8) -> LevelFilter {
    match v {
        0 => LevelFilter::Off,
        1 => LevelFilter::Error,
        2 => LevelFilter::Warn,
        3 => LevelFilter::Info,
        4 => LevelFilter::Debug,
        _ => LevelFilter::Trace,
    }
}

pub fn is_ours(target: &str) -> bool {
    target == "crema" || target.starts_with("crema_")
}

pub fn allowed(target: &str, level: Level, app: LevelFilter, deps: LevelFilter) -> bool {
    level <= if is_ours(target) { app } else { deps }
}

fn priority(level: Level) -> u8 {
    match level {
        Level::Error => 3,
        Level::Warn => 4,
        Level::Info => 6,
        Level::Debug | Level::Trace => 7,
    }
}

pub fn format_line(journal: bool, level: Level, target: &str, msg: &str) -> String {
    let msg: String = msg.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    if journal {
        format!("<{}>{target}: {msg}", priority(level))
    } else {
        format!("{level:<5} {target}: {msg}")
    }
}

/// `JOURNAL_STREAM` is "dev:ino" of the journal stream. Child processes inherit the variable even
/// when their stderr is something else (a terminal started from a service, for example).
pub fn journal_stream_matches(var: &str, dev: u64, ino: u64) -> bool {
    var.split_once(':')
        .and_then(|(d, i)| Some((d.parse::<u64>().ok()?, i.parse::<u64>().ok()?)))
        == Some((dev, ino))
}

fn stderr_is_journal() -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some(var) = std::env::var_os("JOURNAL_STREAM") else {
        return false;
    };
    let Ok(fd) = std::io::stderr().as_fd().try_clone_to_owned() else {
        return false;
    };
    let Ok(meta) = std::fs::File::from(fd).metadata() else {
        return false;
    };
    journal_stream_matches(&var.to_string_lossy(), meta.dev(), meta.ino())
}

/// Under greetd the greeter's stderr does not end up in the journal, so Crema also writes its own
/// log file. Lines logged before the file is known (the config is read first) are buffered.
enum FileSink {
    Buffering(Vec<String>),
    File(File),
    Off,
}

const MAX_BUFFERED_LINES: usize = 500;

static FILE_SINK: Mutex<FileSink> = Mutex::new(FileSink::Buffering(Vec::new()));

fn push_line(sink: &mut FileSink, line: &str) {
    match sink {
        FileSink::Buffering(buffer) => {
            if buffer.len() < MAX_BUFFERED_LINES {
                buffer.push(line.to_string());
            }
        }
        FileSink::File(file) => {
            let _ = writeln!(file, "{line}");
        }
        FileSink::Off => {}
    }
}

/// Switches the sink to `file`, writing what was buffered first.
fn attach(sink: &mut FileSink, mut file: File) {
    if let FileSink::Buffering(buffer) = std::mem::replace(sink, FileSink::Off) {
        for line in buffer {
            let _ = writeln!(file, "{line}");
        }
    }
    *sink = FileSink::File(file);
}

/// Keeps the previous run as `<path>.1`, then creates a fresh private file.
fn open_log_file(path: &Path) -> std::io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.exists() {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        let _ = fs::rename(path, old);
    }
    fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)
}

/// Starts logging to `path` (and keeps the previous run next to it). Failure is logged, never fatal.
pub fn set_file(path: &Path) {
    match open_log_file(path) {
        Ok(file) => {
            attach(&mut FILE_SINK.lock().unwrap_or_else(|p| p.into_inner()), file);
            log::info!("logging to {}", path.display());
        }
        Err(e) => {
            *FILE_SINK.lock().unwrap_or_else(|p| p.into_inner()) = FileSink::Off;
            log::warn!("cannot write the log file {}: {e}", path.display());
        }
    }
}

struct Logger {
    journal: bool,
}

impl Log for Logger {
    fn enabled(&self, m: &Metadata) -> bool {
        allowed(
            m.target(),
            m.level(),
            from_u8(APP_LEVEL.load(Ordering::Relaxed)),
            from_u8(DEP_LEVEL.load(Ordering::Relaxed)),
        )
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            let line = format_line(
                self.journal,
                record.level(),
                record.target(),
                &record.args().to_string(),
            );
            let _ = writeln!(std::io::stderr().lock(), "{line}");
            let stamped = format!(
                "{} {}",
                chrono::Local::now().format("%H:%M:%S"),
                format_line(false, record.level(), record.target(), &record.args().to_string())
            );
            push_line(&mut FILE_SINK.lock().unwrap_or_else(|p| p.into_inner()), &stamped);
        }
    }

    fn flush(&self) {}
}

/// Install the logger and a panic hook that logs panics. Call once, early.
/// `app`: level for Crema's own targets, `deps`: level for everything else.
pub fn init(app: LevelFilter, deps: LevelFilter) {
    set_levels(app, deps);
    let _ = log::set_boxed_logger(Box::new(Logger { journal: stderr_is_journal() }));
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("panic: {info}");
        previous(info);
    }));
}

/// Which binary is running, for the first lines of the log: its path and when the file was last modified.
/// When a fix "does not work", this shows at a glance whether the new build is the one that ran.
pub fn binary_stamp() -> String {
    let exe = std::env::current_exe().ok();
    let modified = exe
        .as_ref()
        .and_then(|p| fs::metadata(p).ok())
        .and_then(|m| m.modified().ok())
        .map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M:%S").to_string());
    match (exe, modified) {
        (Some(path), Some(when)) => format!("{} (modified {when})", path.display()),
        (Some(path), None) => path.display().to_string(),
        _ => "unknown binary".to_string(),
    }
}

/// Change the levels after the config has been read.
pub fn set_levels(app: LevelFilter, deps: LevelFilter) {
    APP_LEVEL.store(app as u8, Ordering::Relaxed);
    DEP_LEVEL.store(deps as u8, Ordering::Relaxed);
    // The facade filters first, so it must let through whichever of the two is more verbose.
    log::set_max_level(app.max(deps));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_lines_carry_syslog_priorities() {
        assert_eq!(format_line(true, Level::Error, "t", "m"), "<3>t: m");
        assert_eq!(format_line(true, Level::Warn, "t", "m"), "<4>t: m");
        assert_eq!(format_line(true, Level::Info, "t", "m"), "<6>t: m");
        assert_eq!(format_line(true, Level::Debug, "t", "m"), "<7>t: m");
        assert_eq!(format_line(true, Level::Trace, "t", "m"), "<7>t: m");
    }

    #[test]
    fn plain_lines_are_aligned() {
        assert_eq!(format_line(false, Level::Info, "t", "msg"), "INFO  t: msg");
        assert_eq!(format_line(false, Level::Error, "t", "msg"), "ERROR t: msg");
    }

    #[test]
    fn newlines_cannot_forge_extra_log_lines() {
        let line = format_line(true, Level::Info, "t", "ok\n<3>fake: forged");
        assert!(!line.contains('\n'));
        assert_eq!(line, "<6>t: ok <3>fake: forged");
    }

    #[test]
    fn escape_sequences_are_neutralised() {
        let line = format_line(false, Level::Warn, "t", "\x1b[31mred\x1b[0m\r");
        assert!(!line.chars().any(|c| c.is_control()), "{line:?}");
    }

    #[test]
    fn unicode_is_preserved() {
        assert_eq!(format_line(false, Level::Info, "t", "héllo 日本"), "INFO  t: héllo 日本");
    }

    #[test]
    fn our_targets_are_recognised() {
        assert!(is_ours("crema"));
        assert!(is_ours("crema_core::greetd"));
        assert!(is_ours("crema_greeter"));
        assert!(!is_ours("zbus::connection::handshake::common"));
        assert!(!is_ours("cremation")); // prefix match must stop at the underscore
        assert!(!is_ours("gpui_platform_linux::linux::platform"));
    }

    #[test]
    fn dependencies_use_their_own_level() {
        let (app, deps) = (LevelFilter::Info, LevelFilter::Warn);
        assert!(allowed("crema_core::config", Level::Info, app, deps));
        assert!(!allowed("zbus::proxy", Level::Info, app, deps));
        assert!(allowed("zbus::proxy", Level::Warn, app, deps));
        assert!(!allowed("crema_core::config", Level::Debug, app, deps));
        assert!(allowed("zbus::proxy", Level::Debug, LevelFilter::Info, LevelFilter::Debug));
        assert!(!allowed("crema_core::x", Level::Error, LevelFilter::Off, LevelFilter::Trace));
    }

    #[test]
    fn journal_stream_variable_must_match_stderr() {
        assert!(journal_stream_matches("8:123456", 8, 123456));
        assert!(!journal_stream_matches("8:123456", 8, 999)); // inherited variable, different stream
        assert!(!journal_stream_matches("9:123456", 8, 123456));
        assert!(!journal_stream_matches("garbage", 8, 123456));
        assert!(!journal_stream_matches("", 0, 0));
        assert!(!journal_stream_matches("8:", 8, 0));
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn buffered_lines_reach_the_file_in_order_before_later_ones() {
        let dir = crate::testutil::TempDir::new("log-attach");
        let mut sink = FileSink::Buffering(vec![]);
        push_line(&mut sink, "first");
        push_line(&mut sink, "second");
        attach(&mut sink, open_log_file(&dir.path().join("g.log")).unwrap());
        push_line(&mut sink, "third");
        drop(sink);
        assert_eq!(read(&dir.path().join("g.log")), "first\nsecond\nthird\n");
    }

    #[test]
    fn the_buffer_is_bounded() {
        let mut sink = FileSink::Buffering(vec![]);
        for i in 0..MAX_BUFFERED_LINES + 50 {
            push_line(&mut sink, &i.to_string());
        }
        match sink {
            FileSink::Buffering(b) => assert_eq!(b.len(), MAX_BUFFERED_LINES),
            _ => panic!("still buffering"),
        }
    }

    #[test]
    fn a_disabled_sink_drops_lines() {
        let mut sink = FileSink::Off;
        push_line(&mut sink, "ignored"); // must not panic or buffer
        assert!(matches!(sink, FileSink::Off));
    }

    #[test]
    fn the_log_file_is_private_and_the_previous_run_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::testutil::TempDir::new("log-rotate");
        let path = dir.path().join("sub/greeter.log"); // the directory is created on demand

        let mut first = open_log_file(&path).unwrap();
        writeln!(first, "run one").unwrap();
        drop(first);
        let second = open_log_file(&path).unwrap();
        drop(second);

        assert_eq!(read(&path), "", "the new run starts empty");
        assert_eq!(read(&dir.path().join("sub/greeter.log.1")), "run one\n");
        for p in [path.clone(), dir.path().join("sub/greeter.log.1")] {
            assert_eq!(fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn an_unwritable_log_location_is_an_error_not_a_panic() {
        let dir = crate::testutil::TempDir::new("log-bad");
        let file = dir.write("not-a-dir", "x");
        assert!(open_log_file(&file.join("greeter.log")).is_err());
    }

    #[test]
    fn the_binary_stamp_names_the_running_executable_and_its_date() {
        let stamp = binary_stamp();
        let exe = std::env::current_exe().unwrap();
        assert!(stamp.contains(&*exe.to_string_lossy()), "{stamp}");
        assert!(stamp.contains("(modified 20"), "{stamp}");
    }

    #[test]
    fn level_round_trip() {
        for l in [
            LevelFilter::Off,
            LevelFilter::Error,
            LevelFilter::Warn,
            LevelFilter::Info,
            LevelFilter::Debug,
            LevelFilter::Trace,
        ] {
            assert_eq!(from_u8(l as u8), l);
        }
    }
}
