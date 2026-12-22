//! Optional same-session sensor host. One read-only, anonymous connection per
//! snapshot. Collecting telemetry never launches anything. The separately
//! confirmed interactive action lives in `sensors::setup`.
use super::super::{Batch, BoardProbe, Group, HelperStatus, Reading};
use crate::sys::details::OwnedProcess;
use serde::Deserialize;
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_PIPE_BUSY, HANDLE};
use windows::Win32::Security::{
    GetLengthSid, GetTokenInformation, IsValidSid, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
    TokenElevation, TokenUser,
};
use windows::Win32::Storage::FileSystem::SECURITY_ANONYMOUS;
use windows::Win32::System::Pipes::{
    GetNamedPipeServerProcessId, GetNamedPipeServerSessionId, PeekNamedPipe,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

const SOURCE: &str = "Hogwatch / LHM";
const MAX_BYTES: usize = 65536;
// Board probes occasionally take longer than one 500 ms display tick.
// Give a concurrent dashboard time to finish the same physical sample.
// Only the sensor worker waits, and a missing helper still returns immediately.
const DEADLINE: Duration = Duration::from_millis(1500);

#[derive(Deserialize)]
struct Frame<'a> {
    version: u32,
    #[serde(default)]
    board: BoardProbe,
    #[serde(borrow)]
    channels: Vec<Channel<'a>>,
}

#[derive(Deserialize)]
struct Channel<'a> {
    id: &'a str,
    name: String,
    kind: &'a str,
    value: f32,
}

fn channel_group(kind: &str, value: f32) -> Option<Group> {
    let (group, range) = match kind {
        "cpu" => (Group::Cpu, -100.0..=250.0),
        "board" => (Group::Board, -100.0..=250.0),
        "fan" => (Group::Fan, 0.0..=200_000.0),
        "cpu_power" => (Group::CpuPower, 0.0..=100_000.0),
        "power" => (Group::Power, 0.0..=100_000.0),
        _ => return None,
    };
    (value.is_finite() && range.contains(&value)).then_some(group)
}

pub(super) fn collect(batch: &mut Batch) -> HelperStatus {
    match snapshot() {
        Ok(bytes) => decode(&bytes, batch),
        Err(status) => status,
    }
}

fn snapshot() -> Result<Vec<u8>, HelperStatus> {
    let mut session = 0;
    // SAFETY: own process ID and valid output variable.
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }.is_err() {
        return Err(HelperStatus::Unavailable);
    }
    let path = format!(r"\\.\pipe\hogwatch.sensors.v1.{session}");
    read_snapshot(&path, session)
}

pub(crate) fn hardware(cpu: &mut crate::hardware::Cpu, memory: &mut crate::hardware::Memory) {
    memory.timing_status =
        "Active timings require the read-only helper on a supported DDR4 controller.";
    if let Ok(bytes) = snapshot() {
        apply_extras(&bytes, cpu, memory);
    }
}

fn apply_extras(
    bytes: &[u8],
    cpu: &mut crate::hardware::Cpu,
    memory: &mut crate::hardware::Memory,
) {
    #[derive(Deserialize)]
    struct Extras {
        version: u32,
        #[serde(default)]
        timings: Option<Vec<crate::hardware::Timing>>,
        #[serde(default, rename = "coreClocks")]
        clocks: Vec<f32>,
    }
    if bytes.len() > MAX_BYTES {
        return;
    }
    let Ok(Extras {
        version: 1,
        timings,
        clocks,
    }) = serde_json::from_slice(bytes)
    else {
        return;
    };
    if !clocks.is_empty()
        && clocks.len() <= 128
        && clocks.iter().all(|n| (1.0..=20_000.0).contains(n))
    {
        cpu.clocks_mhz = clocks.into_iter().map(|v| v.round() as u32).collect();
        cpu.clock_source = Some("CPU sensor sample");
    }
    let Some(rows) = timings else {
        memory.timing_status =
            "This helper predates timing support. Reconnect with an updated pair.";
        return;
    };
    memory.timing_status =
        "Active timings unavailable. The helper supports Vermeer DDR4 with PawnIO.";
    if !(1..=2).contains(&rows.len())
        || rows.iter().any(|t| {
            t.channel > 1
                || !(4..=62).contains(&t.cl)
                || !(4..=62).contains(&t.rcd_rd)
                || !(4..=62).contains(&t.rcd_wr)
                || !(4..=62).contains(&t.rp)
                || !(8..=126).contains(&t.ras)
                || t.rc < t.ras
                || t.rc == 255
                || !(1..=2).contains(&t.command_rate)
                || !(12..=120).contains(&t.ratio_thirds)
                || t.refresh_interval == 0
        })
        || (rows.len() == 2 && rows[0].channel == rows[1].channel)
    {
        return;
    }
    memory.timings = rows;
    memory.timing_status = "Controller sample in DRAM cycles";
    memory.timing_source = Some("AMD UMC / PawnIO");
}

struct Token(HANDLE);

impl Drop for Token {
    fn drop(&mut self) {
        // SAFETY: this object owns the token handle returned by OpenProcessToken and closes it once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn open_token(process: HANDLE) -> Option<Token> {
    let mut token = HANDLE::default();
    // SAFETY: process is a live process or current-process pseudo-handle; token is a valid out-pointer.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    Some(Token(token))
}

fn token_user_sid(token: HANDLE) -> Option<Vec<u8>> {
    const SID_HEADER: usize = 8;
    let mut required = 0u32;
    // SAFETY: token is live; the null zero-length buffer and return-length pointer are valid for
    // the expected ERROR_INSUFFICIENT_BUFFER query.
    let first = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut required) };
    let Err(error) = first else {
        return None;
    };
    if error.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
        || !(size_of::<TOKEN_USER>() as u32..=4096).contains(&required)
    {
        return None;
    }
    // u64 storage gives TOKEN_USER and its SID pointer the required alignment.
    let mut storage = vec![0u64; (required as usize).div_ceil(8)];
    let mut written = 0u32;
    // SAFETY: storage is writable for `required` bytes and aligned; written is a valid out-pointer.
    unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(storage.as_mut_ptr().cast()),
            required,
            &mut written,
        )
    }
    .ok()?;
    if written < size_of::<TOKEN_USER>() as u32 || written > required {
        return None;
    }
    // SAFETY: storage is aligned for TOKEN_USER and the kernel reported enough valid bytes for it.
    let user = unsafe { &*storage.as_ptr().cast::<TOKEN_USER>() };
    let sid = user.User.Sid;
    if sid.is_invalid() {
        return None;
    }
    let start = (sid.0 as usize).checked_sub(storage.as_ptr() as usize)?;
    let header_end = start.checked_add(SID_HEADER)?;
    if header_end > written as usize {
        return None;
    }
    // SAFETY: the fixed SID header was proven to lie inside the returned buffer.
    let header = unsafe { std::slice::from_raw_parts(sid.0.cast::<u8>(), SID_HEADER) };
    let length = SID_HEADER.checked_add((header[1] as usize).checked_mul(4)?)?;
    let end = start.checked_add(length)?;
    if end > written as usize {
        return None;
    }
    // SAFETY: the complete variable-length SID range was proven inside the live buffer before
    // either API reads it. IsValidSid also validates the revision and subauthority count.
    if !unsafe { IsValidSid(sid) }.as_bool() {
        return None;
    }
    // SAFETY: the same validated SID range remains live for this query.
    if unsafe { GetLengthSid(sid) } as usize != length {
        return None;
    }
    // SAFETY: the complete SID range was checked against the initialized token buffer, which stays
    // live while the bytes are copied.
    Some(unsafe { std::slice::from_raw_parts(sid.0.cast::<u8>(), length) }.to_vec())
}

fn token_elevated(token: HANDLE) -> Option<bool> {
    let mut elevation = TOKEN_ELEVATION::default();
    let mut written = 0u32;
    // SAFETY: token is live, elevation is writable for its exact size, and written is valid.
    unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut written,
        )
    }
    .ok()?;
    (written as usize == size_of::<TOKEN_ELEVATION>()).then_some(elevation.TokenIsElevated != 0)
}

fn process_identity(process: HANDLE) -> Option<(Vec<u8>, bool)> {
    let token = open_token(process)?;
    Some((token_user_sid(token.0)?, token_elevated(token.0)?))
}

fn identity_accepted(sid: &[u8], elevated: bool, own_sid: Option<&[u8]>) -> bool {
    elevated && own_sid == Some(sid)
}

fn own_user_sid() -> Option<&'static [u8]> {
    static SID: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    SID.get_or_init(|| {
        // SAFETY: GetCurrentProcess returns a pseudo-handle that remains valid for this process and
        // must not be closed; only the separately returned token handle is owned and closed.
        let process = unsafe { GetCurrentProcess() };
        let token = open_token(process)?;
        token_user_sid(token.0)
    })
    .as_deref()
}

fn strip_win_prefix(path: &str) -> &str {
    path.strip_prefix(r"\\?\")
        .or_else(|| path.strip_prefix(r"\??\"))
        .unwrap_or(path)
}

fn path_byte_eq_icase(a: u8, b: u8) -> bool {
    let a = if a == b'/' {
        b'\\'
    } else {
        a.to_ascii_lowercase()
    };
    let b = if b == b'/' {
        b'\\'
    } else {
        b.to_ascii_lowercase()
    };
    a == b
}

fn paths_equal_icase(a: &str, b: &str) -> bool {
    let a = strip_win_prefix(a);
    let b = strip_win_prefix(b);
    let has_dot_component = |path: &str| {
        path.split(['\\', '/'])
            .any(|part| part == "." || part == "..")
    };
    !has_dot_component(a)
        && !has_dot_component(b)
        && a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .all(|(x, y)| path_byte_eq_icase(x, y))
}

fn is_helper_image(path: &str) -> bool {
    strip_win_prefix(path)
        .rsplit(['\\', '/'])
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("hogwatch-sensors.exe"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PairPolicy {
    Unpaired,
    Paired(PathBuf),
    Invalid,
}

fn pair_policy_for(exe: Option<&Path>, digest: Option<&str>) -> PairPolicy {
    let Some(digest) = digest else {
        return PairPolicy::Unpaired;
    };
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return PairPolicy::Invalid;
    }
    let Some(parent) = exe.and_then(Path::parent) else {
        return PairPolicy::Invalid;
    };
    PairPolicy::Paired(parent.join("sensor-helper").join("hogwatch-sensors.exe"))
}

fn pair_policy() -> PairPolicy {
    let exe = std::env::current_exe().ok();
    pair_policy_for(exe.as_deref(), option_env!("HOGWATCH_HELPER_SHA256"))
}

struct VerifiedProcess {
    pid: u32,
    create_time: i64,
    image: Arc<str>,
    sid: Vec<u8>,
    _process: OwnedProcess,
}

fn verified_process(pid: u32) -> Result<VerifiedProcess, HelperStatus> {
    let process = OwnedProcess::try_open(pid, PROCESS_QUERY_LIMITED_INFORMATION)
        .map_err(|_| HelperStatus::Unavailable)?;
    let create_time = process.create_time().ok_or(HelperStatus::Unavailable)?;
    let image = process.image_path().ok_or(HelperStatus::Unavailable)?;
    if !is_helper_image(&image) {
        return Err(HelperStatus::Unavailable);
    }
    match pair_policy() {
        PairPolicy::Unpaired => {}
        PairPolicy::Paired(expected) => {
            let expected = expected.to_str().ok_or(HelperStatus::Unavailable)?;
            // Conservative by design: compare exact Win32 path text except for case, slash
            // direction and the Win32 prefix. Dot components and different aliases or 8.3 names
            // are rejected rather than canonicalized. Setup launches this exact expected path.
            if !paths_equal_icase(&image, expected) {
                return Err(HelperStatus::Unavailable);
            }
        }
        PairPolicy::Invalid => return Err(HelperStatus::Unavailable),
    }
    let (sid, elevated) = process_identity(process.handle()).ok_or(HelperStatus::Unavailable)?;
    if !identity_accepted(&sid, elevated, own_user_sid()) {
        return Err(HelperStatus::Unavailable);
    }
    Ok(VerifiedProcess {
        pid,
        create_time,
        image,
        sid,
        _process: process,
    })
}

fn verify_session(handle: HANDLE, session: u32) -> Result<(), HelperStatus> {
    let mut server_session = 0;
    // SAFETY: the caller owns a live pipe handle and the out-pointer is a writable local.
    unsafe { GetNamedPipeServerSessionId(handle, &mut server_session) }
        .map_err(|_| HelperStatus::Unavailable)?;
    if server_session == session {
        Ok(())
    } else {
        Err(HelperStatus::Unavailable)
    }
}

fn pipe_server_pid(handle: HANDLE) -> Result<u32, HelperStatus> {
    let mut pid = 0;
    // SAFETY: the pipe handle remains live and pid is a writable local.
    unsafe { GetNamedPipeServerProcessId(handle, &mut pid) }
        .map_err(|_| HelperStatus::Unavailable)?;
    Ok(pid)
}

fn same_lifetime(
    pid: u32,
    create_time: i64,
    other_pid: u32,
    other_create_time: Option<i64>,
) -> bool {
    pid == other_pid && other_create_time == Some(create_time)
}

impl VerifiedProcess {
    fn revalidate(&self, handle: HANDLE) -> Result<(), HelperStatus> {
        let pid = pipe_server_pid(handle)?;
        if pid != self.pid {
            return Err(HelperStatus::Unavailable);
        }
        let process = OwnedProcess::try_open(pid, PROCESS_QUERY_LIMITED_INFORMATION)
            .map_err(|_| HelperStatus::Unavailable)?;
        if !same_lifetime(self.pid, self.create_time, pid, process.create_time()) {
            return Err(HelperStatus::Unavailable);
        }
        let image = process.image_path().ok_or(HelperStatus::Unavailable)?;
        if !paths_equal_icase(&image, &self.image) {
            return Err(HelperStatus::Unavailable);
        }
        let (sid, elevated) =
            process_identity(process.handle()).ok_or(HelperStatus::Unavailable)?;
        if !elevated || sid.as_slice() != self.sid.as_slice() {
            return Err(HelperStatus::Unavailable);
        }
        Ok(())
    }
}

/// Accept a pipe only when its server is the elevated same-user helper process. The returned guard
/// retains the verified lifetime and must remain held until the payload has been revalidated.
fn verify_server(handle: HANDLE, session: u32) -> Result<VerifiedProcess, HelperStatus> {
    verify_session(handle, session)?;
    let server = verified_process(pipe_server_pid(handle)?)?;
    server.revalidate(handle)?;
    Ok(server)
}

fn read_snapshot(path: &str, session: u32) -> Result<Vec<u8>, HelperStatus> {
    read_snapshot_with_verifier(path, session, |handle, session| {
        verify_server(handle, session).map(Some)
    })
}

/// Payload interoperability only; production collectors never use this session-only verifier.
#[cfg(test)]
fn read_snapshot_session_only_for_interop(
    path: &str,
    session: u32,
) -> Result<Vec<u8>, HelperStatus> {
    read_snapshot_with_verifier(path, session, |handle, session| {
        verify_session(handle, session).map(|_| None)
    })
}

fn read_snapshot_with_verifier(
    path: &str,
    session: u32,
    verify: impl Fn(HANDLE, u32) -> Result<Option<VerifiedProcess>, HelperStatus>,
) -> Result<Vec<u8>, HelperStatus> {
    let start = Instant::now();
    let mut pipe = loop {
        let result = OpenOptions::new()
            .read(true)
            .security_qos_flags(SECURITY_ANONYMOUS.0)
            .open(path);
        match result {
            Ok(file) => break file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(HelperStatus::Offline),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                if start.elapsed() >= DEADLINE {
                    return Err(HelperStatus::Busy);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return Err(HelperStatus::Unavailable),
        }
    };
    let handle = HANDLE(pipe.as_raw_handle());
    let server = verify(handle, session)?;
    // A host writes one complete message. Only read bytes already waiting.
    // A slow or abandoned endpoint cannot hold up all the other sensors.
    loop {
        let mut available = 0;
        // SAFETY: no data buffer is supplied. The size output lives through the call.
        unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut available), None) }
            .map_err(|_| HelperStatus::Unavailable)?;
        if available as usize > MAX_BYTES {
            return Err(HelperStatus::Invalid);
        }
        if available != 0 {
            let mut data = vec![0; available as usize];
            let count = pipe
                .read(&mut data)
                .map_err(|_| HelperStatus::Unavailable)?;
            if count != data.len() {
                return Err(HelperStatus::Invalid);
            }
            if let Some(server) = &server {
                server.revalidate(handle)?;
            }
            return Ok(data);
        }
        if start.elapsed() >= DEADLINE {
            return Err(HelperStatus::Busy);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn decode(bytes: &[u8], batch: &mut Batch) -> HelperStatus {
    if bytes.len() > MAX_BYTES {
        return HelperStatus::Invalid;
    }
    let Ok(frame) = serde_json::from_slice::<Frame<'_>>(bytes) else {
        return HelperStatus::Invalid;
    };
    if frame.version != 1 || frame.channels.len() > 128 {
        return HelperStatus::Invalid;
    }
    batch.board_probe = frame.board;
    let mut ids = HashSet::new();
    let before = batch.readings.len();
    for row in frame.channels {
        let Some(group) = channel_group(row.kind, row.value) else {
            continue;
        };
        if !row.id.starts_with('/')
            || row.id.len() > 192
            || row.id.len() < 2
            || !row
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/-._".contains(&b))
            || !ids.insert(row.id)
        {
            continue;
        }
        batch.add(Reading::new(
            SOURCE,
            row.id.to_owned(),
            row.name,
            group,
            row.value,
        ));
    }
    if batch.readings.len() == before {
        HelperStatus::Empty
    } else {
        HelperStatus::Connected
    }
}

pub(super) fn already_read(batch: &Batch, reading: &Reading) -> bool {
    let Some(id) = reading.id.strip_prefix("LibreHardwareMonitor/") else {
        return false;
    };
    batch.readings.iter().any(|entry| {
        entry.source == SOURCE
            && entry
                .id
                .strip_prefix(SOURCE)
                .and_then(|s| s.strip_prefix('/'))
                == Some(id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_image_and_paired_paths_are_exact() {
        for path in [
            r"C:\Tools\hogwatch-sensors.exe",
            r"\\?\C:\Tools\HOGWATCH-SENSORS.EXE",
            "C:/Tools/hogwatch-sensors.exe",
        ] {
            assert!(is_helper_image(path), "{path}");
        }
        for path in [
            r"C:\Tools\other.exe",
            r"C:\Tools\hogwatch-sensors.exe.backup",
            r"C:\Tools\hogwatch-sensors.exe\child.exe",
            "",
        ] {
            assert!(!is_helper_image(path), "{path}");
        }
        assert!(paths_equal_icase(
            r"\\?\C:\Tools\sensor-helper\hogwatch-sensors.exe",
            "c:/tools/SENSOR-HELPER/HOGWATCH-SENSORS.EXE"
        ));
        assert!(!paths_equal_icase(
            r"C:\Tools\hogwatch-sensors.exe",
            r"C:\Tools\hogwatch-sensors.exe.backup"
        ));
    }

    #[test]
    fn current_process_token_and_identity_policy_are_consistent() {
        // SAFETY: GetCurrentProcess returns a pseudo-handle that is not closed here.
        let process = unsafe { GetCurrentProcess() };
        let (sid, elevated) = process_identity(process).expect("current process token identity");
        assert!(sid.len() >= 8);
        assert_eq!(sid.len(), 8 + sid[1] as usize * 4);
        assert_eq!(own_user_sid(), Some(sid.as_slice()));
        assert!(identity_accepted(&sid, true, Some(&sid)));
        assert!(!identity_accepted(&sid, false, Some(&sid)));
        assert!(!identity_accepted(&sid, true, None));
        let mut other = sid.clone();
        *other.last_mut().unwrap() ^= 1;
        assert!(!identity_accepted(&other, true, Some(&sid)));
        assert_eq!(
            elevated,
            token_elevated(open_token(process).unwrap().0).unwrap()
        );
    }

    #[test]
    fn pair_policy_rejects_invalid_metadata_and_preserves_the_exact_path() {
        let exe = Path::new(r"C:\Apps\hogwatch.exe");
        let digest = "a".repeat(64);
        assert_eq!(
            pair_policy_for(Some(exe), Some(&digest)),
            PairPolicy::Paired(PathBuf::from(r"C:\Apps\sensor-helper\hogwatch-sensors.exe"))
        );
        assert_eq!(pair_policy_for(Some(exe), None), PairPolicy::Unpaired);
        assert_eq!(pair_policy_for(None, None), PairPolicy::Unpaired);
        assert_eq!(pair_policy_for(Some(exe), Some("abc")), PairPolicy::Invalid);
        assert_eq!(
            pair_policy_for(Some(exe), Some(&"g".repeat(64))),
            PairPolicy::Invalid
        );
        assert_eq!(pair_policy_for(None, Some(&digest)), PairPolicy::Invalid);
        for path in [
            r"C:\Apps\.\sensor-helper\hogwatch-sensors.exe",
            r"C:\Apps\other\..\sensor-helper\hogwatch-sensors.exe",
        ] {
            assert!(!paths_equal_icase(path, path));
        }
        assert!(!paths_equal_icase(
            r"C:\Apps\sensor-helper\hogwatch-sensors.exe",
            r"C:\Apps\other\..\sensor-helper\hogwatch-sensors.exe"
        ));
    }

    #[test]
    fn process_revalidation_rejects_pid_reuse() {
        assert!(same_lifetime(42, 100, 42, Some(100)));
        assert!(!same_lifetime(42, 100, 42, Some(101)));
        assert!(!same_lifetime(42, 100, 43, Some(100)));
        assert!(!same_lifetime(42, 100, 42, None));
    }

    #[test]
    fn protocol_values_are_finite_and_plausible_for_their_group() {
        for (kind, value) in [
            ("cpu", -100.0),
            ("cpu", -40.0),
            ("board", 0.0),
            ("board", 250.0),
            ("fan", 0.0),
            ("fan", 200_000.0),
            ("cpu_power", 0.0),
            ("power", 100_000.0),
        ] {
            assert!(channel_group(kind, value).is_some(), "{kind} {value}");
        }
        for (kind, value) in [
            ("cpu", -100.1),
            ("board", 250.1),
            ("fan", -0.1),
            ("fan", 200_000.1),
            ("cpu_power", -1.0),
            ("power", 100_000.1),
            ("cpu", f32::NAN),
            ("fan", f32::INFINITY),
            ("power", f32::NEG_INFINITY),
            ("control", 20.0),
        ] {
            assert!(channel_group(kind, value).is_none(), "{kind} {value}");
        }

        let mut batch = Batch::default();
        let payload = br#"{"version":1,"channels":[
            {"id":"/cpu/temperature/0","kind":"cpu","name":"Below zero","value":-40},
            {"id":"/cpu/temperature/1","kind":"cpu","name":"Too hot","value":251},
            {"id":"/fan/0","kind":"fan","name":"Stopped","value":0},
            {"id":"/fan/1","kind":"fan","name":"Too fast","value":200001},
            {"id":"/power/0","kind":"power","name":"Too much","value":100001}
        ]}"#;
        assert_eq!(decode(payload, &mut batch), HelperStatus::Connected);
        assert_eq!(batch.readings.len(), 2);
        assert_eq!(batch.readings[0].value, -40.0);
        assert_eq!(batch.readings[1].value, 0.0);
    }

    #[test]
    fn a_pipe_served_by_another_program_is_refused() {
        use std::io::Write;
        use std::os::windows::io::FromRawHandle;
        use windows::Win32::Storage::FileSystem::PIPE_ACCESS_OUTBOUND;
        use windows::Win32::System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE,
        };
        const PAYLOAD: &[u8] = br#"{"version":1,"channels":[]}"#;

        /// Serve the payload to one client from this process, which is not the helper.
        fn serve(path: &str) -> std::thread::JoinHandle<()> {
            // SAFETY: the name is a NUL-terminated string that lives through the call, and no
            // security attributes are passed.
            let pipe = unsafe {
                CreateNamedPipeW(
                    &windows::core::HSTRING::from(path),
                    PIPE_ACCESS_OUTBOUND,
                    PIPE_TYPE_MESSAGE | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    4096,
                    4096,
                    0,
                    None,
                )
            };
            assert!(!pipe.is_invalid(), "{}", io::Error::last_os_error());
            // SAFETY: the handle was just created, is valid and has no other owner.
            let mut pipe = unsafe { std::fs::File::from_raw_handle(pipe.0) };
            std::thread::spawn(move || {
                // SAFETY: `pipe` owns the live handle through this blocking call, which passes no
                // OVERLAPPED. It fails when the client connected first, or has already left.
                let _ = unsafe { ConnectNamedPipe(HANDLE(pipe.as_raw_handle()), None) };
                // The flush keeps the pipe open until the client has read the message or left.
                let _ = pipe.write_all(PAYLOAD).and_then(|()| pipe.sync_all());
            })
        }

        let mut session = 0;
        // SAFETY: own process, valid storage for the session number.
        unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }.unwrap();
        let path = |name: &str| {
            format!(
                r"\\.\pipe\hogwatch.sensor-test.{name}.{}",
                std::process::id()
            )
        };

        // The payload can be read without the identity check, so only that check refuses it. On a
        // busy machine the server can take longer to answer than the reader waits.
        let limit = Instant::now() + Duration::from_secs(120);
        let mut served = Vec::new();
        let payload = loop {
            let path = path(&format!("control{}", served.len()));
            served.push(serve(&path));
            match read_snapshot_session_only_for_interop(&path, session) {
                Err(HelperStatus::Busy) if Instant::now() < limit => {}
                read => break read,
            }
        };
        assert_eq!(payload.as_deref(), Ok(PAYLOAD));
        // Both are refused before anything is read.
        served.push(serve(&path("refused")));
        assert_eq!(
            read_snapshot(&path("refused"), session),
            Err(HelperStatus::Unavailable)
        );
        served.push(serve(&path("session")));
        assert_eq!(
            read_snapshot_session_only_for_interop(&path("session"), session.wrapping_add(1)),
            Err(HelperStatus::Unavailable)
        );
        for server in served {
            server.join().unwrap();
        }
    }

    #[test]
    #[ignore = "build providers/windows in Debug first"]
    fn sensor_host_interop() {
        use std::path::Path;
        let program = std::env::var_os("HOGWATCH_SENSOR_INTEROP_EXE")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR")).join(
                    "../providers/windows/bin/Debug/net10.0-windows/win-x64/hogwatch-sensors.exe",
                )
            });
        let mut test = std::process::Command::new(program)
            .arg("--interop-test")
            .spawn()
            .unwrap();
        let path = format!(r"\\.\pipe\hogwatch.sensor-test.{}", test.id());
        let mut session = 0;
        // SAFETY: own process, valid storage for the session number.
        unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }.unwrap();
        let start = Instant::now();
        for sample in 0..8 {
            let bytes = loop {
                // Payload interoperability only; identity policy is tested separately and production
                // always uses read_snapshot with the full elevated-process verifier.
                match read_snapshot_session_only_for_interop(&path, session) {
                    Ok(bytes) => break bytes,
                    Err(HelperStatus::Offline | HelperStatus::Busy)
                        if start.elapsed() < Duration::from_secs(5) =>
                    {
                        assert!(
                            test.try_wait().unwrap().is_none(),
                            "host exited after {sample} frames"
                        );
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(status) => panic!("request {sample}: {status:?}"),
                }
            };
            let mut batch = Batch::default();
            assert_eq!(decode(&bytes, &mut batch), HelperStatus::Connected);
            assert_eq!(batch.board_probe, BoardProbe::Active);
            assert_eq!(batch.readings.len(), 4);
            assert_eq!(batch.readings[3].group, Group::CpuPower);
            assert_eq!(batch.readings[3].value, 62.5);
            assert_eq!(batch.readings[0].value, 54.5);
            assert_eq!(batch.readings[1].group, Group::Board);
            assert_eq!(batch.readings[2].value, 0.);
        }
        assert!(test.wait().unwrap().success());
    }

    #[test]
    fn filters_input_without_overwriting_native_readings() {
        let mut batch = Batch::default();
        batch.add(Reading::new(
            "WDDM",
            "gpu".into(),
            "Graphics".into(),
            Group::Gpu,
            47.,
        ));
        let json = br#"{"version":1,"channels":[
            {"id":"/amdcpu/0/temperature/0","kind":"cpu","name":"CPU Package","value":57.25},
            {"id":"/lpc/chip/temperature/0","kind":"board","name":"Mainboard","value":40},
            {"id":"/lpc/chip/fan/0","kind":"fan","name":"Pump","value":0},
            {"id":"/lpc/chip/fan/0","kind":"fan","name":"Duplicate","value":1234},
            {"id":"/lpc/chip/fan/1","kind":"fan","name":"Invalid","value":-1},
            {"id":"/other","kind":"control","name":"Invalid","value":80}
        ]}"#;
        assert_eq!(decode(json, &mut batch), HelperStatus::Connected);
        assert_eq!(batch.readings.len(), 4);
        assert_eq!(batch.readings[1].value, 57.25);
        assert_eq!(batch.readings[2].group, Group::Board);
        assert_eq!(batch.readings[3].value, 0.);
        let duplicate = Reading::new(
            "LibreHardwareMonitor",
            "/lpc/chip/fan/0".into(),
            "Fan".into(),
            Group::Fan,
            170.,
        );
        assert!(already_read(&batch, &duplicate));
        assert!(!already_read(&batch, &batch.readings[0]));
    }

    #[test]
    fn missing_controller_is_distinct_from_missing_cpu_or_an_offline_helper() {
        let mut b = Batch::default();
        let payload = br#"{"version":1,"board":"no_controller","channels":[
            {"id":"/cpu/temperature/0","kind":"cpu","name":"CPU","value":54}
        ]}"#;
        assert_eq!(decode(payload, &mut b), HelperStatus::Connected);
        assert_eq!(b.board_probe, BoardProbe::NoController);
        assert!(b.board_probe.message().unwrap().contains("controller"));
        assert_eq!(b.readings.len(), 1);
        assert_eq!(b.readings[0].group, Group::Cpu);
        assert_eq!(
            decode(br#"{"version":1,"board":"future","channels":[]}"#, &mut b),
            HelperStatus::Empty
        );
        assert_eq!(b.board_probe, BoardProbe::Unknown);
    }

    #[test]
    fn empty_malformed_oversize_and_unknown_protocols_are_distinct() {
        let mut b = Batch::default();
        assert_eq!(
            decode(br#"{"version":1,"channels":[]}"#, &mut b),
            HelperStatus::Empty
        );
        for input in [
            br#"{"version":2,"channels":[]}"#.as_slice(),
            b"{",
            &vec![0; MAX_BYTES + 1],
        ] {
            assert_eq!(decode(input, &mut b), HelperStatus::Invalid);
        }
        assert!(b.readings.is_empty());
    }
}

#[test]
fn extra_hardware_fields_are_bounded_and_independent_of_sensor_protocol() {
    use crate::hardware::{Cpu, Memory};
    let (mut processor, mut mem) = (Cpu::default(), Memory::default());
    let sample = serde_json::json!({
        "channel":0, "cl":16, "rcdRd":18,"rcdWr":18,"rp":18, "ras":36,"rc":54,
        "commandRate":1,"gearDown":true,"refreshInterval":10000,"ratioThirds":48
    });
    let data = serde_json::json!({"version":1,"coreClocks":[3032.5,3100.0],"timings":[sample]});
    apply_extras(
        &serde_json::to_vec(&data).unwrap(),
        &mut processor,
        &mut mem,
    );
    assert_eq!(processor.clocks_mhz, [3033, 3100]);
    assert_eq!(mem.timings[0].rcd_rd, 18);
    for bad in [
        serde_json::json!({"version":1,"timings":[sample,sample],"coreClocks":[-1]}),
        serde_json::json!({"version":2,"timings":[sample],"coreClocks":[3]}),
        serde_json::json!({"version":1,"timings":[],"coreClocks":[20001]}),
        serde_json::json!({"version":1,"channels":[]}),
    ] {
        let (mut cpu, mut ram) = (Cpu::default(), Memory::default());
        apply_extras(&serde_json::to_vec(&bad).unwrap(), &mut cpu, &mut ram);
        assert!(ram.timings.is_empty() && cpu.clocks_mhz.is_empty());
    }
}
