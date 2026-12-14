//! Names for Claude Code sessions. Claude Code writes `~/.claude/sessions/<pid>.json` for each live
//! session with fields such as `"name"`, `"cwd"` and `"status"`. Reading it turns "claude.exe 47496"
//! into "my-project-session". Files are checked at most once every 5 seconds (with negative caching)
//! and re-parsed only when their modification time changes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::{fmt::sanitize_meta, read_small_text};

const STAT_COOLDOWN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct SessionInfo {
    pub name: Option<String>,
    pub cwd: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug)]
struct CachedSession {
    checked_at: Instant,
    data: Option<(SystemTime, SessionInfo)>,
}

#[derive(Debug)]
pub struct ClaudeSessions {
    dir: Option<PathBuf>,
    cache: HashMap<(u32, i64), CachedSession>,
}

impl ClaudeSessions {
    pub fn new() -> Self {
        let dir = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(|h| PathBuf::from(h).join(".claude").join("sessions"));
        Self {
            dir,
            cache: HashMap::new(),
        }
    }

    /// Session info for a live `(pid, create_time)` Claude Code instance, keyed by full process
    /// lifetime so a reused PID never inherits a previous session's name.
    pub fn get(&mut self, pid: u32, create_time: i64) -> Option<&SessionInfo> {
        let dir = self.dir.as_ref()?;
        let key = (pid, create_time);
        let now = Instant::now();
        let needs_check = self
            .cache
            .get(&key)
            .is_none_or(|c| now.duration_since(c.checked_at) >= STAT_COOLDOWN);
        if needs_check {
            let path = dir.join(format!("{pid}.json"));
            let previous = self.cache.remove(&key).and_then(|entry| entry.data);
            let data = load_session(&path, create_time, previous);
            // Negative results also observe the cooldown, including partially written files.
            self.cache.insert(
                key,
                CachedSession {
                    checked_at: now,
                    data,
                },
            );
        }
        self.cache
            .get(&key)
            .and_then(|c| c.data.as_ref())
            .map(|(_, i)| i)
    }

    /// Forget process lifetimes that are no longer alive.
    pub fn retain(&mut self, alive: impl Fn((u32, i64)) -> bool) {
        self.cache.retain(|k, _| alive(*k));
    }
}

impl Default for ClaudeSessions {
    fn default() -> Self {
        Self::new()
    }
}

type SessionData = (SystemTime, SessionInfo);

fn load_session(
    path: &Path,
    create_time: i64,
    previous: Option<SessionData>,
) -> Option<SessionData> {
    let mut options = std::fs::File::options();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.read(true).open(path).ok()?;
    let meta = file.metadata().ok()?;
    // Both times are Windows FILETIMEs. A PID-named file may outlive its writer.
    let modified = meta.modified().ok()?;
    let unix = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let ticks =
        (unix.as_secs() + 11_644_473_600) * 10_000_000 + u64::from(unix.subsec_nanos() / 100);
    if !meta.is_file() || ticks < u64::try_from(create_time).ok()? {
        return None;
    }
    if previous.as_ref().is_some_and(|(t, _)| *t == modified) {
        return previous;
    }
    let text = read_small_text(file)?;
    Some((modified, parse_session(&text)?))
}

fn parse_session(text: &str) -> Option<SessionInfo> {
    // Struct deserialization also accepts positional arrays. Require the named object format.
    if !text.trim_start().starts_with('{') {
        return None;
    }
    let mut info: SessionInfo = serde_json::from_str(text).ok()?;
    for (field, limit) in [
        (&mut info.name, 128),
        (&mut info.cwd, 4096),
        (&mut info.status, 64),
    ] {
        *field = field
            .as_deref()
            .map(|s| sanitize_meta(s, limit))
            .filter(|s| !s.is_empty());
    }
    Some(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_top_level_strings_and_cleans_display_text() {
        let info = parse_session(r#"{"pid":123,"extra":{"name":"nested"},"cwd":"C:\\work","name":"a\"b\u0041\uD83D\uDE80","status":"\u001bactive\n\u202e"}"#).unwrap();
        assert_eq!(info.name.as_deref(), Some("a\"bA🚀"));
        assert_eq!(info.cwd.as_deref(), Some(r"C:\work"));
        assert_eq!(info.status.as_deref(), Some("active"));
        assert_eq!(
            parse_session(r#"{"other":{"name":"nested"}}"#)
                .unwrap()
                .name,
            None
        );
    }

    #[test]
    fn rejects_partial_invalid_and_ambiguous_sessions() {
        for text in [
            r#"{"name":"abc""#,
            r#"{"name":42}"#,
            r#"{"name":"a","name":"b"}"#,
            r#"["a","b","c"]"#,
        ] {
            assert!(parse_session(text).is_none());
        }
    }

    #[test]
    fn stale_file_cannot_label_a_new_process_lifetime() {
        let path =
            std::env::temp_dir().join(format!("hogwatch-session-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"name":"old"}"#).unwrap();
        let first = load_session(&path, 1, None).unwrap();
        let later = load_session(&path, i64::MAX, Some(first));
        std::fs::remove_file(path).unwrap();
        assert!(later.is_none());
    }
}
