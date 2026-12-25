//! The window: one tab for subtitles, one for audio tracks.

use crate::audio::{Media, Selection, check_default, stores_default};
use crate::encoding::Encoding;
use crate::state::{State, Stored, state_folder};
use crate::subtitle::{Edit, FPS_PRESETS, FpsGuess, MAX_FPS, MAX_SHIFT_SECONDS, MIN_FPS, Subtitle, format_ms};
use crate::system_theme::System;
use eframe::egui::{self, Color32, RichText, Theme, ViewportCommand};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

const VIDEO_EXTENSIONS: [&str; 16] = [
    "mkv", "mp4", "m4v", "mov", "avi", "webm", "ts", "m2ts", "mts", "mpg", "mpeg", "vob", "wmv", "flv", "ogv", "3gp",
];
const APP_ID: &str = "srtrust";
const ICON: &[u8] = include_bytes!("../assets/icon-256.png");

pub fn run(file: Option<PathBuf>) -> Result<(), String> {
    let (state, problem) = Stored::<State>::load(state_folder(APP_ID).join("state.json"));
    if problem.is_some() {
        state.set_aside(); // only the window size is lost
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id(APP_ID)
        .with_min_inner_size([600.0, 440.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(ICON) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport: state.value.window.apply(viewport),
        ..Default::default()
    };
    eframe::run_native(
        APP_ID,
        options,
        Box::new(|cc| {
            let mut app = App::new(&cc.egui_ctx, file);
            app.state = Some(state);
            app.system = Some(System::follow(&cc.egui_ctx));
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| format!("Cannot open the window: {e}"))
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Subtitles,
    Audio,
}

/// Results from background threads.
enum Msg {
    Open(PathBuf),
    /// Where to save the file that was open when the dialog appeared.
    Output {
        tab: Tab,
        input: PathBuf,
        output: PathBuf,
    },
    Probed(PathBuf, Result<Media, String>),
    Progress(f32),
    Remuxed(Result<PathBuf, String>),
}

type Status = Option<Result<String, String>>;

#[derive(Default)]
struct SubtitleTab {
    file: Option<(Subtitle, FpsGuess)>,
    shift: f64,
    convert_fps: bool,
    fps: (f64, f64),
    utf8: bool,
    /// Chosen by the user; otherwise the name follows the settings.
    output: Option<PathBuf>,
    status: Status,
}

#[derive(Default)]
struct AudioTab {
    probing: Option<PathBuf>,
    media: Option<Media>,
    keep: Vec<bool>,
    default: usize,
    /// The default track of the open file.
    first_default: usize,
    output: Option<PathBuf>,
    status: Status,
    job: Option<Job>,
}

struct Job {
    progress: f32,
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub struct App {
    ctx: egui::Context,
    tab: Tab,
    subs: SubtitleTab,
    audio: AudioTab,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    /// Asking whether to close although a video is being saved.
    asking_to_close: bool,
    closing: bool,
    /// Only in the real window: tests don't depend on the user's files and desktop.
    state: Option<Stored<State>>,
    system: Option<System>,
}

impl eframe::App for App {
    /// Runs before every `ui`, and alone while the window is minimised or covered.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive();
        let wants_to_close = ctx.input(|i| i.viewport().close_requested());
        if wants_to_close && self.audio.job.is_some() && !self.closing {
            self.asking_to_close = true;
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false)); // to see the question
        }
        // Dark unless the desktop says otherwise.
        let theme = self.system.as_ref().and_then(System::theme);
        ctx.set_theme(theme.unwrap_or(Theme::Dark));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
        if let Some(state) = &mut self.state {
            state.value.window.remember(ui.ctx());
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(state) = &mut self.state {
            let window = state.value.window;
            let _ = state.change(|s| s.window = window); // nobody is left to tell
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Do not leave ffmpeg running after the window closes.
        if let Some(job) = self.audio.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
            let _ = job.thread.join();
        }
    }
}

impl App {
    pub fn new(ctx: &egui::Context, file: Option<PathBuf>) -> Self {
        let (tx, rx) = channel();
        let mut app = Self {
            ctx: ctx.clone(),
            tab: Tab::Subtitles,
            subs: SubtitleTab {
                fps: (23.976, 25.0),
                utf8: true,
                ..Default::default()
            },
            audio: AudioTab::default(),
            tx,
            rx,
            asking_to_close: false,
            closing: false,
            state: None,
            system: None,
        };
        if let Some(file) = file {
            app.open(file);
        }
        app
    }

    /// Open a subtitle or video file in the matching tab.
    pub fn open(&mut self, path: PathBuf) {
        let is_video = path
            .extension()
            .is_some_and(|e| VIDEO_EXTENSIONS.iter().any(|v| e.eq_ignore_ascii_case(v)));
        if is_video {
            self.tab = Tab::Audio;
            if self.audio.job.is_some() {
                return;
            }
            self.audio = AudioTab {
                probing: Some(path.clone()),
                ..Default::default()
            };
            self.background(move || Msg::Probed(path.clone(), Media::probe(&path)));
        } else {
            self.tab = Tab::Subtitles;
            self.subs.open(&path);
        }
    }

    fn background(&self, work: impl FnOnce() -> Msg + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }

    /// Show a native file dialog without freezing the window.
    fn dialog(&self, show: impl FnOnce(rfd::FileDialog) -> Option<Msg> + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let work = move || {
            if let Some(msg) = show(rfd::FileDialog::new()) {
                let _ = tx.send(msg);
                ctx.request_repaint();
            }
        };
        std::thread::spawn(work);
    }

    fn open_dialog(&self) {
        let tab = self.tab;
        self.dialog(move |d| {
            let d = match tab {
                Tab::Subtitles => d.add_filter("Subtitles", &["srt", "SRT"]),
                Tab::Audio => d.add_filter("Video", &VIDEO_EXTENSIONS),
            };
            d.add_filter("All files", &["*"]).pick_file().map(Msg::Open)
        });
    }

    fn output_dialog(&self, input: PathBuf, current: &Path) {
        let (tab, current) = (self.tab, current.to_path_buf());
        self.dialog(move |mut d| {
            if let Some(name) = current.file_name() {
                d = d.set_file_name(name.to_string_lossy());
            }
            if let Some(dir) = current.parent().filter(|p| p.is_dir()) {
                d = d.set_directory(dir);
            }
            d.save_file().map(|output| Msg::Output { tab, input, output })
        });
    }

    fn receive(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Open(path) => self.open(path),
                Msg::Output { tab, input, output } => {
                    let (open, chosen) = match tab {
                        Tab::Subtitles => (self.subs.file.as_ref().map(|(sub, _)| &sub.path), &mut self.subs.output),
                        Tab::Audio => (self.audio.media.as_ref().map(|m| &m.path), &mut self.audio.output),
                    };
                    // Ignore a name for a file that was replaced meanwhile.
                    if open == Some(&input) {
                        *chosen = Some(output);
                    }
                }
                Msg::Probed(path, result) => {
                    // Ignore results for a file that was replaced meanwhile.
                    if self.audio.probing.as_ref() == Some(&path) {
                        self.audio.probed(result);
                    }
                }
                Msg::Progress(p) => {
                    if let Some(job) = &mut self.audio.job {
                        job.progress = p;
                    }
                }
                Msg::Remuxed(result) => {
                    self.audio.job = None;
                    self.audio.status = Some(result.map(|p| format!("Saved to {}", p.display())));
                }
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.receive();
        let dropped = ui.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
        if let Some(path) = dropped {
            self.open(path);
        }

        egui::Panel::top("tabs").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Subtitles, RichText::new("Subtitles").size(16.0));
                ui.selectable_value(&mut self.tab, Tab::Audio, RichText::new("Audio tracks").size(16.0));
            });
            ui.add_space(4.0);
        });
        match self.tab {
            Tab::Subtitles => self.show_subtitles(ui),
            Tab::Audio => self.show_audio(ui),
        }
        self.ask_to_close(ui.ctx());
    }

    fn ask_to_close(&mut self, ctx: &egui::Context) {
        self.asking_to_close &= self.audio.job.is_some(); // finished meanwhile
        if !self.asking_to_close {
            return;
        }
        let dialog = egui::Modal::new(egui::Id::unique("close")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.heading("A video is still being saved");
            ui.add_space(8.0);
            ui.label("Closing now cancels it. The original file is not changed.");
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Keep saving").clicked() {
                    self.asking_to_close = false;
                }
                if ui.button("Cancel it and close").clicked() {
                    self.closing = true;
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                }
            });
        });
        if dialog.should_close() {
            self.asking_to_close = false;
        }
    }

    fn show_subtitles(&mut self, ui: &mut egui::Ui) {
        let edit = self.subs.edit();
        let problem = self.subs.file.as_ref().and_then(|(sub, _)| sub.check(&edit).err());

        egui::Panel::bottom("save_subtitles").show(ui, |ui| {
            let Some((sub, _)) = &self.subs.file else {
                show_status(ui, &self.subs.status);
                return;
            };
            let output = self
                .subs
                .output
                .clone()
                .unwrap_or_else(|| edit.default_output(&sub.path));
            let error = problem
                .clone()
                .or_else(|| crate::check_output(&sub.path, &output, true).err());
            let ready = error.is_none() && !edit.is_empty();
            let (change, save) = output_row(ui, &output, ready, "Save");
            if save {
                let result = sub.save(&edit, &output, true);
                self.subs.status = Some(result.map(|()| {
                    format!(
                        "{} subtitles {}. Saved to {}",
                        sub.cues.len(),
                        edit.describe(),
                        output.display()
                    )
                }));
            }
            match error {
                Some(e) => show_status(ui, &Some(Err(e))),
                None => show_status(ui, &self.subs.status),
            }
            if change {
                self.output_dialog(sub.path.clone(), &output);
            }
        });

        egui::CentralPanel::default().show(ui, |ui| {
            let path = self.subs.file.as_ref().map(|(sub, _)| sub.path.as_path());
            if file_row(ui, path, "Open a subtitle file, or drop one here.", true) {
                self.open_dialog();
            }
            if self.subs.file.is_some() {
                self.subs.show_settings(ui);
                ui.separator();
                self.subs.show_preview(ui);
            }
        });
    }

    fn show_audio(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("save_audio").show(ui, |ui| {
            if let Some(job) = &self.audio.job {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                    ui.add(egui::ProgressBar::new(job.progress).show_percentage());
                });
                ui.add_space(6.0);
                return;
            }
            let Some(media) = &self.audio.media else {
                show_status(ui, &self.audio.status);
                return;
            };
            let selection = self.audio.selection();
            let output = self.audio.output.clone().unwrap_or_else(|| media.default_output());
            let error = media
                .check(&selection)
                .and_then(|()| crate::check_output(&media.path, &output, true))
                .and_then(|()| match self.audio.wants_default() {
                    true => check_default(&output),
                    false => Ok(()),
                })
                .err();
            let (change, save) = output_row(
                ui,
                &output,
                error.is_none() && self.audio.is_changed(&output),
                "Save video",
            );
            match error {
                Some(e) => show_status(ui, &Some(Err(e))),
                None => show_status(ui, &self.audio.status),
            }
            if change {
                self.output_dialog(media.path.clone(), &output);
            }
            if save {
                self.start_remux(selection, output);
            }
        });

        egui::CentralPanel::default().show(ui, |ui| {
            let idle = self.audio.job.is_none();
            let path = self
                .audio
                .media
                .as_ref()
                .map(|m| m.path.as_path())
                .or(self.audio.probing.as_deref());
            if file_row(ui, path, "Open a video file, or drop one here.", idle) {
                self.open_dialog();
            }
            if self.audio.probing.is_some() {
                ui.spinner();
            }
            ui.add_enabled_ui(idle, |ui| self.audio.show_tracks(ui));
        });
    }

    fn start_remux(&mut self, selection: Selection, output: PathBuf) {
        let Some(media) = self.audio.media.clone() else { return };
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, ctx, stop) = (self.tx.clone(), self.ctx.clone(), cancel.clone());
        let thread = std::thread::spawn(move || {
            let result = media.remux(&selection, &output, true, &stop, |p| {
                let _ = tx.send(Msg::Progress(p));
                ctx.request_repaint();
            });
            let _ = tx.send(Msg::Remuxed(result.map(|()| output)));
            ctx.request_repaint();
        });
        self.audio.status = None;
        self.audio.job = Some(Job {
            progress: 0.0,
            cancel,
            thread,
        });
    }
}

impl SubtitleTab {
    fn open(&mut self, path: &Path) {
        self.status = None;
        self.output = None;
        self.shift = 0.0;
        self.convert_fps = false;
        self.file = match Subtitle::load(path) {
            Ok(sub) => {
                let guess = sub.detect_fps();
                if let Some(fps) = guess.fps().and_then(|f| f.parse().ok()) {
                    self.fps.0 = fps;
                }
                Some((sub, guess))
            }
            Err(e) => {
                self.status = Some(Err(e));
                None
            }
        };
    }

    fn edit(&self) -> Edit {
        let shift_ms = (self.shift * 1000.0).round() as i64;
        let already_utf8 = self
            .file
            .as_ref()
            .is_some_and(|(sub, _)| sub.encoding == Encoding::Utf8);
        Edit {
            shift_ms: (shift_ms != 0).then_some(shift_ms),
            fps: (self.convert_fps && self.fps.0 != self.fps.1).then_some(self.fps),
            utf8: self.utf8 && !already_utf8,
        }
    }

    fn show_settings(&mut self, ui: &mut egui::Ui) {
        let Some((sub, guess)) = &mut self.file else { return };
        egui::Grid::new("subtitle_settings")
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Likely frame rate");
                ui.label(guess.to_string());
                ui.end_row();

                let label = ui.label("Encoding").id;
                ui.horizontal(|ui| {
                    if sub.encoding.is_legacy() {
                        let mut chosen = sub.encoding;
                        egui::ComboBox::from_id_salt("encoding")
                            .width(190.0)
                            .selected_text(chosen.label())
                            .show_ui(ui, |ui| {
                                for encoding in Encoding::LEGACY {
                                    ui.selectable_value(&mut chosen, encoding, encoding.label());
                                }
                            })
                            .response
                            .labelled_by(label);
                        if chosen != sub.encoding {
                            self.status = sub.set_encoding(chosen).err().map(Err);
                        }
                    } else {
                        ui.label(sub.encoding.label());
                    }
                    if sub.encoding != Encoding::Utf8 {
                        ui.checkbox(&mut self.utf8, "Convert to UTF-8");
                    }
                });
                ui.end_row();

                let label = ui.label("Shift");
                ui.horizontal(|ui| {
                    for (text, step) in [("-1 s", -1.0), ("-0.1 s", -0.1)] {
                        if ui.button(text).clicked() {
                            self.shift += step;
                        }
                    }
                    ui.add(
                        egui::DragValue::new(&mut self.shift)
                            .speed(0.05)
                            .max_decimals(3)
                            .range(-MAX_SHIFT_SECONDS..=MAX_SHIFT_SECONDS)
                            .custom_parser(|s| s.trim().replace(',', ".").parse().ok())
                            .suffix(" s"),
                    )
                    .labelled_by(label.id)
                    .on_hover_text("Click to type, or drag. Negative values show subtitles earlier.");
                    for (text, step) in [("+0.1 s", 0.1), ("+1 s", 1.0)] {
                        if ui.button(text).clicked() {
                            self.shift += step;
                        }
                    }
                    if ui.button("Reset").clicked() {
                        self.shift = 0.0;
                    }
                });
                ui.end_row();

                ui.checkbox(&mut self.convert_fps, "Convert FPS");
                ui.add_enabled_ui(self.convert_fps, |ui| {
                    ui.horizontal(|ui| {
                        fps_input(ui, "from", &mut self.fps.0);
                        fps_input(ui, "to", &mut self.fps.1);
                    });
                });
                ui.end_row();
            });
    }

    fn show_preview(&self, ui: &mut egui::Ui) {
        let Some((sub, _)) = &self.file else { return };
        let edit = self.edit();
        ui.label(RichText::new(format!("{} subtitles: original start, new start, text", sub.cues.len())).weak());
        let height = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show_rows(ui, height, sub.cues.len(), |ui, rows| {
                for cue in &sub.cues[rows] {
                    ui.horizontal(|ui| {
                        let start = edit.retime(cue.start);
                        ui.label(RichText::new(format_ms(cue.start)).monospace().weak());
                        let new = RichText::new(format_ms(start)).monospace();
                        ui.label(if start < 0 {
                            new.color(ui.visuals().error_fg_color)
                        } else {
                            new.strong()
                        });
                        ui.add(egui::Label::new(&cue.text).truncate());
                    });
                }
            });
    }
}

impl AudioTab {
    fn probed(&mut self, result: Result<Media, String>) {
        self.probing = None;
        match result {
            Ok(media) => {
                self.keep = vec![true; media.tracks.len()];
                self.default = media.tracks.iter().position(|t| t.is_default).unwrap_or(0);
                self.first_default = self.default;
                self.media = Some(media);
            }
            Err(e) => self.status = Some(Err(e)),
        }
    }

    fn selection(&self) -> Selection {
        Selection {
            keep: (0..self.keep.len()).filter(|&i| self.keep[i]).collect(),
            default: self.default,
        }
    }

    /// Whether saving would give a different file.
    fn is_changed(&self, output: &Path) -> bool {
        let mut tracks = self.media.iter().flat_map(|m| m.tracks.iter().enumerate());
        self.keep.contains(&false) || stores_default(output) && tracks.any(|(i, t)| t.is_default != (i == self.default))
    }

    /// Whether the user chose another default track, rather than removed the old one.
    fn wants_default(&self) -> bool {
        self.default != self.first_default && self.keep.get(self.first_default) == Some(&true)
    }

    fn show_tracks(&mut self, ui: &mut egui::Ui) {
        let Some(media) = &self.media else { return };
        if media.tracks.is_empty() {
            return;
        }
        ui.label("Choose which tracks to keep and which one plays by default. Nothing is re-encoded.");
        ui.add_space(6.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("tracks")
                .num_columns(3)
                .striped(true)
                .spacing([24.0, 8.0])
                .show(ui, |ui| {
                    for heading in ["Keep", "Default", "Track"] {
                        ui.strong(heading);
                    }
                    ui.end_row();
                    for (i, track) in media.tracks.iter().enumerate() {
                        let n = i + 1;
                        ui.checkbox(&mut self.keep[i], format!("#{n}"));
                        let radio = ui.add_enabled(
                            self.keep[i],
                            egui::RadioButton::new(self.default == i, format!("Play #{n}")),
                        );
                        if radio.clicked() {
                            self.default = i;
                        }
                        ui.label(track.to_string());
                        ui.end_row();
                    }
                });
        });
        // Removing the default track moves the flag to the first one left.
        if !self.keep[self.default]
            && let Some(first) = self.keep.iter().position(|&k| k)
        {
            self.default = first;
        }
    }
}

fn fps_input(ui: &mut egui::Ui, name: &str, fps: &mut f64) {
    let label = ui.label(name).id;
    ui.add(
        egui::DragValue::new(fps)
            .speed(0.01)
            .max_decimals(3)
            .range(MIN_FPS..=MAX_FPS),
    )
    .labelled_by(label);
    egui::ComboBox::from_id_salt(name)
        .selected_text("Presets")
        .width(80.0)
        .show_ui(ui, |ui| {
            for (_, label) in FPS_PRESETS {
                if ui.button(label).clicked() {
                    *fps = label.parse().unwrap_or(*fps);
                }
            }
        })
        .response
        .labelled_by(label);
}

/// Returns true when "Open" was clicked.
fn file_row(ui: &mut egui::Ui, path: Option<&Path>, hint: &str, enabled: bool) -> bool {
    let clicked = ui.horizontal(|ui| {
        let clicked = ui.add_enabled(enabled, egui::Button::new("Open…")).clicked();
        let text = match path {
            Some(p) => RichText::new(p.display().to_string()).strong(),
            None => RichText::new(hint).weak(),
        };
        ui.add(egui::Label::new(text).truncate());
        clicked
    });
    ui.add_space(8.0);
    clicked.inner
}

/// Returns whether "Change" and the save button were clicked.
fn output_row(ui: &mut egui::Ui, output: &Path, ready: bool, save: &str) -> (bool, bool) {
    ui.add_space(6.0);
    let clicked = ui.horizontal(|ui| {
        let exists = output.is_file();
        let text = if exists { "Replace existing file" } else { save };
        let save = ui
            .add_enabled(ready, egui::Button::new(RichText::new(text).strong()))
            .clicked();
        let change = ui.button("Change…").clicked();
        ui.add(egui::Label::new(output.display().to_string()).truncate());
        (change, save)
    });
    clicked.inner
}

fn show_status(ui: &mut egui::Ui, status: &Status) {
    ui.add_space(2.0);
    match status {
        Some(Ok(text)) => {
            let green = if ui.visuals().dark_mode {
                Color32::LIGHT_GREEN
            } else {
                Color32::DARK_GREEN
            };
            ui.colored_label(green, text);
        }
        Some(Err(text)) => {
            ui.colored_label(ui.visuals().error_fg_color, text);
        }
        None => {
            ui.label("");
        }
    }
    ui.add_space(4.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_save_dialog_does_not_name_another_file() {
        let sample = Path::new("tests/data/sample.srt");
        let mut app = App::new(&egui::Context::default(), Some(sample.into()));
        for (input, expected) in [
            ("old.srt", None),
            ("tests/data/sample.srt", Some(PathBuf::from("new.srt"))),
        ] {
            let (tab, output) = (Tab::Subtitles, PathBuf::from("new.srt"));
            let input = input.into();
            app.tx.send(Msg::Output { tab, input, output }).unwrap();
            app.receive();
            assert_eq!(app.subs.output, expected);
        }
    }
}
