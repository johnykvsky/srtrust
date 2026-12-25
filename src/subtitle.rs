//! `.srt` parsing, retiming and frame rate detection.

use crate::atomic_file;
use crate::encoding::{self, Encoding};
use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static TIMING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(\s*)([0-9]{1,5}):([0-9]{1,2}):([0-9]{1,2})[,.]([0-9]{3})\s*-->\s*([0-9]{1,5}):([0-9]{1,2}):([0-9]{1,2})[,.]([0-9]{3})(|[^0-9].*)$",
    )
    .unwrap()
});

/// Looks like a timing line, whether or not it can be read.
static ALMOST_TIMING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*-?[0-9]+:[0-9].*[0-9]\s*-+>").unwrap());

/// Real subtitle files are far smaller. Anything larger is a video or something else.
const MAX_BYTES: u64 = 50 * 1024 * 1024;

pub const FPS_PRESETS: [(f64, &str); 5] = [
    (24000.0 / 1001.0, "23.976"),
    (24.0, "24.0"),
    (25.0, "25.0"),
    (30000.0 / 1001.0, "29.97"),
    (30.0, "30.0"),
];
pub const MIN_FPS: f64 = 1.0;
pub const MAX_FPS: f64 = 99.999;
pub const MAX_SHIFT_SECONDS: f64 = 360_000.0;

pub struct Cue {
    pub id: String,
    pub start: i64,
    pub end: i64,
    /// First lines of the text joined together, for previews.
    pub text: String,
    line: usize,
    valid_clock: bool,
    indent: String,
    trailing: String,
}

pub struct Subtitle {
    pub path: PathBuf,
    pub encoding: Encoding,
    pub cues: Vec<Cue>,
    raw: Vec<u8>,
    /// Lines including their line endings.
    lines: Vec<String>,
    /// The first line that looks like a timing line but can't be read.
    unreadable: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edit {
    pub shift_ms: Option<i64>,
    /// Source and target frame rate.
    pub fps: Option<(f64, f64)>,
    pub utf8: bool,
}

impl Edit {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn scale(&self, ms: i64) -> i64 {
        match self.fps {
            Some((from, to)) => (ms as f64 * (from / to)).round_ties_even() as i64,
            None => ms,
        }
    }

    pub fn retime(&self, ms: i64) -> i64 {
        self.scale(ms) + self.shift_ms.unwrap_or(0)
    }

    pub fn default_output(&self, input: &Path) -> PathBuf {
        let mut parts = Vec::new();
        if let Some((from, to)) = self.fps {
            parts.push(format!("fps{from}to{to}"));
        }
        if let Some(ms) = self.shift_ms {
            let sign = if ms < 0 { "min" } else { "plus" };
            parts.push(format!("{sign}{}s", ms.abs() as f64 / 1000.0));
        }
        if parts.is_empty() {
            parts.push(if self.utf8 { "utf8" } else { "fixed" }.to_string());
        }
        crate::with_suffix(input, &parts.join("_"), "srt")
    }

    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some((from, to)) = self.fps {
            parts.push(format!("converted from {from} to {to} FPS"));
        }
        if let Some(ms) = self.shift_ms {
            parts.push(format!("shifted by {:+}s", ms as f64 / 1000.0));
        }
        if self.utf8 {
            parts.push("saved as UTF-8".to_string());
        }
        parts.join(", ")
    }
}

impl Subtitle {
    pub fn load(path: &Path) -> Result<Self, String> {
        let shown = path.display();
        if path.is_dir() {
            return Err(format!("'{shown}' is a directory, not a file."));
        }
        let cannot_read = |e| format!("Cannot read '{shown}': {e}");
        let about = fs::metadata(path).map_err(cannot_read)?;
        if !about.is_file() {
            return Err(format!("'{shown}' is not a file.")); // reading it might never end
        }
        if about.len() > MAX_BYTES {
            return Err(format!("'{shown}' is too large for a subtitle file."));
        }
        let raw = fs::read(path).map_err(cannot_read)?;
        if raw.is_empty() {
            return Err(format!("Input file '{shown}' is empty."));
        }
        let (encoding, text) = encoding::detect(&raw).map_err(|e| format!("'{shown}': {e}"))?;
        if text.starts_with("WEBVTT") {
            return Err(format!("'{shown}' is a WebVTT file, not .srt."));
        }
        let mut sub = Self {
            path: path.to_path_buf(),
            encoding,
            cues: Vec::new(),
            raw,
            lines: Vec::new(),
            unreadable: None,
        };
        sub.parse(&text);
        if sub.cues.is_empty() {
            return Err(format!("No valid .srt timestamps found in '{shown}'."));
        }
        Ok(sub)
    }

    /// Override the detected encoding.
    pub fn set_encoding(&mut self, encoding: Encoding) -> Result<(), String> {
        let text = encoding
            .decode(&self.raw)
            .ok_or_else(|| format!("The file is not valid {}.", encoding.label()))?;
        self.encoding = encoding;
        self.parse(&text);
        Ok(())
    }

    fn parse(&mut self, text: &str) {
        self.lines = split_lines(text);
        self.cues.clear();
        self.unreadable = None;
        for (i, line) in self.lines.iter().enumerate() {
            let Some(c) = TIMING.captures(line.trim_end_matches(['\r', '\n'])) else {
                if self.unreadable.is_none() && ALMOST_TIMING.is_match(line) {
                    self.unreadable = Some(i);
                }
                continue;
            };
            let n = |g: usize| c[g].parse::<i64>().unwrap_or(0);
            let ms = |g: usize| n(g) * 3_600_000 + n(g + 1) * 60_000 + n(g + 2) * 1000 + n(g + 3);
            let id = i.checked_sub(1).map_or("", |p| self.lines[p].trim());
            let is_id = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
            let text: Vec<&str> = self.lines[i + 1..]
                .iter()
                .map(|l| l.trim())
                .take_while(|l| !l.is_empty())
                .take(4)
                .collect();
            self.cues.push(Cue {
                id: if is_id { id.to_string() } else { "?".to_string() },
                start: ms(2),
                end: ms(6),
                text: text.join(" / "),
                line: i,
                valid_clock: [3, 4, 7, 8].iter().all(|&g| n(g) < 60),
                indent: c[1].to_string(),
                trailing: c[10].to_string(),
            });
        }
    }

    /// Check that the edit gives valid timings.
    pub fn check(&self, edit: &Edit) -> Result<(), String> {
        // It would keep its old time while all others move.
        if let Some(i) = self.unreadable
            && (edit.shift_ms.is_some() || edit.fps.is_some())
        {
            return Err(format!(
                "Cannot read the time on line {}: '{}'. Correct it first, e.g. 00:01:02,500 --> 00:01:04,000.",
                i + 1,
                self.lines[i].trim().chars().take(60).collect::<String>()
            ));
        }
        for cue in &self.cues {
            let line = cue.line + 1;
            if !cue.valid_clock {
                return Err(format!(
                    "Malformed timestamp on line {line}: minutes and seconds must be 00-59."
                ));
            }
            if cue.end < cue.start {
                return Err(format!(
                    "Invalid timestamp range on line {line}: end time is earlier than start time."
                ));
            }
        }
        let early: Vec<&Cue> = self.cues.iter().filter(|c| edit.retime(c.start) < 0).collect();
        if early.is_empty() {
            return Ok(());
        }
        let first = self.cues.iter().map(|c| edit.scale(c.start)).min().unwrap_or(0);
        Err(format!(
            "{} subtitle{} would start before 00:00:00,000 (first: #{} at {}). The largest safe backward shift is -{}s.",
            early.len(),
            if early.len() == 1 { "" } else { "s" },
            early[0].id,
            format_ms(early[0].start),
            first as f64 / 1000.0,
        ))
    }

    pub fn save(&self, edit: &Edit, output: &Path, overwrite: bool) -> Result<(), String> {
        self.check(edit)?;
        crate::check_output(&self.path, output, overwrite)?;
        let mut lines = self.lines.clone();
        for cue in &self.cues {
            let old = &self.lines[cue.line];
            let ending = &old[old.trim_end_matches(['\r', '\n']).len()..];
            lines[cue.line] = format!(
                "{}{} --> {}{}{ending}",
                cue.indent,
                format_ms(edit.retime(cue.start)),
                format_ms(edit.retime(cue.end)),
                cue.trailing
            );
        }
        let encoding = if edit.utf8 { Encoding::Utf8 } else { self.encoding };
        atomic_file::write(output, &encoding.encode(&lines.concat()))
            .map_err(|e| format!("Cannot write '{}': {e}", output.display()))
    }

    pub fn detect_fps(&self) -> FpsGuess {
        let times: Vec<i64> = self.cues.iter().flat_map(|c| [c.start, c.end]).collect();
        let origin = times.first().copied().unwrap_or(0);
        let (mut best, mut ratio) = (None, 0.0);
        for (fps, label) in FPS_PRESETS {
            let on_grid = times.iter().filter(|&&t| {
                let seconds = (t - origin) as f64 / 1000.0;
                let nearest = (seconds * fps).round_ties_even() / fps;
                (seconds - nearest).abs() * 1000.0 <= 1.5
            });
            let candidate = on_grid.count() as f64 / times.len().max(1) as f64;
            if candidate > ratio + 0.02 {
                (best, ratio) = (Some(label), candidate);
            }
        }
        FpsGuess { closest: best, ratio }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FpsGuess {
    pub closest: Option<&'static str>,
    pub ratio: f64,
}

impl FpsGuess {
    /// The frame rate, if enough timestamps agree with it.
    pub fn fps(&self) -> Option<&'static str> {
        self.closest.filter(|_| self.ratio >= 0.8)
    }
}

impl std::fmt::Display for FpsGuess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let percent = self.ratio * 100.0;
        match (self.fps(), self.closest) {
            (Some(fps), _) => write!(f, "{fps} FPS ({percent:.1}% of timestamps match)"),
            (None, Some(fps)) => write!(f, "unknown (closest is {fps} FPS at {percent:.1}%)"),
            (None, None) => write!(f, "unknown"),
        }
    }
}

/// Split after `\n`, `\r\n` or a lone `\r`, keeping the endings.
fn split_lines(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    for i in 0..bytes.len() {
        if bytes[i] == b'\n' || (bytes[i] == b'\r' && bytes.get(i + 1) != Some(&b'\n')) {
            lines.push(text[start..=i].to_string());
            start = i + 1;
        }
    }
    if start < text.len() {
        lines.push(text[start..].to_string());
    }
    lines
}

pub fn format_ms(ms: i64) -> String {
    let sign = if ms < 0 { "-" } else { "" };
    let ms = ms.abs();
    format!(
        "{sign}{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// Parse a number that may use a decimal comma.
fn parse_number(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    let plain = raw.bytes().all(|b| b.is_ascii_digit() || b"+-.,".contains(&b));
    plain.then(|| raw.replace(',', ".").parse().ok()).flatten()
}

/// Parse seconds into milliseconds.
pub fn parse_shift(raw: &str) -> Result<i64, String> {
    let seconds =
        parse_number(raw).ok_or_else(|| format!("Invalid shift '{raw}'. Use seconds, e.g. -32, +5 or -12.5."))?;
    if seconds.abs() > MAX_SHIFT_SECONDS {
        return Err(format!(
            "Shift '{raw}' is too large (limit is {MAX_SHIFT_SECONDS} seconds)."
        ));
    }
    Ok((seconds * 1000.0).round_ties_even() as i64)
}

pub fn parse_fps(raw: &str) -> Result<f64, String> {
    let fps = parse_number(raw).ok_or_else(|| format!("Invalid FPS '{raw}'. Use a number, e.g. 25 or 23.976."))?;
    if !(MIN_FPS..=MAX_FPS).contains(&fps) {
        return Err(format!(
            "Invalid FPS '{raw}'. It must be between {MIN_FPS} and {MAX_FPS}."
        ));
    }
    Ok(fps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_names() {
        let name = |shift_ms, fps, utf8| {
            Edit { shift_ms, fps, utf8 }
                .default_output(Path::new("/a/movie.srt"))
                .display()
                .to_string()
        };
        assert_eq!(name(Some(-32000), None, false), "/a/movie_min32s.srt");
        assert_eq!(name(Some(5000), None, true), "/a/movie_plus5s.srt");
        assert_eq!(name(Some(-12500), None, false), "/a/movie_min12.5s.srt");
        assert_eq!(
            name(Some(-10000), Some((24.0, 23.946)), false),
            "/a/movie_fps24to23.946_min10s.srt"
        );
        assert_eq!(name(None, None, true), "/a/movie_utf8.srt");
    }

    #[test]
    fn numbers() {
        assert_eq!(parse_shift("-0,5"), Ok(-500));
        assert_eq!(parse_shift("+5"), Ok(5000));
        for bad in ["abc", "nan", "inf", "", "1e3", "9999999"] {
            assert!(parse_shift(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_fps("23,976"), Ok(23.976));
        for bad in ["fast", "-24", "0", "120.5"] {
            assert!(parse_fps(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn line_endings_are_kept() {
        assert_eq!(split_lines("a\r\nb\rc\n\nd"), ["a\r\n", "b\r", "c\n", "\n", "d"]);
    }
}
