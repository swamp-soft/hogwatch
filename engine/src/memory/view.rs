//! What the Memory page and the Paging tile show, built once from a [`Snapshot`] so the window app
//! and the terminal UI describe the same numbers in the same words. Pure: no OS calls.

use super::{CACHE_LABELS, Detail, KERNEL_LABELS, Snapshot, fmt_per_sec, fmt_rate, series, sum};
use crate::fmt::bytes;

/// Rate charts never scale below this many bytes per second, so an idle machine draws a flat
/// line instead of magnifying noise.
pub const RATE_FLOOR: f32 = 1e6;

/// Which palette colour a section takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Physical memory, cache, kernel memory and commit.
    Memory,
    /// Pagefile or swap traffic.
    Paging,
    /// A graphics adapter.
    Gpu,
}

/// One history line of a section chart.
#[derive(Debug, Clone, PartialEq)]
pub struct Chart {
    /// What the line shows, for a legend.
    pub label: &'static str,
    /// The [`series`] name to look up with [`Snapshot::series`].
    pub series: String,
    /// The value drawn at the top of the chart.
    pub max: f32,
    /// Drawn in the secondary colour (the second line of a pair).
    pub secondary: bool,
}

/// One section of the Memory page.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    /// Palette colour.
    pub kind: Kind,
    /// Heading, such as `RAM` or an adapter name.
    pub title: String,
    /// Headline value.
    pub value: String,
    /// One line under the headline.
    pub detail: String,
    /// Fill for a meter, 0 to 1.
    pub meter: Option<f32>,
    /// History lines, drawn together.
    pub charts: Vec<Chart>,
    /// Label and value pairs.
    pub rows: Vec<(String, String)>,
    /// A caveat about what this platform counts.
    pub note: Option<&'static str>,
}

/// What the Paging tile shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PagingTile {
    /// Reads plus writes, such as `12.3 MB/s`, or `n/a` before the second sample.
    pub value: String,
    /// Direction, operations and hard faults.
    pub detail: String,
    /// The current rate against the recent peak, 0 to 1.
    pub level: f32,
    /// Reads plus writes per sample, scaled 0 to 1 against the recent peak.
    pub history: Vec<f32>,
}

const COMPRESSED_LABEL: &str = if crate::WINDOWS {
    "Compression store"
} else if cfg!(target_os = "macos") {
    "Compressor"
} else {
    "Zswap pool"
};

const SWAP_TITLE: &str = if crate::WINDOWS { "Pagefiles" } else { "Swap" };

const PAGING_NOTE: &str = if crate::WINDOWS {
    "Counts memory-mapped files as well as pagefiles."
} else if cfg!(target_os = "macos") {
    "macOS swaps compressed pages. File page-ins count as hard faults."
} else {
    "Linux counts swapped pages, not I/O operations."
};

const NO_COMMIT: &str = if cfg!(target_os = "macos") {
    "macOS has no commit limit: it compresses and swaps on demand."
} else {
    "The OS did not report a commit charge."
};

/// `part` as a share of `whole`, 0 to 1.
fn share(part: u64, whole: u64) -> Option<f32> {
    (whole > 0).then(|| (part as f64 / whole as f64).clamp(0., 1.) as f32)
}

/// The peak of `data`, at least `floor`.
fn peak(data: &[f32], floor: f32) -> f32 {
    data.iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(floor, f32::max)
}

/// A scale for a size series: its peak with some headroom, so a steady value sits below the top.
fn size_scale(s: &Snapshot, name: &str) -> f32 {
    peak(s.series(name), 1.) * 1.15
}

fn rate_or(v: Option<f64>, missing: &str) -> String {
    v.map_or_else(|| missing.to_owned(), fmt_rate)
}

/// `"12.3 MB/s · 40 ops/s"`, either part optional.
fn traffic(bytes_per_sec: Option<f64>, ops: Option<f64>) -> Option<String> {
    match (bytes_per_sec, ops) {
        (None, None) => None,
        (Some(b), None) => Some(fmt_rate(b)),
        (None, Some(o)) => Some(fmt_per_sec(o, "ops")),
        (Some(b), Some(o)) => Some(format!("{} · {}", fmt_rate(b), fmt_per_sec(o, "ops"))),
    }
}

fn push(rows: &mut Vec<(String, String)>, label: &str, value: Option<String>) {
    if let Some(v) = value {
        rows.push((label.to_owned(), v));
    }
}

fn parts(
    map: &std::collections::BTreeMap<&'static str, u64>,
    labels: &[(&str, &str)],
    skip: &str,
) -> Vec<(String, String)> {
    labels
        .iter()
        .filter(|(k, _)| *k != skip)
        .filter_map(|(k, name)| Some(((*name).to_owned(), bytes(*map.get(k)?))))
        .collect()
}

fn ram(s: &Snapshot) -> Section {
    let d = &s.detail;
    let mut rows = vec![
        ("In use".to_owned(), bytes(d.ram.used)),
        ("Available".to_owned(), bytes(d.ram.available)),
        ("Installed".to_owned(), bytes(d.ram.total)),
    ];
    push(&mut rows, COMPRESSED_LABEL, d.compressed.map(bytes));
    Section {
        kind: Kind::Memory,
        title: "RAM".into(),
        value: bytes(d.ram.used),
        detail: format!(
            "of {} · {} available",
            bytes(d.ram.total),
            bytes(d.ram.available)
        ),
        meter: share(d.ram.used, d.ram.total),
        charts: vec![Chart {
            label: "In use",
            series: series::RAM_USED.into(),
            max: d.ram.total as f32,
            secondary: false,
        }],
        rows,
        note: None,
    }
}

fn cache(s: &Snapshot) -> Section {
    let d = &s.detail;
    let r = &d.rates;
    let mut rows = parts(&d.cache, CACHE_LABELS, "cached");
    push(
        &mut rows,
        "Cache faults",
        r.cache_faults.map(|v| fmt_per_sec(v, "faults")),
    );
    push(
        &mut rows,
        "Hit ratio",
        r.cache_hit_ratio.map(|v| format!("{:.0}%", v * 100.)),
    );
    push(
        &mut rows,
        "Read into cache",
        r.cache_fill_bytes.map(fmt_rate),
    );
    push(&mut rows, "Written back", r.writeback_bytes.map(fmt_rate));
    push(&mut rows, "Dirtied", r.dirtied_bytes.map(fmt_rate));
    push(
        &mut rows,
        "File reads",
        traffic(r.file_read_bytes, r.file_read_ops),
    );
    push(
        &mut rows,
        "File writes",
        traffic(r.file_write_bytes, r.file_write_ops),
    );
    let detail = match (r.cache_fill_bytes, r.writeback_bytes, r.file_read_bytes) {
        (Some(fill), Some(back), _) => {
            format!(
                "{} read in · {} written back",
                fmt_rate(fill),
                fmt_rate(back)
            )
        }
        (_, Some(back), Some(read)) => {
            format!(
                "{} file reads · {} written back",
                fmt_rate(read),
                fmt_rate(back)
            )
        }
        _ => format!("of {} RAM", bytes(d.ram.total)),
    };
    Section {
        kind: Kind::Memory,
        title: "File cache".into(),
        value: d.cached().map_or_else(|| "n/a".into(), bytes),
        detail,
        meter: d.cached().and_then(|c| share(c, d.ram.total)),
        charts: vec![Chart {
            label: "Cached",
            series: series::CACHED.into(),
            max: d.ram.total as f32,
            secondary: false,
        }],
        rows,
        note: None,
    }
}

fn kernel(s: &Snapshot) -> Section {
    let d = &s.detail;
    let total = d.kernel_total();
    Section {
        kind: Kind::Memory,
        title: "Kernel".into(),
        value: total.map_or_else(|| "n/a".into(), bytes),
        detail: total.map_or_else(
            || "The OS did not report kernel memory.".into(),
            |t| format!("{:.1}% of RAM", share(t, d.ram.total).unwrap_or(0.) * 100.),
        ),
        meter: None,
        charts: vec![Chart {
            label: "Kernel",
            series: series::KERNEL.into(),
            max: size_scale(s, series::KERNEL),
            secondary: false,
        }],
        rows: parts(&d.kernel, KERNEL_LABELS, "total"),
        note: None,
    }
}

fn commit(s: &Snapshot) -> Section {
    let d = &s.detail;
    let Some(c) = d.commit else {
        return Section {
            kind: Kind::Memory,
            title: "Commit".into(),
            value: "n/a".into(),
            detail: String::new(),
            meter: None,
            charts: Vec::new(),
            rows: Vec::new(),
            note: Some(NO_COMMIT),
        };
    };
    Section {
        kind: Kind::Memory,
        title: "Commit".into(),
        value: bytes(c.used),
        // Unclamped: Linux can commit past its limit when overcommit is allowed.
        detail: format!(
            "of {} limit · {:.0}%",
            bytes(c.limit),
            c.used as f64 / c.limit.max(1) as f64 * 100.
        ),
        meter: share(c.used, c.limit),
        charts: vec![Chart {
            label: "Committed",
            series: series::COMMIT.into(),
            max: c.limit as f32,
            secondary: false,
        }],
        rows: vec![
            ("Committed".into(), bytes(c.used)),
            ("Limit".into(), bytes(c.limit)),
            ("Headroom".into(), bytes(c.limit.saturating_sub(c.used))),
        ],
        note: None,
    }
}

fn paging(s: &Snapshot) -> Section {
    let d = &s.detail;
    let r = &d.rates;
    let max = peak(s.series(series::PAGE_IN), RATE_FLOOR)
        .max(peak(s.series(series::PAGE_OUT), RATE_FLOOR));
    let mut rows = Vec::new();
    push(&mut rows, "Reads", traffic(r.page_in_bytes, r.page_in_ops));
    push(
        &mut rows,
        "Writes",
        traffic(r.page_out_bytes, r.page_out_ops),
    );
    push(
        &mut rows,
        "Hard faults",
        r.hard_faults.map(|v| fmt_per_sec(v, "faults")),
    );
    push(
        &mut rows,
        "All faults",
        r.faults.map(|v| fmt_per_sec(v, "faults")),
    );
    push(
        &mut rows,
        "Compressions",
        r.compressions.map(|v| fmt_per_sec(v, "pages")),
    );
    push(
        &mut rows,
        "Decompressions",
        r.decompressions.map(|v| fmt_per_sec(v, "pages")),
    );
    for area in &d.swap {
        let mut value = format!("{} of {}", bytes(area.used), bytes(area.size));
        if let Some(p) = area.peak {
            value.push_str(&format!(" · peak {}", bytes(p)));
        }
        rows.push((area.label.clone(), value));
    }
    let totals = d.swap_totals();
    Section {
        kind: Kind::Paging,
        title: SWAP_TITLE.into(),
        value: rate_or(d.paging_bytes(), "n/a"),
        detail: totals.map_or_else(
            || format!("No {} configured", SWAP_TITLE.to_lowercase()),
            |(size, used)| format!("{} of {} in use", bytes(used), bytes(size)),
        ),
        meter: totals.and_then(|(size, used)| share(used, size)),
        charts: vec![
            Chart {
                label: "Reads",
                series: series::PAGE_IN.into(),
                max,
                secondary: false,
            },
            Chart {
                label: "Writes",
                series: series::PAGE_OUT.into(),
                max,
                secondary: true,
            },
        ],
        rows,
        note: Some(PAGING_NOTE),
    }
}

fn gpus(s: &Snapshot) -> impl Iterator<Item = Section> + '_ {
    s.detail.gpus.iter().enumerate().map(|(i, g)| {
        let pair = |used: Option<u64>, total: Option<u64>| match (used, total) {
            (Some(u), Some(t)) => Some(format!("{} of {}", bytes(u), bytes(t))),
            (Some(u), None) => Some(bytes(u)),
            (None, Some(t)) => Some(format!("{} total", bytes(t))),
            (None, None) => None,
        };
        let mut rows = Vec::new();
        push(
            &mut rows,
            "Dedicated",
            pair(g.dedicated_used, g.dedicated_total),
        );
        push(&mut rows, "Shared", pair(g.shared_used, g.shared_total));
        let (used, total, kind) = match (g.dedicated_used, g.shared_used) {
            (Some(u), _) => (Some(u), g.dedicated_total, "dedicated"),
            (None, Some(u)) => (Some(u), g.shared_total, "shared"),
            (None, None) => (None, None, "dedicated"),
        };
        let scale = |name: &str, total: Option<u64>| {
            total.map_or_else(|| size_scale(s, name), |t| t as f32)
        };
        let dedicated = series::gpu_dedicated(i);
        let shared = series::gpu_shared(i);
        Section {
            kind: Kind::Gpu,
            title: g.name.clone(),
            value: used.map_or_else(|| "n/a".into(), bytes),
            detail: total.map_or_else(
                || format!("{kind} memory in use"),
                |t| format!("of {} {kind}", bytes(t)),
            ),
            meter: used.zip(total).and_then(|(u, t)| share(u, t)),
            charts: vec![
                Chart {
                    label: "Dedicated",
                    max: scale(&dedicated, g.dedicated_total),
                    series: dedicated,
                    secondary: false,
                },
                Chart {
                    label: "Shared",
                    max: scale(&shared, g.shared_total),
                    series: shared,
                    secondary: true,
                },
            ],
            rows,
            note: None,
        }
    })
}

/// Every section of the Memory page, in display order.
pub fn sections(s: &Snapshot) -> Vec<Section> {
    let mut out = vec![ram(s), cache(s), kernel(s), commit(s), paging(s)];
    out.extend(gpus(s));
    out
}

/// The Paging tile.
pub fn paging_tile(s: &Snapshot) -> PagingTile {
    let d: &Detail = &s.detail;
    let r = &d.rates;
    let mut parts = Vec::new();
    if let Some(v) = r.page_in_bytes {
        parts.push(format!("in {}", fmt_rate(v)));
    }
    if let Some(v) = r.page_out_bytes {
        parts.push(format!("out {}", fmt_rate(v)));
    }
    if let Some(v) = r.hard_faults {
        parts.push(fmt_per_sec(v, "hard faults"));
    }
    if let Some(ops) = sum(r.page_in_ops, r.page_out_ops) {
        parts.push(fmt_per_sec(ops, "ops"));
    }
    let (reads, writes) = (s.series(series::PAGE_IN), s.series(series::PAGE_OUT));
    let n = reads.len().max(writes.len());
    // Align both series at their newest point; one may have started later.
    let at = |data: &[f32], i: usize| {
        data.len()
            .checked_sub(n - i)
            .and_then(|j| data.get(j))
            .copied()
            .unwrap_or(0.)
    };
    let total: Vec<f32> = (0..n).map(|i| at(reads, i) + at(writes, i)).collect();
    let top = peak(&total, RATE_FLOOR);
    let now = d.paging_bytes().unwrap_or(0.) as f32;
    PagingTile {
        value: rate_or(d.paging_bytes(), "n/a"),
        detail: if parts.is_empty() {
            "Waiting for a second sample".into()
        } else {
            parts.join(" · ")
        },
        level: (now / top).clamp(0., 1.),
        history: total.iter().map(|v| (v / top).clamp(0., 1.)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::{Commit, GpuMemory, Ram, Rates, Swap};
    use super::*;

    fn snapshot() -> Snapshot {
        let detail = Detail {
            ram: Ram {
                total: 32 << 30,
                available: 20 << 30,
                used: 12 << 30,
            },
            cache: [
                ("cached", 6 << 30),
                ("standby", 5 << 30),
                ("modified", 1 << 30),
            ]
            .into(),
            compressed: Some(1 << 29),
            kernel: [("paged_pool", 1 << 30), ("nonpaged_pool", 1 << 29)].into(),
            commit: Some(Commit {
                used: 20 << 30,
                limit: 40 << 30,
            }),
            swap: vec![Swap {
                label: "C:".into(),
                size: 8 << 30,
                used: 1 << 30,
                peak: Some(2 << 30),
            }],
            gpus: vec![GpuMemory {
                name: "Adapter".into(),
                dedicated_used: Some(4 << 30),
                dedicated_total: Some(16 << 30),
                shared_used: Some(1 << 28),
                shared_total: Some(16 << 30),
            }],
            rates: Rates {
                page_in_bytes: Some(3e6),
                page_out_bytes: Some(1e6),
                page_in_ops: Some(30.),
                page_out_ops: Some(10.),
                hard_faults: Some(30.),
                ..Rates::default()
            },
        };
        Snapshot {
            detail,
            history: [
                (
                    series::PAGE_IN.to_owned(),
                    Arc::from([1e6f32, 3e6].as_slice()),
                ),
                (series::PAGE_OUT.to_owned(), Arc::from([1e6f32].as_slice())),
            ]
            .into(),
        }
    }

    #[test]
    fn sections_cover_every_area_in_order() {
        let s = sections(&snapshot());
        let titles: Vec<_> = s.iter().map(|x| x.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "RAM",
                "File cache",
                "Kernel",
                "Commit",
                SWAP_TITLE,
                "Adapter"
            ]
        );
        assert_eq!(s[0].meter, Some(12. / 32.));
        assert!(s[1].rows.iter().any(|(l, _)| l == "Standby"));
        assert!(
            !s[1].rows.iter().any(|(l, _)| l == "Cached"),
            "headline only"
        );
        assert_eq!(s[2].value, "1.50 GB");
        assert_eq!(s[3].meter, Some(0.5));
        assert_eq!(s[4].value, "4.00 MB/s");
        assert!(
            s[4].rows
                .iter()
                .any(|(l, v)| l == "C:" && v.contains("peak"))
        );
        assert_eq!(s[5].meter, Some(0.25));
        assert_eq!(s[5].charts[0].series, series::gpu_dedicated(0));
    }

    #[test]
    fn overcommit_reads_past_one_hundred_percent_with_a_full_meter() {
        let mut s = snapshot();
        s.detail.commit = Some(Commit {
            used: 60 << 30,
            limit: 40 << 30,
        });
        let commit = &sections(&s)[3];
        assert!(commit.detail.ends_with("150%"), "{}", commit.detail);
        assert_eq!(commit.meter, Some(1.0));
        assert!(
            commit
                .rows
                .iter()
                .any(|(l, v)| l == "Headroom" && v == "0 MB")
        );
    }

    #[test]
    fn missing_data_reads_as_unavailable_not_zero() {
        let s = Snapshot::default();
        let all = sections(&s);
        assert_eq!(all.len(), 5, "no adapters, no GPU sections");
        assert_eq!(all[1].value, "n/a");
        assert_eq!(all[2].value, "n/a");
        assert_eq!(all[3].note, Some(NO_COMMIT));
        assert_eq!(all[4].value, "n/a");
        assert!(all[4].detail.starts_with("No "));
        let tile = paging_tile(&s);
        assert_eq!(tile.value, "n/a");
        assert!(tile.history.is_empty() && tile.level == 0.);
    }

    #[test]
    fn paging_tile_sums_directions_and_scales_to_the_peak() {
        let tile = paging_tile(&snapshot());
        assert_eq!(tile.value, "4.00 MB/s");
        assert_eq!(
            tile.detail,
            "in 3.00 MB/s · out 1.00 MB/s · 30 hard faults/s · 40 ops/s"
        );
        // Reads [1, 3] MB/s and writes [1] MB/s align at the newest point: totals [1, 4].
        assert_eq!(tile.history, [0.25, 1.0]);
        assert_eq!(tile.level, 1.0);
    }
}
