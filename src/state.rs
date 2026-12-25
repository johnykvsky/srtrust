//! What the window remembers between runs: its size, in a JSON file.

use crate::atomic_file;
use eframe::egui::{Context, ViewportBuilder};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};
use std::{env, fs, io};

/// For what the app remembers: `~/.local/state/<app>`.
pub fn state_folder(app: &str) -> PathBuf {
    folder(env::var_os("XDG_STATE_HOME"), ".local/state").join(app)
}

fn folder(chosen: Option<std::ffi::OsString>, usual: &str) -> PathBuf {
    chosen
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(usual))
}

/// A JSON file and its content. The type needs `#[serde(default)]`, so that old
/// files still load after a field was added.
pub struct Stored<T> {
    path: PathBuf,
    pub value: T,
}

impl<T: Default + Serialize + DeserializeOwned> Stored<T> {
    /// Also returns what is wrong with the file. Then the defaults are used, and
    /// `change` leaves the file alone until it is repaired.
    pub fn load(path: PathBuf) -> (Self, Option<String>) {
        let (value, problem) = match read(&path) {
            Ok(value) => (value, None),
            Err(problem) => (T::default(), Some(problem)),
        };
        (Self { path, value }, problem)
    }

    /// Starts from the file, so that edits made by hand are not lost. The change
    /// applies to the running app even if it cannot be saved.
    pub fn change(&mut self, change: impl FnOnce(&mut T)) -> Result<(), String> {
        let current = read(&self.path);
        let result = current.map(|value| self.value = value);
        change(&mut self.value);
        result?;
        write(&self.path, &self.value).map_err(|e| format!("{}: {e}", self.path.display()))
    }

    /// For state, which nobody repairs by hand: keeps a broken file under
    /// another name, so that the app can go on saving.
    pub fn set_aside(&self) {
        let _ = fs::rename(&self.path, self.path.with_extension("json.broken"));
    }
}

fn read<T: Default + DeserializeOwned>(path: &Path) -> Result<T, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn write<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let text = serde_json::to_string_pretty(value)? + "\n";
    atomic_file::write(path, text.as_bytes())
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub window: WindowSize,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSize {
    width: f32,
    height: f32,
    maximized: bool,
}

impl Default for WindowSize {
    fn default() -> Self {
        Self {
            width: 820.0,
            height: 640.0,
            maximized: false,
        }
    }
}

impl WindowSize {
    pub fn apply(self, window: ViewportBuilder) -> ViewportBuilder {
        window
            .with_inner_size([self.width, self.height])
            .with_maximized(self.maximized)
    }

    /// Call while the window is visible.
    pub fn remember(&mut self, ctx: &Context) {
        self.maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        // The size to go back to is the one from before.
        if !self.maximized {
            let size = ctx.viewport_rect().size() * ctx.zoom_factor();
            (self.width, self.height) = (size.x, size.y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct Sample {
        a: u32,
        b: u32,
    }

    #[test]
    fn keeps_edits_made_by_hand() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/settings.json");
        let (mut file, problem) = Stored::<Sample>::load(path.clone());
        assert!(problem.is_none(), "no file yet");
        file.change(|s| s.a = 1).unwrap();
        fs::write(&path, r#"{"b": 5}"#).unwrap();
        file.change(|s| s.a = 2).unwrap();
        assert_eq!(Stored::<Sample>::load(path).0.value, Sample { a: 2, b: 5 });
    }

    #[test]
    fn never_overwrites_a_broken_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "{oops").unwrap();
        let (mut file, problem) = Stored::<Sample>::load(path.clone());
        assert!(problem.unwrap().contains("settings.json"));
        assert!(file.change(|s| s.a = 1).is_err());
        assert_eq!(file.value.a, 1, "still applies");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{oops");

        file.set_aside();
        file.change(|s| s.a = 2).unwrap();
        let kept = dir.path().join("settings.json.broken");
        assert_eq!(fs::read_to_string(kept).unwrap(), "{oops");
        assert_eq!(Stored::<Sample>::load(path).0.value.a, 2);
    }

    #[test]
    fn ignores_folders_that_are_not_absolute() {
        let home = PathBuf::from(env::var_os("HOME").unwrap_or_default());
        assert_eq!(folder(Some("/x".into()), ".config"), Path::new("/x"));
        assert_eq!(folder(Some("".into()), ".config"), home.join(".config"));
        assert_eq!(folder(None, ".config"), home.join(".config"));
    }
}
