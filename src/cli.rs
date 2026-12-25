//! Command line. Without a subcommand the GUI starts.

use crate::audio::{Media, Selection, check_default, stores_default};
use crate::encoding::Encoding;
use crate::subtitle::{Edit, Subtitle, parse_fps, parse_shift};
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Parser)]
#[command(
    version,
    about = "Fix .srt subtitles and manage audio tracks. Run without a command to open the window."
)]
#[command(args_conflicts_with_subcommands = true)]
struct Cli {
    /// Subtitle or video file to open in the window
    file: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Shift, convert or inspect a subtitle file
    Sub(SubArgs),
    /// Inspect or change audio tracks in a video (needs ffmpeg)
    #[command(subcommand)]
    Audio(AudioCmd),
}

#[derive(Args)]
struct Output {
    /// Output file [default: a descriptive name next to the input]
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Replace the output file if it exists
    #[arg(short = 'y', long)]
    overwrite: bool,
}

#[derive(Args)]
struct SubArgs {
    input: PathBuf,
    /// Move subtitles by this many seconds, e.g. -32, +5 or -1.5
    #[arg(short, long, value_name = "SECONDS", allow_hyphen_values = true, value_parser = parse_shift)]
    shift: Option<i64>,
    /// Convert between frame rates, e.g. --fps 24 25
    #[arg(long, num_args = 2, value_names = ["FROM", "TO"], allow_hyphen_values = true, value_parser = parse_fps)]
    fps: Option<Vec<f64>>,
    /// Save as UTF-8 without BOM
    #[arg(short, long)]
    utf8: bool,
    /// Show the likely frame rate
    #[arg(short, long)]
    detect_fps: bool,
    /// Input encoding, if it is detected wrongly
    #[arg(short, long, value_enum)]
    encoding: Option<Legacy>,
    #[command(flatten)]
    out: Output,
}

#[derive(Clone, Copy, ValueEnum)]
enum Legacy {
    Cp1250,
    #[value(name = "iso-8859-2")]
    Iso8859_2,
    Cp1252,
    Latin1,
}

#[derive(Subcommand)]
enum AudioCmd {
    /// List audio tracks
    Info { input: PathBuf },
    /// Make one track the default and keep all tracks
    SetDefault {
        /// Track number (from 1) or language code, e.g. 2 or eng
        track: String,
        input: PathBuf,
        #[command(flatten)]
        out: Output,
    },
    /// Remove all audio tracks except one language
    Keep {
        /// Language code
        #[arg(short, long, default_value = "eng")]
        lang: String,
        input: PathBuf,
        #[command(flatten)]
        out: Output,
    },
}

pub fn run() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        None => crate::gui::run(cli.file),
        Some(Cmd::Sub(args)) => sub(args),
        Some(Cmd::Audio(cmd)) => audio(cmd),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn sub(args: SubArgs) -> Result<(), String> {
    let fps = args.fps.map(|v| (v[0], v[1]));
    if let Some((from, to)) = fps
        && from == to
    {
        return Err(format!("Source and target FPS are identical ({from})."));
    }
    let mut sub = Subtitle::load(&args.input)?;
    if let Some(encoding) = args.encoding {
        sub.set_encoding(match encoding {
            Legacy::Cp1250 => Encoding::Cp1250,
            Legacy::Iso8859_2 => Encoding::Iso8859_2,
            Legacy::Cp1252 => Encoding::Cp1252,
            Legacy::Latin1 => Encoding::Latin1,
        })?;
    }
    let edit = Edit {
        shift_ms: args.shift,
        fps,
        utf8: args.utf8,
    };
    println!("{} subtitles, encoding: {}", sub.cues.len(), sub.encoding.label());
    if args.detect_fps || edit.is_empty() {
        println!("Likely frame rate: {}", sub.detect_fps());
    }
    if edit.is_empty() {
        return Ok(());
    }
    let output = args.out.output.unwrap_or_else(|| edit.default_output(&sub.path));
    sub.save(&edit, &output, args.out.overwrite).map_err(hint)?;
    println!("Done: {}.\nSaved to: {}", edit.describe(), output.display());
    Ok(())
}

fn hint(e: String) -> String {
    if e.ends_with("already exists.") {
        format!("{e} Use -y to replace it.")
    } else {
        e
    }
}

fn audio(cmd: AudioCmd) -> Result<(), String> {
    match cmd {
        AudioCmd::Info { input } => {
            list(&Media::probe(&input)?);
            Ok(())
        }
        AudioCmd::SetDefault { track, input, out } => {
            let media = Media::probe(&input)?;
            let default = match track.parse::<usize>() {
                Ok(0) => return Err("Track numbers start at 1.".into()),
                Ok(n) => n - 1,
                Err(_) => media.by_language(&track)?[0],
            };
            check_default(out.output.as_deref().unwrap_or(&input))?;
            let keep = (0..media.tracks.len()).collect();
            remux(&media, Selection { keep, default }, out)
        }
        AudioCmd::Keep { lang, input, out } => {
            let media = Media::probe(&input)?;
            let keep = media.by_language(&lang)?;
            let default = keep[0];
            remux(&media, Selection { keep, default }, out)
        }
    }
}

fn list(media: &Media) {
    println!("Audio tracks: {}", media.tracks.len());
    for (i, track) in media.tracks.iter().enumerate() {
        println!(
            "  #{} {track}{}",
            i + 1,
            if track.is_default { " [DEFAULT]" } else { "" }
        );
    }
}

fn remux(media: &Media, selection: Selection, out: Output) -> Result<(), String> {
    list(media);
    let output = out.output.unwrap_or_else(|| media.default_output());
    let terminal = std::io::stderr().is_terminal();
    // Ctrl+C must not leave an unfinished file as large as the video.
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let _ = ctrlc::set_handler(move || stop.store(true, Ordering::Relaxed));
    let result = media.remux(&selection, &output, out.overwrite, &cancel, |p| {
        if terminal {
            eprint!("\r{:3.0}%", p * 100.0);
            let _ = std::io::stderr().flush();
        }
    });
    if terminal {
        eprint!("\r    \r");
    }
    result.map_err(hint)?;
    let kept: Vec<String> = selection.keep.iter().map(|i| format!("#{}", i + 1)).collect();
    let default = if stores_default(&output) {
        format!(", default is #{}", selection.default + 1)
    } else {
        String::new()
    };
    println!(
        "Done: kept {}{default}.\nSaved to: {}",
        kept.join(", "),
        output.display()
    );
    Ok(())
}
