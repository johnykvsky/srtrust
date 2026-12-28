# srtrust

Fix `.srt` subtitles and manage audio tracks in video files, in a window or from the command line.

[![CI](https://github.com/johnykvsky/srtrust/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/johnykvsky/srtrust/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Rust 1.96+](https://img.shields.io/badge/rust-1.96%2B-orange)
![Platform: Linux](https://img.shields.io/badge/platform-Linux-lightgrey)
![GUI: egui](https://img.shields.io/badge/GUI-egui-blue)

![Screenshot](srtrust.png)

- **Subtitles:** shift timings, convert and detect frame rates, detect encodings and convert to UTF-8
- **Audio tracks:** choose which tracks to keep and which one is the default, without re-encoding

Audio features need `ffmpeg` and `ffprobe` in `PATH`. Subtitle features need nothing else.

## Download

[Releases](https://github.com/johnykvsky/srtrust/releases) have a build for x86-64, made on Ubuntu
24.04: it needs glibc 2.39 or newer, and OpenGL for the window. To install it for the current user,
with `~/.local/bin` in your `PATH`:

```bash
tar -xzf srtrust-*-linux-x86_64.tar.gz -C ~/.local --strip-components=1
update-desktop-database ~/.local/share/applications
```

## Build

```bash
make build      # target/release/srtrust
make install    # build and install to ~/.local, with a menu entry
make uninstall  # remove it again
make check      # formatting, clippy and tests, as in CI
make help       # all commands
```

## Window

```bash
srtrust               # empty window
srtrust movie.srt     # open a subtitle or video file
```

You can also drop a file on the window. It is dark or light like the desktop.

## Command line

```bash
srtrust sub movie.srt                                  # encoding and likely frame rate
srtrust sub movie.srt --shift -32 --fps 24 25 --utf8   # retime and convert
srtrust sub movie.srt --utf8 --encoding cp1252         # if the encoding is detected wrongly

srtrust audio info movie.mkv
srtrust audio set-default 2 movie.mkv                  # by number
srtrust audio set-default eng movie.mkv                # by language
srtrust audio keep --lang eng movie.mkv                # remove other languages
```

Results go to a new file next to the input. Use `-o FILE` to choose the name and `-y` to replace an existing file.

## Good to know

- Times like `00:00:20.000` or `0:00:20,000` are read too, and written the usual way: `00:00:20,000`.
  If a time can't be read, nothing is saved and you see its line number.
- AVI and TS files can't store which audio track is the default. Save as `.mkv` instead.
- Saving an MP4 as MKV turns its subtitles into SRT, and leaves out timecode tracks.
