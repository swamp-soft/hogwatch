//! Optional same-session sensor host. One read-only, anonymous connection per
//! snapshot. Collecting telemetry never launches anything. The separately
//! confirmed interactive action lives in `sensors::setup`.
use super::super::{Batch, BoardProbe, Group, HelperStatus, Reading};
use serde::Deserialize;
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_PIPE_BUSY, HANDLE};
use windows::Win32::Storage::FileSystem::SECURITY_ANONYMOUS;
use windows::Win32::System::Pipes::{GetNamedPipeServerSessionId, PeekNamedPipe};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;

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

pub(super) fn collect(batch: &mut Batch) -> HelperStatus {
    let mut session = 0;
    // SAFETY: own process ID and valid output variable.
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }.is_err() {
        return HelperStatus::Unavailable;
    }
    let path = format!(r"\\.\pipe\hogwatch.sensors.v1.{session}");
    match read_snapshot(&path, session) {
        Ok(bytes) => decode(&bytes, batch),
        Err(status) => status,
    }
}

fn read_snapshot(path: &str, session: u32) -> Result<Vec<u8>, HelperStatus> {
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
    let mut server = 0;
    // SAFETY: the file owns this pipe handle for the entire operation.
    if unsafe { GetNamedPipeServerSessionId(handle, &mut server) }.is_err() || server != session {
        return Err(HelperStatus::Unavailable);
    }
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
            return if count == data.len() {
                Ok(data)
            } else {
                Err(HelperStatus::Invalid)
            };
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
        let group = match row.kind {
            "cpu" => Group::Cpu,
            "board" => Group::Board,
            "fan" => Group::Fan,
            "cpu_power" => Group::CpuPower,
            "power" => Group::Power,
            _ => continue,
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
    #[ignore = "build providers/windows in Debug first"]
    fn sensor_host_interop() {
        use std::path::Path;
        let program = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../providers/windows/bin/Debug/net10.0-windows/win-x64/hogwatch-sensors.exe");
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
                match read_snapshot(&path, session) {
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
