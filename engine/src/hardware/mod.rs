//! Read-only, on-demand hardware inventory. The process sampler never calls
//! firmware, waits for storage or opens an optional helper on behalf of this view.
mod cpu;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod storage;
mod view;
#[cfg(windows)]
mod windows;

use crate::clock::Instant;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use cpu::leaf as cpuid;
pub use cpu::{brand, preset_brand, short_brand};
use serde::{Deserialize, Serialize};
use std::io;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;
pub use view::{Page, Section};

const TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, Serialize)]
pub struct Inventory {
    pub schema: &'static str,
    pub platform: &'static str,
    pub cpu: Cpu,
    pub graphics: Vec<Graphics>,
    pub board: Board,
    pub memory: Memory,
    pub storage: Storage,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Cpu {
    pub name: String,
    pub architecture: &'static str,
    pub vendor_id: Option<String>,
    pub signature: Option<String>,
    pub family: Option<u32>,
    pub model: Option<u32>,
    pub stepping: Option<u32>,
    pub socket: Option<String>,
    pub packages: Option<u32>,
    pub cores: Option<u32>,
    pub threads: u32,
    pub base_mhz: Option<u32>,
    pub max_mhz: Option<u32>,
    pub firmware_mhz: Option<u32>,
    pub clock_source: Option<&'static str>,
    pub clocks_mhz: Vec<u32>,
    pub caches: Vec<Cache>,
    pub features: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Cache {
    pub level: u32,
    pub kind: &'static str,
    pub size_bytes: u64,
    pub ways: u32,
    pub line_bytes: u32,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Graphics {
    pub name: String,
    pub vendor: Option<&'static str>,
    pub pci_id: Option<String>,
    pub subsystem_id: Option<String>,
    pub revision: Option<u32>,
    pub pci_address: Option<String>,
    pub driver: Option<String>,
    pub driver_date: Option<String>,
    pub dedicated_bytes: Option<u64>,
    pub shared_limit_bytes: Option<u64>,
    pub memory_type: Option<String>,
    pub memory_bandwidth_mb_s: Option<u64>,
    pub memory_clock_mhz: Option<u32>,
    pub core_clock_mhz: Option<u32>,
    pub bios: Option<String>,
    pub link: Option<String>,
    pub max_link: Option<String>,
}

#[cfg(any(windows, target_os = "linux"))]
fn vendor(id: u32) -> Option<&'static str> {
    Some(match id {
        0x1002 => "AMD",
        0x10de => "NVIDIA",
        0x8086 => "Intel",
        0x1af4 => "Virtio",
        0x15ad => "VMware",
        0x1414 => "Microsoft",
        0x1a03 => "ASPEED",
        0x1b36 => "Red Hat",
        0x102b => "Matrox",
        _ => return None,
    })
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Board {
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub revision: Option<String>,
    pub bios_vendor: Option<String>,
    pub bios_version: Option<String>,
    pub bios_date: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Memory {
    pub usable_bytes: Option<u64>,
    pub installed_bytes: Option<u64>,
    pub slots: Option<u32>,
    pub dimms: Vec<Dimm>,
    pub timing_source: Option<&'static str>,
    pub timings: Vec<Timing>,
    pub timing_status: &'static str,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Dimm {
    pub locator: String,
    pub bank: Option<String>,
    pub manufacturer: Option<String>,
    pub part_number: Option<String>,
    pub size_bytes: Option<u64>,
    pub kind: Option<String>,
    pub configured_mt_s: Option<u32>,
    pub reported_mt_s: Option<u32>,
    pub configured_mv: Option<u32>,
    pub ranks: Option<u32>,
    pub data_bits: Option<u32>,
    pub total_bits: Option<u32>,
}

/// Controller timings in DRAM clock cycles. Never infer these from DIMM names.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all(deserialize = "camelCase"))]
pub struct Timing {
    pub channel: u8,
    pub cl: u8,
    pub rcd_rd: u8,
    pub rcd_wr: u8,
    pub rp: u8,
    pub ras: u8,
    pub rc: u8,
    pub command_rate: u8,
    pub gear_down: bool,
    pub refresh_interval: u16,
    pub ratio_thirds: u8,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Storage {
    pub ntfs_delete_notify: Option<bool>,
    pub refs_delete_notify: Option<bool>,
    pub drives: Vec<Drive>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Drive {
    pub device: String,
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub bus: Option<String>,
    pub media: Option<&'static str>,
    pub size_bytes: Option<u64>,
    pub os_health: Option<&'static str>,
    pub trim_supported: Option<bool>,
    pub discard_limit_bytes: Option<u64>,
    pub smart: Option<storage::Smart>,
    pub smart_status: &'static str,
}

pub(crate) fn clean(raw: &str) -> Option<String> {
    let result = raw.split('\0').next()?.chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
        .take(160).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    (!matches!(
        result.to_ascii_lowercase().as_str(),
        "" | "none"
            | "n/a"
            | "not specified"
            | "to be filled by o.e.m."
            | "not available"
            | "default string"
            | "unknown"
            | "not applicable"
            | "no dimm"
    ))
    .then_some(result)
}

impl Inventory {
    fn capture() -> Self {
        let cpu = Cpu {
            name: brand().into(),
            threads: crate::sys::logical_cpus(),
            architecture: std::env::consts::ARCH,
            ..Cpu::default()
        };
        #[cfg(target_arch = "x86_64")]
        let cpu = {
            let mut cpu = cpu;
            cpu::identify(&mut cpu);
            cpu
        };
        let mut out = Self {
            schema: "hogwatch.hardware.v1",
            platform: crate::sys::SYSTEM_NAME,
            cpu,
            board: Board::default(),
            graphics: Vec::new(),
            memory: Memory::default(),
            storage: Storage::default(),
        };
        #[cfg(windows)]
        windows::collect(&mut out);
        #[cfg(target_os = "linux")]
        linux::collect(&mut out);
        #[cfg(target_os = "macos")]
        macos::collect(&mut out);
        out.memory.dimms.sort_by(|a, b| a.locator.cmp(&b.locator));
        out
    }
}

/// One bounded worker per inspector. Repeated refreshes cannot queue work.
/// Never join a blocked firmware call on shutdown.
#[derive(Debug, Default)]
pub struct Inspector {
    pub page: Option<Page>,
    pub data: Option<Inventory>,
    pub error: Option<&'static str>,
    pending: Option<(Instant, Receiver<Inventory>)>,
    pub updated: Option<Instant>,
}

impl Inspector {
    pub fn open(&mut self, page: Page) {
        self.page = Some(page);
        self.poll();
        if self
            .updated
            .is_none_or(|t| t.elapsed() > Duration::from_secs(30))
        {
            self.refresh();
        }
    }

    pub fn refresh(&mut self) {
        if self.pending.is_some() {
            return;
        }
        self.error = None;
        #[cfg(target_arch = "wasm32")]
        return self.accept(crate::demo::hardware());
        #[cfg(not(target_arch = "wasm32"))]
        self.start();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start(&mut self) {
        let (tx, rx) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("hardware".into())
            .spawn(move || {
                let _ = tx.send(Inventory::capture());
            })
            .is_ok()
        {
            self.pending = Some((Instant::now(), rx));
        } else {
            self.error = Some("Could not start the hardware reader.");
        }
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn accept(&mut self, data: Inventory) {
        self.data = Some(data);
        self.error = None;
        self.pending = None;
        self.updated = Some(Instant::now());
    }

    pub fn poll(&mut self) {
        let Some((start, rx)) = &self.pending else {
            return;
        };
        match rx.try_recv() {
            Ok(inv) => self.accept(inv),
            Err(TryRecvError::Empty) if start.elapsed() >= TIMEOUT => {
                self.error = Some("A hardware provider is taking longer than expected.")
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.error = Some("Hardware reader stopped. Try refreshing.");
            }
        }
    }

    /// For synchronous CLI and screenshot modes only.
    pub fn wait(&mut self) -> io::Result<()> {
        if let Some((start, rx)) = &self.pending {
            let data = rx
                .recv_timeout(TIMEOUT.saturating_sub(start.elapsed()))
                .map_err(|_| io::Error::other("hardware inventory unavailable or timed out"))?;
            self.accept(data);
        }
        if let Some(error) = self.error {
            return Err(io::Error::other(error));
        }
        Ok(())
    }
}

pub fn run(args: &[String]) -> u8 {
    match args {
        [cmd, help] if cmd == "--hardware" && matches!(help.as_str(), "--help" | "-h") => {
            crate::cli::output(|out| {
                writeln!(
                    out,
                    "--hardware    Read CPU, GPU, board, DIMM and drive metadata as JSON (hogwatch.hardware.v1).\n--hardware-view [overview|cpu|gpu|board|memory|storage]    Open F6 in either UI."
                )
            })
        }
        [cmd] if cmd == "--hardware" => crate::cli::output(|out| {
            let mut reader = Inspector::default();
            reader.refresh();
            reader.wait()?;
            serde_json::to_writer(&mut *out, &reader.data)?;
            writeln!(out)
        }),
        _ => {
            eprintln!("error: use --hardware on its own. See --hardware --help");
            2
        }
    }
}

#[test]
fn omits_missing_data_control_sequences_and_firmware_fillers() {
    assert_eq!(clean(" To be filled by O.E.M. "), None);
    assert_eq!(clean("A\u{202e} \u{1b}  B\0hidden").as_deref(), Some("A B"));
}

#[cfg(any(windows, target_os = "linux"))]
fn memory_type(id: u32) -> Option<&'static str> {
    Some(match id {
        18 => "DDR",
        19 => "DDR2",
        20 => "DDR2 FB-DIMM",
        24 => "DDR3",
        26 => "DDR4",
        27 => "LPDDR",
        28 => "LPDDR2",
        29 => "LPDDR3",
        30 => "LPDDR4",
        32 => "HBM",
        33 => "HBM2",
        34 => "DDR5",
        35 => "LPDDR5",
        36 => "HBM3",
        _ => return None,
    })
}
