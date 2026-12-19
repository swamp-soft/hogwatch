//! The lock has a stable name and inode. The data file is atomically
//! replaced, so read-only observers see a complete revision without locking.
use super::{Action, Frame, Job, Queue, Rejection, now_ms};
use crate::clock::Instant;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Store {
    directory: PathBuf,
}

#[derive(Debug)]
pub struct Snapshot {
    pub queue: Queue,
    pub at: u64,
}

const LIMIT: u64 = 128 * 1024;
const STATE: &str = "queue-v1.json";

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid queue state. Preserved the existing file.",
    )
}

#[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
fn options() -> OpenOptions {
    let mut file = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        file.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        file.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    }
    file
}

fn ordinary(f: &File) -> io::Result<()> {
    let info = f.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(invalid());
        }
    }
    if !info.is_file() {
        return Err(invalid());
    }
    Ok(())
}

fn try_lock(path: &Path) -> io::Result<File> {
    let mut opts = options();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0);
    }
    let file = opts
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    ordinary(&file)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: a live file descriptor and constant lock flags. Dropping
        // the only owned file handle also releases the lock after a crash.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(file)
}

fn lock(dir: &Path) -> io::Result<File> {
    let path = dir.join("queue-v1.lock");
    let at = Instant::now();
    loop {
        match try_lock(&path) {
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || (cfg!(windows) && e.raw_os_error() == Some(32)) =>
            {
                if at.elapsed() >= Duration::from_secs(2) {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "Queue busy. Retry shortly.",
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

impl Store {
    pub fn local() -> io::Result<Self> {
        let directory = crate::settings::config_dir()
            .filter(|d| d.is_absolute())
            .ok_or_else(|| io::Error::other("No local queue directory."))?;
        Ok(Self { directory })
    }

    #[cfg(test)]
    pub(super) fn test(dir: &Path) -> Self {
        Self {
            directory: dir.into(),
        }
    }

    fn load(&self) -> io::Result<Queue> {
        let file = match options().read(true).open(self.directory.join(STATE)) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Queue::default()),
            Err(e) => return Err(e),
        };
        ordinary(&file)?;
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid());
        }
        serde_json::from_slice::<Queue>(&bytes)
            .ok()
            .filter(Queue::valid)
            .ok_or_else(invalid)
    }

    pub fn snapshot(&self) -> io::Result<Snapshot> {
        let mut queue = self.load()?;
        let at = now_ms();
        queue.expire(at).map_err(|_| invalid())?;
        Ok(Snapshot { queue, at })
    }

    fn save(&self, queue: &Queue) -> io::Result<()> {
        if !queue.valid() {
            return Err(invalid());
        }
        let bytes = serde_json::to_vec(queue)?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid());
        }
        let tmp = self
            .directory
            .join(format!("queue.tmp.{}.{}", std::process::id(), now_ms()));
        let mut f = options().write(true).create_new(true).open(&tmp)?;
        let result = (|| {
            f.write_all(&bytes)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, self.directory.join(STATE))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    pub fn change(
        &self,
        action: Action,
        frame: Option<&Frame>,
    ) -> io::Result<Result<Job, Rejection>> {
        fs::create_dir_all(&self.directory)?;
        let _guard = lock(&self.directory)?;
        let Snapshot { mut queue, at } = self.snapshot()?;
        // The caller samples before taking the writer lock. A slow client
        // cannot make admission decisions from a paused or stale snapshot.
        if matches!(action, Action::Claim { .. })
            && frame.is_none_or(|f| f.ts_unix_ms.abs_diff(at as i64) > 5_000)
        {
            return Ok(Err(Rejection::Unknown("stale_sample")));
        }
        let result = queue.apply(action, at, frame);
        if result.is_ok() {
            self.save(&queue)?;
        }
        Ok(result)
    }
}
