//! The optional local build pairs the two front ends with one exact helper.
//! A matching filename, preference or channel name never grants launch access.
use super::LaunchResult;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, GetLastError,
};
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, GetDriveTypeW,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Pipes::{NMPWAIT_NOWAIT, WaitNamedPipeW};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HRESULT, HSTRING, w};

const EXPECTED: Option<&str> = option_env!("HOGWATCH_HELPER_SHA256");
const MISSING: &str = "No paired helper here. Rebuild with providers/windows/Build-Sensors.ps1.";
const CHANGED: &str = "The sensor helper does not match this build. Rebuild both together.";
const UNSAFE_PATH: &str = "Use a local, non-redirected sensor-helper folder on a fixed drive.";

pub(super) fn program() -> Option<PathBuf> {
    EXPECTED.filter(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit()))?;
    let exe = std::env::current_exe().ok()?;
    let path = exe
        .parent()?
        .join("sensor-helper")
        .join("hogwatch-sensors.exe");
    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    let Prefix::Disk(drive) = prefix.kind() else {
        return None;
    };
    let root = HSTRING::from(format!("{}:\\", drive as char));
    // SAFETY: root is a NUL-terminated drive root valid for this call.
    let fixed = unsafe { GetDriveTypeW(&root) } == 3; // DRIVE_FIXED
    (fixed && path.is_file()).then_some(path)
}

// Keep both handles until ShellExecuteExW returns. Reject reparse points on
// the opened objects, and deny writes and renames to the executable.
fn hold(path: &Path, directory: bool) -> Result<File, &'static str> {
    let flags = FILE_FLAG_OPEN_REPARSE_POINT.0
        | if directory {
            FILE_FLAG_BACKUP_SEMANTICS.0
        } else {
            0
        };
    let f = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(flags)
        .open(path)
        .map_err(|_| MISSING)?;
    let m = f.metadata().map_err(|_| MISSING)?;
    if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 || m.is_dir() != directory {
        return Err(UNSAFE_PATH);
    }
    Ok(f)
}

fn verified(path: &Path, expected: &str) -> Result<(File, File), &'static str> {
    let dir = hold(path.parent().ok_or(MISSING)?, true)?;
    let file = hold(path, false)?;
    let mut bytes = Vec::new();
    const LIMIT: u64 = 16 << 20;
    (&file)
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| MISSING)?;
    if bytes.is_empty() || bytes.len() as u64 > LIMIT {
        return Err(CHANGED);
    }
    let mut digest = [0; 32];
    // SAFETY: Windows' SHA-256 pseudo-handle takes no secret, the input is
    // bounded to 16 MiB, and digest has the required 32 writable bytes.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, &bytes, &mut digest) }
        .ok()
        .map_err(|_| CHANGED)?;
    let actual: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(CHANGED);
    }
    Ok((dir, file))
}

fn listening(pipe: &HSTRING) -> bool {
    // SAFETY: fixed, local, NUL-terminated name. A busy pipe counts as present.
    unsafe {
        WaitNamedPipeW(pipe, NMPWAIT_NOWAIT).as_bool() || GetLastError() != ERROR_FILE_NOT_FOUND
    }
}

pub(super) fn launch(path: &Path) -> LaunchResult {
    if program().as_deref() != Some(path) {
        return Err(MISSING);
    }
    // SAFETY: constant wide name in the current session. No mutex ownership
    // is requested. Hold the kernel object across approval and initialization.
    let guard = unsafe { CreateMutexW(None, false, w!("Local\\hogwatch.sensor-launch.v1")) }
        .map_err(|_| "Another session is already starting the helper.")?;
    // SAFETY: read on this thread immediately after the successful call.
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    // SAFETY: CreateMutexW returned a new owned handle, closed once on drop.
    let _guard = unsafe { OwnedHandle::from_raw_handle(guard.0) };
    if exists {
        return Err("Another window is already starting the helper.");
    }
    let mut session = 0;
    // SAFETY: current PID with writable session ID output.
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }
        .map_err(|_| "Unable to identify this Windows session.")?;
    let pipe = HSTRING::from(format!(r"\\.\pipe\hogwatch.sensors.v1.{session}"));
    if listening(&pipe) {
        return Ok(());
    }
    let locks = verified(path, EXPECTED.ok_or(MISSING)?)?;
    let file = HSTRING::from(path.as_os_str());
    let dir = HSTRING::from(path.parent().ok_or(MISSING)?.as_os_str());
    let mut request = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("runas"),
        lpFile: windows::core::PCWSTR(file.as_ptr()),
        lpDirectory: windows::core::PCWSTR(dir.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: dedicated worker thread. Balance every successful initialization.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
        .ok()
        .map_err(|_| "Could not initialize the Windows approval request.")?;
    // SAFETY: request points to the verified executable and working directory.
    // Both wide strings and handles outlive this synchronous call. No arguments
    // or shell command are accepted. Windows owns the UAC prompt.
    let result = unsafe { ShellExecuteExW(&mut request) };
    // SAFETY: successful initialization on this same worker above.
    unsafe { CoUninitialize() };
    drop(locks);
    result.map_err(|e| {
        if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
            "Approval canceled. Native readings remain available."
        } else {
            "Windows could not start the helper. Check the local build and .NET 10."
        }
    })?;
    let start = Instant::now();
    while !listening(&pipe) && start.elapsed() < Duration::from_secs(12) {
        std::thread::sleep(Duration::from_millis(150));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filename_alone_cannot_authorize_elevation() {
        let dir = std::env::temp_dir().join(format!("hw-pair-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("hogwatch-sensors.exe");
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verified(&path, hash).is_err());
        std::fs::write(&path, b"abc").unwrap();
        let locks = verified(&path, hash).unwrap();
        assert!(std::fs::write(&path, b"other").is_err());
        drop(locks);
        std::fs::write(&path, b"other").unwrap();
        assert_eq!(verified(&path, hash).unwrap_err(), CHANGED);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
