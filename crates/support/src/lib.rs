use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
const LIMIT: u64 = 1024 * 1024;

#[cfg(windows)]
pub mod clipboard;
#[cfg(windows)]
pub mod dpi;
#[cfg(windows)]
pub mod theme;

pub fn log_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("VoicChat")
        .join("logs")
}

pub fn open_logs() -> io::Result<()> {
    let dir = log_dir();
    fs::create_dir_all(&dir)?;
    #[cfg(windows)]
    {
        use std::{os::windows::ffi::OsStrExt, ptr::null};
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let path: Vec<_> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let verb: Vec<_> = "open".encode_utf16().chain(Some(0)).collect();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                path.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize <= 32 {
            return Err(io::Error::other("Windows не смогла открыть папку журналов"));
        }
    }
    Ok(())
}
#[derive(Clone)]
struct LogWriter(Arc<Mutex<RotatingFile>>);
struct RotatingFile {
    file: Option<File>,
    path: PathBuf,
    size: u64,
    limit: u64,
}
impl RotatingFile {
    fn new(path: PathBuf, limit: u64) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            file: Some(file),
            path,
            size,
            limit,
        })
    }
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.size + bytes.len() as u64 > self.limit {
            self.file.take();
            let previous = self.path.with_extension("log.1");
            if previous.exists() {
                fs::remove_file(&previous)?;
            }
            fs::rename(&self.path, previous)?;
            self.size = 0;
        }
        if self.file.is_none() {
            self.file = Some(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)?,
            );
        }
        let bytes = &bytes[..bytes.len().min(self.limit as usize)];
        self.file.as_mut().unwrap().write_all(bytes)?;
        self.size += bytes.len() as u64;
        Ok(())
    }
}
impl Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(bytes);
        // Diagnostics must not terminate the call if a disk becomes full.
        if let Ok(mut log) = self.0.lock() {
            let _ = log.append(bytes);
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        if let Ok(mut log) = self.0.lock() {
            if let Some(file) = &mut log.file {
                let _ = file.flush();
            }
        }
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogWriter {
    type Writer = Self;
    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}
fn prune(dir: &Path, role: &str) -> io::Result<()> {
    let mut files: Vec<_> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with(&format!("{role}-")) && name.ends_with(".log")
        })
        .map(|e| e.path())
        .collect();
    files.sort();
    for path in files.iter().take(files.len().saturating_sub(9)) {
        // Windows may refuse removal of a log belonging to a running process.
        if fs::remove_file(path).is_ok() {
            let _ = fs::remove_file(path.with_extension("log.1"));
        }
    }
    Ok(())
}
pub fn init(role: &str) {
    let dir = log_dir();
    let log = (|| -> io::Result<_> {
        fs::create_dir_all(&dir)?;
        prune(&dir, role)?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let path = dir.join(format!("{role}-{timestamp:020}-{}.log", std::process::id()));
        Ok(LogWriter(Arc::new(Mutex::new(RotatingFile::new(
            path, LIMIT,
        )?))))
    })();
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    match log {
        Ok(writer) => {
            let _ = tracing_subscriber::fmt()
                .with_ansi(false)
                .with_env_filter(filter)
                .with_writer(writer)
                .try_init();
            tracing::info!(version = env!("CARGO_PKG_VERSION"), %role, directory = %dir.display(), "VoicChat started");
        }
        Err(error) => {
            let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
            tracing::warn!(%error, "file logging unavailable");
        }
    }
    std::panic::set_hook(Box::new(|panic| {
        tracing::error!(%panic, "unexpected application failure");
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn logs_rotate_and_old_sessions_are_pruned() {
        let dir = std::env::temp_dir().join(format!(
            "voicechat-logs-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("client-00.log");
        let mut log = RotatingFile::new(path.clone(), 16).unwrap();
        log.append(b"first event\n").unwrap();
        log.append(b"second event\n").unwrap();
        assert_eq!(
            fs::read(path.with_extension("log.1")).unwrap(),
            b"first event\n"
        );
        log.append(&[b'x'; 100]).unwrap();
        drop(log);
        assert_eq!(fs::metadata(&path).unwrap().len(), 16);
        for i in 1..20 {
            fs::write(dir.join(format!("client-{i:02}.log")), b"test").unwrap();
        }
        fs::write(dir.join("server-00.log"), b"keep").unwrap();
        prune(&dir, "client").unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 10);
        assert!(dir.join("server-00.log").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
