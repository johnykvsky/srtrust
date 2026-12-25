//! Runs the real program on temporary files. Audio tests need ffmpeg.

use srtrust::encoding::Encoding;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const SRT: &str = "tests/data/sample.srt";
const VIDEO: &str = "tests/data/sample_multitrack.mp4";

/// Returns (success, stdout + stderr).
fn run(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_srtrust")).args(args).output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned(),
    )
}

fn ok(args: &[&str]) -> String {
    let (success, text) = run(args);
    assert!(success, "{args:?} failed: {text}");
    text
}

fn fails(args: &[&str], expected: &str) {
    let (success, text) = run(args);
    assert!(!success && text.contains(expected), "{args:?}: {text}");
}

fn setup(source: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join(Path::new(source).file_name().unwrap());
    fs::copy(source, &copy).unwrap();
    (dir, copy)
}

fn s(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn shift_keeps_original_and_names_output() {
    let (dir, srt) = setup(SRT);
    ok(&["sub", s(&srt), "--shift", "-32"]);
    let text = fs::read_to_string(dir.path().join("sample_min32s.srt")).unwrap();
    assert!(text.contains("00:00:03,500 --> 00:00:06,250"));
    assert!(text.contains("01:59:26,000 --> 01:59:29,500"));
    assert!(text.contains("ąęćłńóśźż"));
    assert_eq!(fs::read(&srt).unwrap(), fs::read(SRT).unwrap());

    ok(&["sub", s(&srt), "--shift", "-0,5"]);
    let text = fs::read_to_string(dir.path().join("sample_min0.5s.srt")).unwrap();
    assert!(text.contains("00:00:35,000 --> 00:00:37,750"));
}

#[test]
fn shift_before_zero_is_refused() {
    let (dir, srt) = setup(SRT);
    fails(&["sub", s(&srt), "--shift", "-40"], "1 subtitle would start before");
    fails(&["sub", s(&srt), "--shift", "-70"], "2 subtitles would start before");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    ok(&["sub", s(&srt), "--shift", "-35.5"]);
}

#[test]
fn existing_output_needs_overwrite() {
    let (dir, srt) = setup(SRT);
    let out = dir.path().join("out.srt");
    fs::write(&out, "mine").unwrap();
    fails(&["sub", s(&srt), "--shift", "1", "-o", s(&out)], "already exists");
    assert_eq!(fs::read_to_string(&out).unwrap(), "mine");
    ok(&["sub", s(&srt), "--shift", "1", "-y", "-o", s(&out)]);
    fails(
        &["sub", s(&srt), "--shift", "1", "-y", "-o", s(&srt)],
        "same as the input",
    );
}

#[test]
fn cp1250_fps_and_crlf() {
    let dir = tempfile::tempdir().unwrap();
    let srt = dir.path().join("movie.srt");
    let text = "1\r\n00:01:40,000 --> 00:02:05,000 X1:40\r\nZażółć gęślą jaźń.\r\n";
    fs::write(&srt, Encoding::Cp1250.encode(text)).unwrap();

    let shown = ok(&["sub", s(&srt), "--fps", "25.0", "23.946"]);
    assert!(shown.contains("CP1250"));
    let raw = fs::read(dir.path().join("movie_fps25to23.946.srt")).unwrap();
    let expected = text.replace("00:01:40,000 --> 00:02:05,000", "00:01:44,402 --> 00:02:10,502");
    assert_eq!(Encoding::Cp1250.decode(&raw).unwrap(), expected);

    ok(&["sub", s(&srt), "--shift", "-16", "--fps", "24", "25", "--utf8"]);
    let raw = fs::read(dir.path().join("movie_fps24to25_min16s.srt")).unwrap();
    let expected = text.replace("00:01:40,000 --> 00:02:05,000", "00:01:20,000 --> 00:01:44,000");
    assert_eq!(String::from_utf8(raw).unwrap(), expected);
}

#[test]
fn detects_fps() {
    let dir = tempfile::tempdir().unwrap();
    let srt = dir.path().join("fps25.srt");
    let ms = srtrust::subtitle::format_ms;
    let text: String = (1..30)
        .map(|i| format!("{i}\n{} --> {}\nLine\n\n", ms(i * 520), ms(i * 520 + 1120)))
        .collect();
    fs::write(&srt, text).unwrap();
    assert!(ok(&["sub", s(&srt), "--detect-fps"]).contains("25.0 FPS"));
}

#[test]
fn bad_subtitle_input() {
    let (dir, srt) = setup(SRT);
    fails(&["sub", s(&srt), "--shift", "abc"], "Invalid shift");
    fails(&["sub", s(&srt), "--fps", "24", "fast"], "Invalid FPS");
    fails(&["sub", s(&srt), "--fps", "-24", "25"], "Invalid FPS");
    fails(&["sub", s(&srt), "--fps", "25.0", "25"], "identical");
    fails(&["sub", s(dir.path()), "--shift", "5"], "is a directory");
    let bad = dir.path().join("bad.srt");
    fs::write(&bad, "").unwrap();
    fails(&["sub", s(&bad), "--shift", "5"], "is empty");
    fs::write(&bad, "hello\n").unwrap();
    fails(&["sub", s(&bad), "--shift", "5"], "No valid .srt timestamps");
    fs::write(&bad, "1\n00:00:20,000 --> 00:00:10,000\nReversed\n").unwrap();
    fails(&["sub", s(&bad), "--shift", "5"], "end time is earlier");
}

/// Languages of the streams of one type, and which are default.
fn streams(path: &Path, kind: &str) -> (Vec<String>, Vec<bool>) {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", kind, "-of", "json"])
        .args([
            "-show_entries",
            "stream=index:stream_disposition=default:stream_tags=language",
        ])
        .arg(path)
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let streams = json["streams"].as_array().unwrap();
    (
        streams
            .iter()
            .map(|s| s["tags"]["language"].as_str().unwrap_or("").to_string())
            .collect(),
        streams.iter().map(|s| s["disposition"]["default"] == 1).collect(),
    )
}

#[test]
fn audio_info() {
    let shown = ok(&["audio", "info", VIDEO]);
    assert!(
        shown.contains("#1 pol, aac") && shown.contains("#3 jpn, aac"),
        "{shown}"
    );
    assert_eq!(shown.matches("[DEFAULT]").count(), 1);
}

#[test]
fn audio_set_default() {
    let (dir, video) = setup(VIDEO);
    for (track, expected) in [("3", [false, false, true]), ("eng", [false, true, false])] {
        let out = dir.path().join(format!("{track}.mp4"));
        ok(&["audio", "set-default", track, s(&video), "-o", s(&out)]);
        let (languages, defaults) = streams(&out, "a");
        assert_eq!(languages, ["pol", "eng", "jpn"]);
        assert_eq!(defaults, expected);
        assert_eq!(streams(&out, "s").0, ["eng", "pol"]);
    }
}

#[test]
fn audio_keep_language() {
    let (dir, video) = setup(VIDEO);
    ok(&["audio", "keep", s(&video)]);
    let out = dir.path().join("sample_multitrack_modified.mp4");
    assert_eq!(streams(&out, "a"), (vec!["eng".to_string()], vec![true]));
    assert_eq!(streams(&out, "v").0.len(), 1);
    assert_eq!(streams(&out, "s").0, ["eng", "pol"]);
}

#[test]
fn audio_errors_leave_nothing_behind() {
    let (dir, video) = setup(VIDEO);
    fails(&["audio", "set-default", "5", s(&video)], "no audio track #5");
    fails(&["audio", "set-default", "0", s(&video)], "start at 1");
    fails(
        &["audio", "keep", "--lang", "deu", s(&video)],
        "Languages in this file: pol, eng, jpn",
    );
    // WAV cannot hold these streams, so ffmpeg itself fails.
    fails(
        &["audio", "keep", s(&video), "-o", s(&dir.path().join("x.wav"))],
        "ffmpeg failed",
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn all_ways_to_write_times() {
    let dir = tempfile::tempdir().unwrap();
    let srt = dir.path().join("a.srt");
    let good = "1\n00:00:10,000 --> 00:00:12,000\nA\n\n2\n00:00:20.000 --> 00:00:22.000\n10:30 is late\n\n3\n0:00:30,000 --> 0:00:32,000\nx --> y\n";
    fs::write(&srt, good).unwrap();
    assert!(ok(&["sub", s(&srt), "--shift", "5"]).contains("3 subtitles"));
    let text = fs::read_to_string(dir.path().join("a_plus5s.srt")).unwrap();
    for time in [
        "00:00:15,000 --> 00:00:17,000",
        "00:00:25,000 --> 00:00:27,000",
        "00:00:35,000 --> 00:00:37,000",
        "x --> y",
        "10:30 is late",
    ] {
        assert!(text.contains(time), "{text}");
    }

    // A time that can't be read must not stay behind while the others move.
    for bad in [
        "00:40 --> 00:42",
        "00:00:40,00 --> 00:00:42,00",
        "00:00:40,000 -> 00:00:42,000",
    ] {
        fs::write(&srt, format!("{good}\n4\n{bad}\nD\n")).unwrap();
        fails(&["sub", s(&srt), "--shift", "6"], "time on line 14");
        ok(&["sub", s(&srt)]);
    }
    assert!(!dir.path().join("a_plus6s.srt").exists());

    fs::write(&srt, "WEBVTT\n\n00:00:20.000 --> 00:00:22.000\nB\n").unwrap();
    fails(&["sub", s(&srt), "--shift", "5"], "WebVTT");
}

#[test]
fn a_failed_save_keeps_the_old_file() {
    let dir = tempfile::tempdir().unwrap();
    let (srt, out) = (dir.path().join("a.srt"), dir.path().join("out.srt"));
    let cue = "1\n00:01:10,000 --> 00:01:12,000\nSome text\n\n";
    fs::write(&srt, cue.repeat(3000)).unwrap();
    fs::write(&out, "precious").unwrap();
    // Files may only grow to a few KB here, as on a full disk.
    let script = "trap '' XFSZ; ulimit -f 20; exec \"$@\"";
    let result = Command::new("sh")
        .args(["-c", script, "sh", env!("CARGO_BIN_EXE_srtrust")])
        .args(["sub", s(&srt), "--shift", "1", "-y", "-o", s(&out)])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_eq!(fs::read_to_string(&out).unwrap(), "precious");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "no leftovers");
}

#[test]
fn large_files_are_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("disc.iso");
    fs::File::create(&file).unwrap().set_len(1 << 40).unwrap(); // takes no space
    fails(&["sub", s(&file)], "too large");
}

fn ffmpeg(args: &[&str]) {
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error"])
        .args(args)
        .status();
    assert!(status.unwrap().success(), "{args:?}");
}

#[test]
fn files_that_cannot_store_a_default() {
    let dir = tempfile::tempdir().unwrap();
    let (ts, mkv) = (dir.path().join("a.ts"), dir.path().join("a.mkv"));
    ffmpeg(&["-i", VIDEO, "-map", "0:v", "-map", "0:a", "-c", "copy", s(&ts)]);
    fails(
        &["audio", "set-default", "2", s(&ts)],
        "can't store which track is the default",
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    ok(&["audio", "set-default", "2", s(&ts), "-o", s(&mkv)]);
    assert_eq!(streams(&mkv, "a").1, [false, true, false]);
    let shown = ok(&["audio", "keep", s(&ts)]);
    assert!(shown.contains("kept #2.") && !shown.contains("default is"), "{shown}");
}

#[test]
fn mp4_can_become_mkv() {
    let dir = tempfile::tempdir().unwrap();
    let (list, mp4, mkv) = (
        dir.path().join("chapters.txt"),
        dir.path().join("a.mp4"),
        dir.path().join("a.mkv"),
    );
    fs::write(
        &list,
        ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=500\ntitle=One\n",
    )
    .unwrap();
    let copy = ["-map", "0", "-map_chapters", "1", "-c", "copy", s(&mp4)];
    ffmpeg(&[&["-i", VIDEO, "-i", s(&list)][..], &copy].concat());
    assert_eq!(streams(&mp4, "d").0.len(), 1, "chapters are a data track here");
    ok(&["audio", "set-default", "eng", s(&mp4), "-o", s(&mkv)]);
    assert_eq!(streams(&mkv, "a").1, [false, true, false]);
    assert_eq!(streams(&mkv, "s").0, ["eng", "pol"]);
    let chapters = Command::new("ffprobe")
        .args(["-v", "error", "-show_chapters", s(&mkv)])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&chapters.stdout).contains("title=One"));
}

#[test]
fn an_interrupted_job_leaves_nothing_behind() {
    use std::os::unix::{fs::PermissionsExt, process::CommandExt};
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("a.mp4");
    let copy = ["-map", "0:v", "-map", "0:a", "-c", "copy", s(&video)];
    ffmpeg(&[&["-stream_loop", "60", "-i", VIDEO][..], &copy].concat());
    // An ffmpeg that needs much longer.
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let real = String::from_utf8(Command::new("which").arg("ffmpeg").output().unwrap().stdout).unwrap();
    let script = format!("#!/bin/sh\nexec {} -readrate 0.05 \"$@\"\n", real.trim());
    fs::write(bin.join("ffmpeg"), script).unwrap();
    fs::set_permissions(bin.join("ffmpeg"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let parts = || {
        let names = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name());
        names.filter(|n| n.to_string_lossy().contains(".part.")).count()
    };
    let start = || {
        let child = Command::new(env!("CARGO_BIN_EXE_srtrust"))
            .args(["audio", "set-default", "2", s(&video)])
            .env("PATH", &path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let begun = Instant::now();
        while parts() == 0 {
            assert!(begun.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(10));
        }
        child
    };

    // Ctrl+C reaches srtrust and ffmpeg.
    let mut child = start();
    let group = format!("-{}", child.id());
    assert!(
        Command::new("kill")
            .args(["-INT", "--", &group])
            .status()
            .unwrap()
            .success()
    );
    assert!(!child.wait().unwrap().success());
    assert_eq!(parts(), 0);

    // After a crash, the next run cleans up. A file of a running srtrust stays.
    let mut child = start();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(parts(), 1);
    let other = format!("a_modified.part.{}.mp4", std::process::id());
    fs::write(dir.path().join(&other), "busy").unwrap();
    ok(&["audio", "set-default", "2", s(&video)]);
    assert_eq!(parts(), 1);
    assert!(dir.path().join(other).exists());
}
