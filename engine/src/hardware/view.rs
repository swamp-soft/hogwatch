#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Overview,
    Cpu,
    Gpu,
    Board,
    Memory,
    Storage,
}
#[derive(Debug)]
pub struct Section {
    pub title: String,
    pub fields: Vec<(String, String)>,
}

use super::{Cpu, Drive, Graphics, Inventory, Memory};

impl Page {
    pub const ALL: [Self; 6] = [
        Self::Overview,
        Self::Cpu,
        Self::Gpu,
        Self::Board,
        Self::Memory,
        Self::Storage,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
            Self::Board => "Board",
            Self::Memory => "Memory",
            Self::Storage => "Storage",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|p| s.eq_ignore_ascii_case(p.label()))
    }
    pub fn step(self, back: bool) -> Self {
        let n = Self::ALL.len();
        Self::ALL[(self as usize + if back { n - 1 } else { 1 }) % n]
    }
}

impl Section {
    fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            fields: Vec::new(),
        }
    }
    fn put(&mut self, k: impl Into<String>, v: impl ToString) {
        self.fields.push((k.into(), v.to_string()));
    }
    fn opt(&mut self, k: &str, v: Option<impl ToString>) {
        if let Some(v) = v {
            self.put(k, v);
        }
    }
    fn bytes(&mut self, k: &str, v: Option<u64>) {
        self.opt(k, v.map(binary));
    }
    fn mhz(&mut self, k: &str, v: Option<u32>) {
        self.opt(k, v.map(|n| format!("{n} MHz")));
    }
    fn unavailable(&mut self, s: &str) {
        self.put("Unavailable", s);
    }
}
fn binary(bytes: u64) -> String {
    for (unit, scale) in [
        ("TiB", 1u64 << 40),
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1 << 10),
    ] {
        if bytes >= scale {
            return if bytes.is_multiple_of(scale) {
                format!("{} {unit}", bytes / scale)
            } else {
                format!("{:.2} {unit}", bytes as f64 / scale as f64)
            };
        }
    }
    format!("{bytes} B")
}
fn yes(v: bool) -> &'static str {
    if v { "Yes" } else { "No" }
}

impl Inventory {
    pub fn sections(&self, page: Page) -> Vec<Section> {
        let mut sections = Vec::new();
        let overview = page == Page::Overview;
        if overview || page == Page::Cpu {
            self.cpu.sections(&mut sections, overview);
        }
        if overview || page == Page::Gpu {
            for (i, gpu) in self.graphics.iter().enumerate() {
                sections.push(gpu.section(i, overview));
            }
            if self.graphics.is_empty() {
                let mut s = Section::new("Graphics");
                s.unavailable("No display adapter exposed to this session or guest.");
                sections.push(s);
            }
        }
        if overview || page == Page::Board {
            let b = &self.board;
            let mut s = Section::new("Mainboard & firmware");
            s.opt("Product", b.product.as_ref());
            s.opt("Manufacturer", b.manufacturer.as_ref());
            s.opt("Revision", b.revision.as_ref());
            if !overview {
                s.opt("BIOS vendor", b.bios_vendor.as_ref());
            }
            s.opt("BIOS", b.bios_version.as_ref());
            s.opt("BIOS date", b.bios_date.as_ref());
            if b.product.is_none() {
                s.unavailable("The firmware did not expose a board model.");
            }
            sections.push(s);
        }
        if overview || page == Page::Memory {
            self.memory.sections(&mut sections, overview);
        }
        if overview || page == Page::Storage {
            let mut s = Section::new("Storage & TRIM");
            let ordered = &self.storage.drives;
            if ordered.is_empty() {
                s.unavailable("No physical disks exposed to this session.");
            }
            for d in ordered {
                let model = d.model.as_deref().or(d.bus.as_deref()).unwrap_or("Drive");
                let size = d
                    .size_bytes
                    .map(|n| format!(" · {}", binary(n)))
                    .unwrap_or_default();
                s.put(&d.device, format!("{model}{size}"));
            }
            if !overview {
                if crate::WINDOWS {
                    for (fs, state) in [
                        ("NTFS", self.storage.ntfs_delete_notify),
                        ("ReFS", self.storage.refs_delete_notify),
                    ] {
                        s.put(
                            format!("{fs} policy"),
                            state.map_or("Unknown", |v| {
                                if v { "TRIM allowed" } else { "TRIM disabled" }
                            }),
                        );
                    }
                }
                s.put(
                    "Scope",
                    "Support and policy do not prove a recent TRIM operation.",
                );
            }
            sections.push(s);
            if !overview {
                for d in ordered {
                    sections.push(d.section());
                }
                for d in ordered {
                    if let Some(h) = &d.smart
                        && !h.attributes.is_empty()
                    {
                        let mut attrs = Section::new(format!("{} · ATA attributes", d.device));
                        attrs.put(
                            "Format",
                            "Current / worst / raw. Meanings are vendor-specific.",
                        );
                        for a in &h.attributes {
                            attrs.put(
                                format!("ID {:03} · {:02X}h", a.id, a.id),
                                format!("{:3}  /  {:3}  /  {}", a.current, a.worst, a.raw),
                            );
                        }
                        sections.push(attrs);
                    }
                }
            }
        }
        sections
    }
}

impl Cpu {
    fn sections(&self, sections: &mut Vec<Section>, overview: bool) {
        let mut s = Section::new("Processor");
        s.put("Model", &self.name);
        s.put(
            "Topology",
            self.cores.map_or_else(
                || format!("{} logical processors", self.threads),
                |n| format!("{n} cores · {} threads", self.threads),
            ),
        );
        s.opt("Socket", self.socket.as_ref());
        if overview {
            if let Some(l) = self.caches.iter().max_by_key(|l| l.level) {
                s.bytes(&format!("L{} cache", l.level), Some(l.size_bytes));
            }
        } else {
            s.opt("Packages", self.packages);
            s.put("Architecture", self.architecture);
            s.opt("Vendor ID", self.vendor_id.as_ref());
            s.opt("CPUID", self.signature.as_ref());
            if let (Some(family), Some(model), Some(step)) =
                (self.family, self.model, self.stepping)
            {
                s.put("Family", format!("{family} (0x{family:X})"));
                s.put("Model ID", format!("{model} (0x{model:X})"));
                s.put("Stepping", step);
            }
        }
        s.mhz("Base clock", self.base_mhz);
        s.mhz("Max reported", self.max_mhz);
        s.mhz("Firmware", self.firmware_mhz);
        if let (Some(lo), Some(hi)) = (self.clocks_mhz.iter().min(), self.clocks_mhz.iter().max()) {
            s.put("Clock sample", format!("{lo}–{hi} MHz"));
        }
        sections.push(s);
        if overview {
            return;
        }
        let mut s = Section::new("Cache hierarchy");
        if self.caches.is_empty() {
            s.unavailable("No deterministic CPUID cache data.");
        } else {
            for c in &self.caches {
                s.put(
                    format!("L{} {}", c.level, c.kind),
                    format!(
                        "{} · {}-way · {} B line",
                        binary(c.size_bytes),
                        c.ways,
                        c.line_bytes
                    ),
                );
            }
            s.put("Scope", "Per instance on the sampled logical CPU.");
        }
        sections.push(s);
        let mut s = Section::new("Usable instructions");
        if self.features.is_empty() {
            s.unavailable("No x86 feature data.");
        }
        for (i, chunk) in self.features.chunks(5).enumerate() {
            s.put(
                if i == 0 { "ISA" } else { "" },
                chunk.join("  ").to_uppercase(),
            );
        }
        sections.push(s);
        let mut s = Section::new("Clock snapshot");
        s.opt("Source", self.clock_source);
        for (i, chunk) in self.clocks_mhz.chunks(4).enumerate() {
            s.put(
                format!("#{}–{}", i * 4 + 1, i * 4 + chunk.len()),
                format!(
                    "{} MHz",
                    chunk
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join("  ")
                ),
            );
        }
        if self.clocks_mhz.is_empty() {
            s.unavailable("No clock provider. Firmware values are static.");
        }
        sections.push(s);
    }
}

impl Graphics {
    fn section(&self, i: usize, overview: bool) -> Section {
        let mut s = Section::new(format!("Graphics adapter {}", i + 1));
        s.put("Model", &self.name);
        s.bytes("Dedicated", self.dedicated_bytes);
        s.opt("Memory type", self.memory_type.as_ref());
        s.opt("Link", self.link.as_ref());
        s.opt("Driver", self.driver.as_ref());
        if !overview {
            s.opt("Vendor", self.vendor);
            s.opt("PCI ID", self.pci_id.as_ref());
            s.opt("Subsystem", self.subsystem_id.as_ref());
            s.opt("Revision", self.revision.map(|n| format!("{n:02X}")));
            s.opt("PCI address", self.pci_address.as_ref());
            s.opt("Max link", self.max_link.as_ref());
            s.opt("Driver date", self.driver_date.as_ref());
            s.opt("Video BIOS", self.bios.as_ref());
            s.bytes("Shared limit", self.shared_limit_bytes);
            s.opt(
                "Rated bandwidth",
                self.memory_bandwidth_mb_s
                    .map(|v| format!("{:.1} GB/s", v as f64 / 1000.)),
            );
            s.mhz("Core sample", self.core_clock_mhz);
            s.mhz("VRAM sample", self.memory_clock_mhz);
            if self.driver.is_none() {
                s.unavailable("No unique driver match for this adapter.");
            }
        }
        s
    }
}

impl Memory {
    fn sections(&self, out: &mut Vec<Section>, overview: bool) {
        let mut s = Section::new("System memory");
        s.bytes("Installed", self.installed_bytes);
        s.bytes("OS usable", self.usable_bytes);
        if !self.dimms.is_empty() {
            let slots = self
                .slots
                .map_or_else(String::new, |v| format!(" / {v} slots"));
            s.put("Modules", format!("{}{slots}", self.dimms.len()));
            let mut models = std::collections::BTreeSet::new();
            for d in &self.dimms {
                if let Some(part) = &d.part_number {
                    models.insert(part);
                }
            }
            if models.len() > 1 {
                s.put(
                    "Part numbers",
                    format!("{} distinct part numbers", models.len()),
                );
            }
            let rates: std::collections::BTreeSet<_> = self
                .dimms
                .iter()
                .filter_map(|d| d.configured_mt_s)
                .collect();
            if !rates.is_empty() {
                s.put(
                    "Configured",
                    format!(
                        "{} MT/s",
                        rates
                            .iter()
                            .map(u32::to_string)
                            .collect::<Vec<_>>()
                            .join(" / ")
                    ),
                );
            }
        } else {
            s.unavailable("No per-slot SMBIOS or EDAC data in this session.");
        }
        if !overview || !self.timings.is_empty() {
            s.put("Timings", self.timing_source.unwrap_or(self.timing_status));
        }
        out.push(s);
        if overview {
            return;
        }
        for t in &self.timings {
            let mut s = Section::new(format!("UMC {} · DDR4 timings", t.channel));
            s.put("tCL / tRCDRD", format!("{} / {} cycles", t.cl, t.rcd_rd));
            s.put("tRCDWR / tRP", format!("{} / {} cycles", t.rcd_wr, t.rp));
            s.put("tRAS / tRC", format!("{} / {} cycles", t.ras, t.rc));
            s.put("tREFI", format!("{} cycles", t.refresh_interval));
            s.put("Command rate", format!("{}T", t.command_rate));
            s.put("Gear down", yes(t.gear_down));
            s.put(
                "MCLK ratio",
                format!("{:.2}x", f64::from(t.ratio_thirds) / 3.),
            );
            out.push(s);
        }
        for d in &self.dimms {
            let mut s = Section::new(&d.locator);
            s.bytes("Capacity", d.size_bytes);
            s.opt("Type", d.kind.as_ref());
            s.opt("Manufacturer", d.manufacturer.as_ref());
            s.opt("Part number", d.part_number.as_ref());
            s.opt("Bank", d.bank.as_ref());
            s.opt("Configured", d.configured_mt_s.map(|n| format!("{n} MT/s")));
            s.opt(
                "Reported rate",
                d.reported_mt_s.map(|n| format!("{n} MT/s")),
            );
            s.opt(
                "Firmware V",
                d.configured_mv
                    .map(|n| format!("{:.3} V", n as f32 / 1000.)),
            );
            s.opt("Ranks", d.ranks);
            if let Some((data, total)) = d.data_bits.zip(d.total_bits) {
                s.put("Data / total", format!("{data} / {total} bits"));
            }
            out.push(s);
        }
    }
}

impl Drive {
    fn section(&self) -> Section {
        let mut s = Section::new(format!(
            "{} · {}",
            self.device,
            self.model.as_deref().unwrap_or("Storage device")
        ));
        s.opt("Interface", self.bus.as_ref());
        s.opt("Media", self.media);
        s.bytes("Capacity", self.size_bytes);
        s.opt("Firmware", self.firmware.as_ref());
        s.opt("OS health", self.os_health);
        s.put("TRIM support", self.trim_supported.map_or("Unknown", yes));
        s.bytes("Discard limit", self.discard_limit_bytes);
        let Some(h) = &self.smart else {
            s.put("SMART", self.smart_status);
            return s;
        };
        s.put("SMART", h.source);
        s.opt("Failure predicted", h.failure_predicted.map(yes));
        s.opt(
            "Warning flags",
            h.critical_warning.map(|v| format!("0x{v:02X}")),
        );
        s.opt("Temperature", h.temperature_c.map(|v| format!("{v} °C")));
        s.opt("Wear estimate", h.used_pct.map(|v| format!("{v}% used")));
        s.opt("Spare", h.spare_pct.map(|v| format!("{v}%")));
        s.opt(
            "Spare threshold",
            h.spare_threshold_pct.map(|v| format!("{v}%")),
        );
        s.opt("Power-on hours", h.power_on_hours);
        s.opt("Power cycles", h.power_cycles);
        s.opt("Unsafe stops", h.unsafe_shutdowns);
        s.opt("Media errors", h.media_errors);
        s.opt("Logged errors", h.error_log_entries);
        s.bytes("Host reads", h.data_read_bytes);
        s.bytes("Host writes", h.data_written_bytes);
        if !h.attributes.is_empty() {
            s.put("ATA attributes", h.attributes.len());
        }
        s
    }
}
