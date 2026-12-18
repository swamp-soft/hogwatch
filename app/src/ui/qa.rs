//! QA capture: `hogwatch --qa-shot out.png [--qa-size 1240x820] [--qa-pos X,Y]` opens the window without
//! activating it, waits for real samples, expands the busiest groups, selects the top alert, captures exactly
//! what egui rendered (`ViewportCommand::Screenshot`), writes a PNG and exits.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, ColorImage};

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            j += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomPanel {
    Fans,
    Controls,
    Processes,
}

#[derive(Debug)]
pub struct Qa {
    pub panel: Option<RoomPanel>,
    pub path: PathBuf,
    /// Sampler frames to wait before capturing (`--qa-hold`), for steady-state measurements.
    pub hold_frames: u32,
    pub frames_seen: u32,
    pub last_frame: usize,
    pub prepared: bool,
    pub requested: bool,
    /// Filled once the picture is written, or fails to be.
    result: Arc<Mutex<Option<std::io::Result<()>>>>,
}

impl Qa {
    pub fn new(path: PathBuf, hold_frames: u32) -> Self {
        Self {
            panel: None,
            path,
            hold_frames,
            frames_seen: 0,
            last_frame: 0,
            prepared: false,
            requested: false,
            result: Arc::default(),
        }
    }

    /// Writes the picture when the window hands it over.
    pub fn screenshot(&self) -> egui::ScreenshotCallback {
        let (path, result) = (self.path.clone(), self.result.clone());
        egui::ScreenshotCallback::new(move |image| {
            let written = write_png(&path, &image);
            *result.lock().unwrap_or_else(|e| e.into_inner()) = Some(written);
        })
    }

    pub fn take_result(&self) -> Option<std::io::Result<()>> {
        self.result.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

/// Minimal PNG writer: RGBA8, zlib "stored" blocks (no compression), no dependencies.
pub fn write_png(path: &std::path::Path, img: &ColorImage) -> std::io::Result<()> {
    let [w, h] = img.resolution();
    let mut raw = Vec::with_capacity(h * (w * 4 + 1));
    for y in 0..h {
        raw.push(0u8);
        for px in &img.pixels()[y * w..(y + 1) * w] {
            raw.extend_from_slice(&px.to_srgba_unmultiplied());
        }
    }
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65_535).peekable();
    while let Some(c) = chunks.next() {
        z.push(u8::from(chunks.peek().is_none()));
        let len = c.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(c);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);

    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    f.write_all(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])?;
    for (kind, data) in [(b"IHDR", &ihdr[..]), (b"IDAT", &z[..]), (b"IEND", &[][..])] {
        f.write_all(&(data.len() as u32).to_be_bytes())?;
        f.write_all(kind)?;
        f.write_all(data)?;
        let crc = crc32_update(crc32_update(!0u32, kind), data);
        f.write_all(&(!crc).to_be_bytes())?;
    }
    f.flush()
}

fn adler32(d: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in d.chunks(5552) {
        for &x in chunk {
            a += x as u32;
            b += a;
        }
        a %= 65_521;
        b %= 65_521;
    }
    (b << 16) | a
}

fn crc32_update(mut c: u32, d: &[u8]) -> u32 {
    for &x in d {
        c = CRC32_TABLE[((c ^ x as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_match_known_vectors() {
        assert_eq!(!crc32_update(!0u32, b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn writes_a_structurally_valid_png() {
        let img = ColorImage::new([3, 2], vec![egui::Color32::from_rgb(10, 20, 30); 6]);
        let dir = std::env::temp_dir().join(format!("hogwatch-png-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.png");
        write_png(&p, &img).unwrap();
        let bytes = std::fs::read(&p).unwrap();
        assert_eq!(
            &bytes[..8],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        );
        assert_eq!(&bytes[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 3);
        assert!(bytes.ends_with(&[0xAE, 0x42, 0x60, 0x82]), "IEND crc");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
