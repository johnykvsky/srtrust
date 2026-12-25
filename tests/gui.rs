//! Drives the window without a display.

use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use srtrust::gui::App;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn open(source: &str) -> (TempDir, PathBuf, Harness<'static, Option<App>>) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(PathBuf::from(source).file_name().unwrap());
    fs::copy(source, &file).unwrap();
    let to_open = file.clone();
    let harness = Harness::builder().with_size([820.0, 640.0]).build_ui_state(
        move |ui: &mut egui::Ui, app: &mut Option<App>| {
            app.get_or_insert_with(|| App::new(ui.ctx(), Some(to_open.clone())))
                .show(ui);
        },
        None,
    );
    (dir, file, harness)
}

fn wait_for(harness: &mut Harness<'static, Option<App>>, label: &str) {
    let start = Instant::now();
    while harness.query_by_label_contains(label).is_none() {
        assert!(start.elapsed() < Duration::from_secs(20), "'{label}' did not appear");
        std::thread::sleep(Duration::from_millis(20));
        harness.step();
    }
}

fn click(harness: &mut Harness<'static, Option<App>>, label: &str) {
    harness.get_by_label(label).click();
    harness.run_steps(3);
}

/// Set SCREENSHOT_DIR to save pictures of the window.
fn screenshot(harness: &mut Harness<'static, Option<App>>, name: &str) {
    if let Ok(dir) = std::env::var("SCREENSHOT_DIR") {
        harness.render().unwrap().save(PathBuf::from(dir).join(name)).unwrap();
    }
}

#[test]
fn shifts_subtitles() {
    let (dir, _, mut harness) = open("tests/data/sample.srt");
    harness.run_steps(3);
    click(&mut harness, "-1 s");
    click(&mut harness, "-0.1 s");
    screenshot(&mut harness, "subtitles.png");
    click(&mut harness, "Save");
    wait_for(&mut harness, "3 subtitles shifted by -1.1s");
    let text = fs::read_to_string(dir.path().join("sample_min1.1s.srt")).unwrap();
    assert!(text.contains("00:00:34,400 --> 00:00:37,150"));
    // The output now exists, so the button says what it will do.
    harness.get_by_label("Replace existing file");
}

#[test]
fn removes_audio_track() {
    let (dir, _, mut harness) = open("tests/data/sample_multitrack.mp4");
    wait_for(&mut harness, "pol, aac");
    click(&mut harness, "#1");
    screenshot(&mut harness, "audio.png");
    click(&mut harness, "Save video");
    wait_for(&mut harness, "Saved to");
    let media = srtrust::audio::Media::probe(&dir.path().join("sample_multitrack_modified.mp4")).unwrap();
    let tracks: Vec<_> = media
        .tracks
        .iter()
        .map(|t| (t.language.as_deref().unwrap(), t.is_default))
        .collect();
    assert_eq!(tracks, [("eng", true), ("jpn", false)]);
}

#[test]
fn legacy_encoding_is_converted() {
    use srtrust::encoding::Encoding;
    let source = tempfile::tempdir().unwrap();
    let srt = source.path().join("movie.srt");
    let text = "1\n00:01:40,000 --> 00:02:05,000\nZażółć gęślą jaźń.\n";
    fs::write(&srt, Encoding::Cp1250.encode(text)).unwrap();
    let (dir, _, mut harness) = open(srt.to_str().unwrap());
    harness.run_steps(3);
    screenshot(&mut harness, "legacy.png");
    click(&mut harness, "Save");
    wait_for(&mut harness, "saved as UTF-8");
    assert_eq!(fs::read_to_string(dir.path().join("movie_utf8.srt")).unwrap(), text);
}

#[test]
fn closing_asks_while_a_video_is_saved() {
    use eframe::App as _;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    // Stands in for an ffmpeg that takes long: reports progress until it is stopped.
    let tool = dir.path().join("ffmpeg");
    fs::write(&tool, "#!/bin/sh\nwhile echo out_time_us=100000; do sleep 0.05; done\n").unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();

    // The path of a program is looked up when it starts, so this needs a process of its own.
    if std::env::var_os("SLOW_FFMPEG").is_none() {
        let path = format!("{}:{}", dir.path().display(), std::env::var("PATH").unwrap());
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "closing_asks_while_a_video_is_saved", "--nocapture"])
            .env("PATH", path)
            .env("SLOW_FFMPEG", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let video = dir.path().join("a.mp4");
    fs::copy("tests/data/sample_multitrack.mp4", &video).unwrap();
    let to_open = video.clone();
    // Not `build_eframe`: it turns accesskit on, and that brings in zbus 5.
    let mut harness = Harness::builder().with_size([820.0, 640.0]).build_ui_state(
        move |ui: &mut egui::Ui, app: &mut Option<App>| {
            app.get_or_insert_with(|| App::new(ui.ctx(), Some(to_open.clone())))
                .show(ui);
        },
        None,
    );
    let wait = |harness: &mut Harness<'static, Option<App>>, label: &str| {
        let start = Instant::now();
        while harness.query_by_label(label).is_none() {
            assert!(start.elapsed() < Duration::from_secs(20), "'{label}' did not appear");
            std::thread::sleep(Duration::from_millis(20));
            harness.step();
        }
    };
    let press = |harness: &mut Harness<'static, Option<App>>, label: &str| {
        harness.get_by_label(label).click();
        harness.run_steps(3);
    };
    // While the window is minimised, only `logic` runs.
    let close = |harness: &mut Harness<'static, Option<App>>| {
        let mut input = egui::RawInput::default();
        let info = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        info.minimized = Some(true);
        info.events.push(egui::ViewportEvent::Close);
        let ctx = harness.ctx.clone();
        let mut frame = eframe::Frame::_new_kittest();
        let out = ctx.run_logic(&input, |ctx| {
            harness.state_mut().as_mut().unwrap().logic(ctx, &mut frame)
        });
        let commands = out.viewport_commands.get(&egui::ViewportId::ROOT);
        commands.is_some_and(|c| c.contains(&egui::ViewportCommand::CancelClose))
    };
    wait(&mut harness, "#1");
    assert!(!close(&mut harness), "nothing to lose yet");
    press(&mut harness, "#1");
    press(&mut harness, "Save video");
    wait(&mut harness, "Cancel");
    assert!(close(&mut harness));
    harness.run_steps(3);
    if let Ok(dir) = std::env::var("SCREENSHOT_DIR") {
        let image = harness.render().unwrap();
        image.save(PathBuf::from(dir).join("closing.png")).unwrap();
    }
    press(&mut harness, "Keep saving");
    assert!(harness.query_by_label("Keep saving").is_none());
    assert!(close(&mut harness));
    harness.run_steps(3);
    press(&mut harness, "Cancel it and close");
    assert!(!close(&mut harness), "asked already");
}

#[test]
fn ts_files_explain_the_missing_default() {
    let source = tempfile::tempdir().unwrap();
    let ts = source.path().join("a.ts");
    let status = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-i", "tests/data/sample_multitrack.mp4"])
        .args(["-map", "0:v", "-map", "0:a", "-c", "copy"])
        .arg(&ts)
        .status();
    assert!(status.unwrap().success());
    let (_dir, _, mut harness) = open(ts.to_str().unwrap());
    wait_for(&mut harness, "Nothing is re-encoded");
    let message = "can't store which track is the default";
    assert!(harness.query_by_label_contains(message).is_none());
    click(&mut harness, "Play #2");
    wait_for(&mut harness, message);
    // Removing a track works, also the one that played first.
    click(&mut harness, "Play #1");
    click(&mut harness, "#1");
    assert!(harness.query_by_label_contains(message).is_none());
    click(&mut harness, "Save video");
    wait_for(&mut harness, "Saved to");
}
