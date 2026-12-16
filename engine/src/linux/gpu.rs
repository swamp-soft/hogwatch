//! Linux adapter totals only. A slow or stuck driver must never block procfs.
//! Keep one adapter for the lifetime of a sampler so reservations never span
//! independent VRAM pools. No user-supplied library paths or external tools.
use crate::model::GpuTotals;
use crate::sensors::nvml::Nvml;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const PERIOD: Duration = Duration::from_millis(500);
const TTL: Duration = Duration::from_secs(2);

#[derive(Debug)]
struct Snapshot {
    started: Instant,
    totals: GpuTotals,
}

impl Snapshot {
    fn current(&self, now: Instant) -> Option<&GpuTotals> {
        (now.saturating_duration_since(self.started) <= TTL).then_some(&self.totals)
    }
}

type Shared = Arc<Mutex<Option<Snapshot>>>;

#[derive(Debug)]
pub(crate) struct GpuSampler {
    state: Shared,
    _lifetime: mpsc::Sender<()>,
    pub(crate) totals: GpuTotals,
}

impl GpuSampler {
    pub(crate) fn new() -> Option<Self> {
        // Skip a permanent worker entirely on a typical VM or headless host.
        let nvidia = Path::new("/dev/nvidiactl").exists() || Path::new("/dev/dxg").exists();
        let drm = Path::new("/sys/class/drm");
        if !nvidia && !cards(drm).any(|dir| dir.join("gpu_busy_percent").exists()) {
            return None;
        }
        let state = Shared::default();
        let (keep, done) = mpsc::channel();
        let output = state.clone();
        std::thread::Builder::new()
            .name("gpu-totals".into())
            .spawn(move || {
                let nvml = nvidia.then(Nvml::open).flatten();
                let mut source = None;
                loop {
                    let started = Instant::now();
                    // Do not switch to a different card if one query fails.
                    let totals = match source.get_or_insert_with(|| choose(nvml.as_ref(), drm)) {
                        Source::Nvidia => nvml.as_ref().and_then(Nvml::adapter),
                        Source::Amd(path) => amd(path),
                        Source::Missing => break,
                    };
                    if let Ok(mut slot) = output.lock() {
                        *slot = totals.map(|totals| Snapshot { started, totals });
                    }
                    if done.recv_timeout(PERIOD) != Err(mpsc::RecvTimeoutError::Timeout) {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            state,
            _lifetime: keep,
            totals: GpuTotals::default(),
        })
    }

    pub(crate) fn sample(&mut self) {
        self.totals = self
            .state
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref()?.current(Instant::now()).cloned())
            .unwrap_or_default();
    }
}

enum Source {
    Nvidia,
    Amd(PathBuf),
    Missing,
}

fn cards(drm: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(drm)
        .into_iter()
        .flatten()
        .flatten()
        .take(512)
        .filter_map(|e| {
            let file = e.file_name();
            file.to_str()?.strip_prefix("card")?.parse::<u32>().ok()?;
            Some(e.path().join("device"))
        })
}

fn choose(nvml: Option<&Nvml>, drm: &Path) -> Source {
    if nvml.and_then(Nvml::adapter).is_some() {
        return Source::Nvidia;
    }
    cards(drm)
        .filter_map(|dir| Some((amd(&dir)?.vram_total, dir)))
        .max()
        .map_or(Source::Missing, |(_, dir)| Source::Amd(dir))
}

fn amd(path: &Path) -> Option<GpuTotals> {
    let read = |file: &str| crate::read_small_text(std::fs::File::open(path.join(file)).ok()?);
    if read("vendor")?.trim() != "0x1002" {
        return None;
    }
    let number = |key: &str| read(key)?.trim().parse::<u64>().ok();
    let name = read("product_name")
        .map(|s| crate::fmt::sanitize_meta(s.trim(), 96))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let id = path
                .parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .unwrap_or("DRM");
            format!("AMD GPU · {id}")
        });
    from_counts(
        name,
        number("gpu_busy_percent")?,
        number("mem_info_vram_used"),
        number("mem_info_vram_total"),
    )
}

fn from_counts(
    adapter_name: String,
    busy: u64,
    used: Option<u64>,
    total: Option<u64>,
) -> Option<GpuTotals> {
    if busy > 100 {
        return None;
    }
    let (vram_used, vram_total) = used
        .zip(total)
        .filter(|&(used, total)| total > 0 && used <= total)
        .unwrap_or_default();
    Some(GpuTotals {
        available: true,
        adapter_name,
        util: busy as f32,
        vram_used,
        vram_total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_memory_is_not_an_empty_card_and_invalid_utilization_is_unavailable() {
        for used in [None, Some(4097)] {
            let t = from_counts("test".into(), 0, used, Some(4096)).unwrap();
            assert_eq!(t.vram_total, 0);
            assert!(t.available);
        }
        assert!(from_counts("test".into(), 101, None, None).is_none());
    }

    #[test]
    fn elapsed_time_includes_time_inside_the_driver() {
        let started = Instant::now();
        let snap = Snapshot {
            started,
            totals: from_counts("test".into(), 42, Some(512), Some(4096)).unwrap(),
        };
        assert_eq!(snap.current(started + PERIOD).unwrap().vram_used, 512);
        assert!(snap.current(started + TTL + PERIOD).is_none());
    }
}
