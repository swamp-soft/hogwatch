//! On-demand JSON for desktop placement and display-state monitoring.
//! Never open a UI, select a display mode or probe the process table here.
use crate::clock::{Instant, SystemTime, UNIX_EPOCH};
use std::io::{self, Write};
use std::time::Duration;

use super::{Destination, Inventory, Position, SCHEMA};
use crate::dashboard::Layout;
use crate::settings::{Settings, is_valid_interval};

const HELP: &str = "\
  --displays                 Print display state and default window placements as JSON
    --monitor <TARGET>       Preview auto, primary, secondary, largest or a display number
    --placement <POSITION>   Preview center, fill, left, right, top, bottom or fullscreen
    --jsonl <N>              Read N snapshots (1..86400)
    --interval <SECONDS>     0.5, 1, 2 or 5 seconds (default 1)
Missing fields are null. No window is created and no setting is changed.
";

#[derive(Debug, Default)]
struct Options {
    samples: Option<usize>,
    interval: Option<f32>,
    monitor: Option<Destination>,
    position: Option<Position>,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut args = args.iter();
        let mut used = false;
        let mut o = Self::default();
        while let Some(key) = args.next() {
            let invalid = || format!("invalid value for {key}. See --displays --help");
            let mut value = || args.next().map(String::as_str).ok_or_else(invalid);
            match key.as_str() {
                "--displays" | "--monitors" if !used => used = true,
                "--jsonl" if o.samples.is_none() => {
                    o.samples = Some(
                        value()?
                            .parse()
                            .ok()
                            .filter(|n| (1..=86400).contains(n))
                            .ok_or_else(invalid)?,
                    )
                }
                "--interval" if o.interval.is_none() => {
                    o.interval = Some(
                        value()?
                            .parse()
                            .ok()
                            .filter(|v| is_valid_interval(*v))
                            .ok_or_else(invalid)?,
                    )
                }
                "--monitor" if o.monitor.is_none() => {
                    o.monitor = Some(Destination::parse(value()?).ok_or_else(invalid)?)
                }
                "--placement" if o.position.is_none() => {
                    o.position = Some(Position::parse(value()?).ok_or_else(invalid)?)
                }
                _ => {
                    return Err(format!(
                        "unexpected or repeated option {key}. See --displays --help"
                    ));
                }
            }
        }
        Ok(o)
    }

    fn stream(self, out: &mut dyn Write) -> io::Result<()> {
        let mut prefs = Layout::load().displays;
        let settings = Settings::load();
        let size = [settings.width, settings.height];
        for rule in [&mut prefs.room, &mut prefs.dashboard] {
            if let Some(target) = &self.monitor {
                rule.monitor = target.clone();
            }
            if let Some(pos) = self.position {
                rule.position = pos;
            }
        }
        let n = self.samples.unwrap_or(1);
        let interval = Duration::from_secs_f32(self.interval.unwrap_or(1.));
        for seq in 1..=n {
            let start = Instant::now();
            let snapshot = prefs.effective(Inventory::probe());
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let report = serde_json::json!({
                "schema":SCHEMA,"seq":seq,"ts_unix_ms":ts,
                "backend":snapshot.backend,"note":snapshot.note,"displays":snapshot.displays,
                "placement":{
                    "dashboard":snapshot.plan(&prefs.dashboard,false,size),
                    "room":snapshot.plan(&prefs.room,true,size)
                }
            });
            serde_json::to_writer(&mut *out, &report)?;
            writeln!(out)?;
            out.flush()?;
            if seq < n {
                std::thread::sleep(interval.saturating_sub(start.elapsed()));
            }
        }
        Ok(())
    }
}

pub fn run(args: &[String]) -> u8 {
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) {
        return crate::cli::output(|w| w.write_all(HELP.as_bytes()));
    }
    match Options::parse(args) {
        Ok(opts) => crate::cli::output(|out| opts.stream(out)),
        Err(e) => {
            let _ = writeln!(io::stderr().lock(), "error: {e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn display_queries_are_bounded_and_do_not_combine_with_other_modes() {
        let parse =
            |s: &str| Options::parse(&s.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
        for bad in [
            "--jsonl 0",
            "--jsonl 86401",
            "--interval NaN",
            "--agents",
            "--sensors",
            "--room",
            "--monitor 0",
            "--monitor none",
            "--placement",
            "--placement floating",
            "--jsonl 3 --jsonl 3",
            "--displays --monitors",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let options =
            parse("--displays --monitor 2 --placement right --jsonl 4 --interval 0.5").unwrap();
        assert_eq!(options.samples, Some(4));
        assert_eq!(options.position, Some(Position::Right));
        assert_eq!(options.monitor, Destination::parse("2"));
    }
}
