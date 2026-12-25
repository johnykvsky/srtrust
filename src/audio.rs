//! Audio track inspection and lossless remuxing through `ffprobe` and `ffmpeg`.

use serde_json::Value;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug)]
pub struct Track {
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub channels: Option<u64>,
    pub is_default: bool,
}

#[derive(Clone, Debug)]
pub struct Media {
    pub path: PathBuf,
    pub duration: Option<f64>,
    pub tracks: Vec<Track>,
    /// Subtitle tracks in the text format of MP4, which other types can't hold.
    mp4_subtitles: Vec<usize>,
}

/// Which tracks stay and which one becomes the default (0-based indexes).
#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    pub keep: Vec<usize>,
    pub default: usize,
}

impl std::fmt::Display for Track {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}, {}",
            self.language.as_deref().unwrap_or("(unlabeled)"),
            self.codec
        )?;
        if let Some(channels) = self.channels {
            write!(f, ", {channels} ch")?;
        }
        if let Some(title) = &self.title {
            write!(f, " - \"{title}\"")?;
        }
        Ok(())
    }
}

/// The `file:` prefix stops ffmpeg from reading names like `-x.mkv` or `a:b.mkv` as something else.
fn file_url(path: &Path) -> OsString {
    let mut url = OsString::from("file:");
    url.push(path);
    url
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Whether this type of file remembers which track plays by default. AVI and TS don't.
pub fn stores_default(output: &Path) -> bool {
    has_extension(output, &["mkv", "webm", "mka", "mp4", "m4v", "m4a", "mov", "3gp"])
}

pub fn check_default(output: &Path) -> Result<(), String> {
    if stores_default(output) {
        return Ok(());
    }
    let kind = output.extension().unwrap_or_default().to_string_lossy();
    Err(format!(
        "A .{kind} file can't store which track is the default. Choose another output, e.g. .mkv."
    ))
}

/// A name for the unfinished output, different for every running srtrust. Also removes
/// what a crashed one left there: such files are as large as the video.
fn part_file(output: &Path, extension: &OsStr) -> PathBuf {
    let mut start = output.file_stem().unwrap_or_default().to_os_string();
    start.push(".part.");
    let mut end = OsString::from(".");
    end.push(extension);

    let folder = output.parent().filter(|p| !p.as_os_str().is_empty());
    let entries = fs::read_dir(folder.unwrap_or(Path::new("."))).into_iter().flatten();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let id = name
            .as_encoded_bytes()
            .strip_prefix(start.as_encoded_bytes())
            .and_then(|n| n.strip_suffix(end.as_encoded_bytes()))
            .and_then(|id| std::str::from_utf8(id).ok()?.parse::<u32>().ok());
        if id.is_some_and(has_ended) {
            let _ = fs::remove_file(entry.path());
        }
    }
    let mut name = start;
    name.push(std::process::id().to_string());
    name.push(end);
    output.with_file_name(name)
}

/// Whether the program with this number is gone. False if the system doesn't tell.
fn has_ended(id: u32) -> bool {
    Path::new("/proc/self").exists() && !Path::new(&format!("/proc/{id}")).exists()
}

fn start_error(tool: &str, e: std::io::Error) -> String {
    match e.kind() {
        ErrorKind::NotFound => format!("'{tool}' is not installed or not in PATH."),
        _ => format!("Cannot run {tool}: {e}"),
    }
}

impl Media {
    pub fn probe(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Err(format!("Input file not found: '{}'", path.display()));
        }
        let out = Command::new("ffprobe")
            .args(["-v", "error", "-of", "json", "-show_entries"])
            .arg("format=duration:stream=codec_type,codec_name,channels:stream_disposition=default:stream_tags=language,title")
            .arg(file_url(path))
            .stdin(Stdio::null())
            .output()
            .map_err(|e| start_error("ffprobe", e))?;
        if !out.status.success() {
            let details = String::from_utf8_lossy(&out.stderr);
            return Err(format!("Cannot read '{}': {}", path.display(), details.trim()));
        }
        let json: Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("Bad ffprobe output: {e}"))?;
        let text = |v: &Value| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let streams = json["streams"].as_array().map(Vec::as_slice).unwrap_or_default();
        let of_type = |kind: &'static str| streams.iter().filter(move |s| s["codec_type"] == kind);
        let tracks = of_type("audio")
            .map(|s| Track {
                codec: text(&s["codec_name"]).unwrap_or_else(|| "unknown".into()),
                language: text(&s["tags"]["language"]).filter(|l| l != "und"),
                title: text(&s["tags"]["title"]),
                channels: s["channels"].as_u64(),
                is_default: s["disposition"]["default"] == 1,
            })
            .collect();
        let duration = json["format"]["duration"].as_str().and_then(|d| d.parse().ok());
        Ok(Self {
            path: path.to_path_buf(),
            duration,
            tracks,
            mp4_subtitles: of_type("subtitle")
                .enumerate()
                .filter(|(_, s)| s["codec_name"] == "mov_text")
                .map(|(i, _)| i)
                .collect(),
        })
    }

    pub fn default_output(&self) -> PathBuf {
        crate::with_suffix(&self.path, "modified", "mkv")
    }

    /// Indexes of tracks in a language, or an error listing what is there.
    pub fn by_language(&self, language: &str) -> Result<Vec<usize>, String> {
        let matches = |t: &Track| t.language.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(language));
        let found: Vec<usize> = (0..self.tracks.len()).filter(|&i| matches(&self.tracks[i])).collect();
        if !found.is_empty() {
            return Ok(found);
        }
        let labels: Vec<&str> = self
            .tracks
            .iter()
            .map(|t| t.language.as_deref().unwrap_or("(unlabeled)"))
            .collect();
        Err(format!(
            "No '{language}' audio track found. Languages in this file: {}.",
            labels.join(", ")
        ))
    }

    pub fn check(&self, selection: &Selection) -> Result<(), String> {
        let count = self.tracks.len();
        if count == 0 {
            return Err("This file has no audio tracks.".into());
        }
        if selection.keep.is_empty() {
            return Err("Keep at least one audio track.".into());
        }
        if let Some(bad) = selection.keep.iter().chain([&selection.default]).find(|&&i| i >= count) {
            return Err(format!(
                "There is no audio track #{}: the file has {count}.",
                bad.saturating_add(1)
            ));
        }
        if !selection.keep.contains(&selection.default) {
            return Err("The default track must be one of the kept tracks.".into());
        }
        Ok(())
    }

    /// Copy all streams into `output` with the selected audio. Nothing is re-encoded.
    /// Writes to a `.part` file first, so a failed run never leaves a broken output.
    pub fn remux(
        &self,
        selection: &Selection,
        output: &Path,
        overwrite: bool,
        cancel: &AtomicBool,
        mut progress: impl FnMut(f32),
    ) -> Result<(), String> {
        self.check(selection)?;
        crate::check_output(&self.path, output, overwrite)?;
        let extension = output
            .extension()
            .ok_or("The output file needs an extension, e.g. .mkv.")?;
        let part = part_file(output, extension);

        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-nostdin", "-v", "error", "-nostats", "-progress", "pipe:1", "-i"])
            .arg(file_url(&self.path));
        cmd.args(["-map", "0"]);
        if selection.keep.len() < self.tracks.len() {
            cmd.args(["-map", "-0:a"]);
            for i in &selection.keep {
                cmd.arg("-map").arg(format!("0:a:{i}"));
            }
        }
        let matroska = has_extension(output, &["mkv", "webm", "mka"]);
        if matroska {
            // Timecodes and the like, which it can't hold. Chapters are copied anyway.
            cmd.args(["-map", "-0:d?"]);
        }
        cmd.args(["-c", "copy"]);
        if matroska {
            for i in &self.mp4_subtitles {
                cmd.arg(format!("-c:s:{i}")).arg("srt"); // still text, only written differently
            }
        }
        for (out_index, track) in selection.keep.iter().enumerate() {
            // +/- changes only this flag and keeps others, such as "commentary".
            let flag = if *track == selection.default {
                "+default"
            } else {
                "-default"
            };
            cmd.arg(format!("-disposition:a:{out_index}")).arg(flag);
        }
        cmd.arg(file_url(&part))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| start_error("ffmpeg", e))?;
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let errors = std::thread::spawn(move || {
            let mut raw = Vec::new();
            let _ = stderr.read_to_end(&mut raw);
            String::from_utf8_lossy(&raw).trim().to_string()
        });
        let mut cancelled = false;
        for line in BufReader::new(child.stdout.take().expect("stdout is piped"))
            .lines()
            .map_while(Result::ok)
        {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                let _ = child.kill();
                break;
            }
            let time = line.strip_prefix("out_time_us=").and_then(|t| t.parse::<f64>().ok());
            if let (Some(us), Some(total)) = (time, self.duration.filter(|d| *d > 0.0)) {
                progress((us / 1e6 / total).clamp(0.0, 1.0) as f32);
            }
        }
        let status = child.wait();
        // Ctrl+C also ends ffmpeg itself. Never trust a file from an interrupted job.
        cancelled |= cancel.load(Ordering::Relaxed);
        let errors = errors.join().unwrap_or_default();
        let result = match status {
            _ if cancelled => Err("Cancelled.".to_string()),
            Ok(s) if s.success() => {
                fs::rename(&part, output).map_err(|e| format!("Cannot write '{}': {e}", output.display()))
            }
            Ok(_) => Err(format!("ffmpeg failed: {errors}")),
            Err(e) => Err(format!("ffmpeg failed: {e}")),
        };
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        result
    }
}
