//! Explicit, confirmed handoff to an installed cooling application. The helper
//! remains read-only, and no executable or arguments come from dashboard.json.
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Controller {
    pub name: &'static str,
    pub program: PathBuf,
    pub profiles: Vec<String>,
}

impl Controller {
    pub fn installed() -> Vec<Self> {
        #[cfg(not(any(windows, target_os = "linux")))]
        let controllers = Vec::new();
        #[cfg(any(windows, target_os = "linux"))]
        let mut controllers = Vec::new();
        #[cfg(windows)]
        for base in program_folders() {
            for (name, rel) in [
                ("Argus Monitor", r"ArgusMonitor\ArgusMonitor.exe"),
                ("AMD Software", r"AMD\CNext\CNext\RadeonSoftware.exe"),
                ("Fan Control", r"FanControl\FanControl.exe"),
            ] {
                let program = base.join(rel);
                if program.is_file() && !controllers.iter().any(|c: &Self| c.name == name) {
                    let profiles = if name == "Fan Control" {
                        profiles(program.parent().expect("absolute path"))
                    } else {
                        Vec::new()
                    };
                    controllers.push(Self {
                        name,
                        program,
                        profiles,
                    });
                }
            }
        }
        #[cfg(target_os = "linux")]
        for (name, path) in [
            ("CoolerControl", "/usr/bin/coolercontrol"),
            ("Fancontrol GUI", "/usr/bin/fancontrol-gui"),
        ] {
            let program = PathBuf::from(path);
            if program.is_file() {
                controllers.push(Self {
                    name,
                    program,
                    profiles: Vec::new(),
                });
            }
        }
        controllers
    }

    fn command(&self, profile: Option<&str>) -> io::Result<Command> {
        let dir = self
            .program
            .parent()
            .filter(|_| self.program.is_absolute() && self.program.is_file())
            .ok_or_else(|| io::Error::other("The installed controller was not found."))?;
        let mut cmd = Command::new(&self.program);
        cmd.current_dir(dir);
        if let Some(name) = profile {
            // Fan Control resolves a filename within its own Configurations
            // directory. Recheck at confirmation time. Never invoke a shell.
            if self.name != "Fan Control"
                || !self.profiles.iter().any(|p| p == name)
                || !profiles(dir).iter().any(|p| p == name)
            {
                return Err(io::Error::other(
                    "This Fan Control profile is no longer available.",
                ));
            }
            cmd.arg("-c").arg(name);
        }
        Ok(cmd)
    }

    pub fn launch(&self, profile: Option<&str>) -> io::Result<()> {
        let mut child = self.command(profile)?.spawn()?;
        // Reap short-lived forwarding clients without blocking the dashboard.
        let _ = std::thread::Builder::new()
            .name("cooling-app".into())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }
}

#[cfg(windows)]
fn program_folders() -> Vec<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
    };
    [FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86]
        .into_iter()
        .filter_map(|id| {
            // SAFETY: id is a valid known-folder GUID, None selects the current
            // user. On success Shell owns the allocation until we free it below.
            let ptr = unsafe { SHGetKnownFolderPath(&id, KF_FLAG_DONT_VERIFY, None) }.ok()?;
            // SAFETY: Shell returned a NUL-terminated wide string. Copy before
            // freeing the COM allocation, including on UTF-16 conversion failure.
            let path = unsafe {
                let path = ptr.to_string();
                CoTaskMemFree(Some(ptr.0.cast()));
                path
            };
            path.ok().map(PathBuf::from).filter(|p| p.is_absolute())
        })
        .collect()
}

fn profiles(base: &Path) -> Vec<String> {
    let dir = base.join("Configurations");
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Ok(entries) = dir.read_dir() else {
        return Vec::new();
    };
    let mut names: Vec<_> = entries
        .take(256)
        .flatten()
        .filter_map(|entry| {
            if !entry.file_type().is_ok_and(|t| t.is_file()) {
                return None;
            }
            let name = entry.file_name().into_string().ok()?;
            (name.len() <= 100
                && name.ends_with(".json")
                && !name.starts_with(['-', '.', ' '])
                && !name.ends_with(".runtimeconfig.json")
                && !name.ends_with(".deps.json")
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || " ._-()".contains(c)))
            .then_some(name)
        })
        .collect();
    names.sort_unstable();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_uses_one_known_profile_and_no_shell_or_raw_fan_commands() {
        let base = std::env::temp_dir().join(format!(
            "hogwatch-fans-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let dir = base.join("Configurations");
        std::fs::create_dir_all(&dir).unwrap();
        let program = base.join("Controller.exe");
        std::fs::write(&program, []).unwrap();
        for name in [
            "My saved curve.json",
            "bad&name.json",
            "-evil.json",
            "tool.runtimeconfig.json",
            "other.ini",
        ] {
            std::fs::write(dir.join(name), b"{}").unwrap();
        }
        let mut app = Controller {
            name: "Fan Control",
            program,
            profiles: profiles(&base),
        };
        assert_eq!(app.profiles, ["My saved curve.json"]);
        let command = app.command(Some("My saved curve.json")).unwrap();
        assert_eq!(command.get_program(), app.program);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["-c", "My saved curve.json"]
        );
        assert_eq!(app.command(None).unwrap().get_args().len(), 0);
        assert!(app.command(Some("../My saved curve.json")).is_err());
        app.name = "Other";
        assert!(app.command(Some("My saved curve.json")).is_err());
        app.name = "Fan Control";
        std::fs::remove_file(dir.join("My saved curve.json")).unwrap();
        assert!(app.command(Some("My saved curve.json")).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }
}
