//! Fix `.srt` subtitles and manage audio tracks. The CLI and the GUI share these modules.

mod atomic_file;
pub mod audio;
pub mod cli;
pub mod encoding;
pub mod gui;
mod state;
pub mod subtitle;
mod system_theme;

use std::path::{Path, PathBuf};

/// Refuse to write over the input, a directory or (unless allowed) an existing file.
pub fn check_output(input: &Path, output: &Path, overwrite: bool) -> Result<(), String> {
    if output.as_os_str().is_empty() {
        return Err("Output path is empty.".into());
    }
    if output.is_dir() {
        return Err(format!("Output path '{}' is a directory.", output.display()));
    }
    if let (Ok(a), Ok(b)) = (input.canonicalize(), output.canonicalize())
        && a == b
    {
        return Err("Output file cannot be the same as the input file.".into());
    }
    if output.exists() && !overwrite {
        return Err(format!("Output file '{}' already exists.", output.display()));
    }
    Ok(())
}

/// `movie.mkv` + `modified` -> `movie_modified.mkv`
pub fn with_suffix(input: &Path, suffix: &str, default_ext: &str) -> PathBuf {
    let mut name = input.file_stem().unwrap_or_default().to_os_string();
    name.push(format!("_{suffix}."));
    name.push(input.extension().unwrap_or(default_ext.as_ref()));
    input.with_file_name(name)
}
