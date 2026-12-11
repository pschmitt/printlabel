//! Terminal output for the command line: images, prompts and fzf.

use std::io::{IsTerminal, Write};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use image::{DynamicImage, GenericImageView, GrayImage, Luma};

use crate::raster::to_gray;

pub fn color_enabled() -> bool {
    std::env::var_os("PRINTLABEL_FORCE_COLOR").is_some()
        || (std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none())
}

pub fn info(message: &str) {
    if color_enabled() {
        eprintln!("\x1b[32mINF\x1b[0m {message}");
    } else {
        eprintln!("INF {message}");
    }
}

pub fn warn(message: &str) {
    if color_enabled() {
        eprintln!("\x1b[33mWRN\x1b[0m {message}");
    } else {
        eprintln!("WRN {message}");
    }
}

/// A label with a thin grey frame, so its bounds show on a white terminal.
pub fn framed(image: &DynamicImage) -> DynamicImage {
    let gray = to_gray(image);
    let (w, h) = (gray.width() + 4, gray.height() + 4);
    let mut out = GrayImage::from_pixel(w, h, Luma([255]));
    for x in 0..w {
        for y in [0, h - 1] {
            out.put_pixel(x, y, Luma([150]));
        }
    }
    for y in 0..h {
        for x in [0, w - 1] {
            out.put_pixel(x, y, Luma([150]));
        }
    }
    image::imageops::replace(&mut out, &gray, 2, 2);
    DynamicImage::ImageLuma8(out)
}

/// Whether the terminal speaks the kitty graphics protocol and `kitten` is
/// there to send images (it also handles tmux passthrough).
pub fn kitty_graphics() -> bool {
    let kitty = std::env::var_os("KITTY_WINDOW_ID").is_some()
        || std::env::var("TERM").is_ok_and(|t| t.contains("kitty"))
        || std::env::var_os("PRINTLABEL_FORCE_KITTY").is_some();
    kitty && on_path("kitten")
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

/// The framed label, scaled up (nearest neighbour, so it stays crisp) to
/// about `height` px, as a temporary PNG.
fn temp_png(image: &DynamicImage, height: u32) -> Option<tempfile_path::TempPng> {
    let framed = framed(image);
    let factor = (height / framed.height().max(1)).clamp(1, 8);
    let scaled = framed.resize(
        framed.width() * factor,
        framed.height() * factor,
        image::imageops::FilterType::Nearest,
    );
    tempfile_path::TempPng::write(&scaled)
}

mod tempfile_path {
    use std::path::{Path, PathBuf};

    /// A PNG in the temp directory, deleted on drop.
    pub struct TempPng(PathBuf);

    impl TempPng {
        pub fn write(image: &image::DynamicImage) -> Option<Self> {
            let path = std::env::temp_dir().join(format!(
                "printlabel-preview-{}-{:?}.png",
                std::process::id(),
                std::thread::current().id()
            ));
            image
                .save_with_format(&path, image::ImageFormat::Png)
                .ok()?;
            Some(Self(path))
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempPng {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// Show an image in the terminal: kitty graphics (also inside tmux) when
/// available, else iTerm, sixel or block characters.
pub fn show_image(image: &DynamicImage) {
    if !std::io::stdout().is_terminal() {
        return;
    }
    if kitty_graphics() {
        if let Some(png) = temp_png(image, 200) {
            let shown = Command::new("kitten")
                .args([
                    "icat",
                    "--stdin=no",
                    "--align=left",
                    "--transfer-mode=stream",
                ])
                .arg(png.path())
                .status()
                .is_ok_and(|s| s.success());
            if shown {
                println!();
                return;
            }
        }
    }
    let (cols, _) = terminal_size();
    // Labels are small: show them about 3x, but never wider than the terminal.
    let width = (image.width() / 3).clamp(20, u32::from(cols.saturating_sub(2)).max(20));
    let config = viuer::Config {
        absolute_offset: false,
        width: Some(width),
        ..Default::default()
    };
    let _ = viuer::print(&framed(image), &config);
}

/// Show an image in an fzf preview window below `top` lines of text: kitty
/// graphics when available, else half blocks.
pub fn show_image_in_fzf(image: &DynamicImage, top: u16) {
    let cols: u16 = std::env::var("FZF_PREVIEW_COLUMNS")
        .ok()
        .and_then(|c| c.parse().ok())
        .unwrap_or(60);
    let lines: u16 = std::env::var("FZF_PREVIEW_LINES")
        .ok()
        .and_then(|c| c.parse().ok())
        .unwrap_or(20);
    if kitty_graphics() {
        if let Some(png) = temp_png(image, 200) {
            let place = format!(
                "--place={cols}x{}@0x{top}",
                lines.saturating_sub(top).max(1)
            );
            let shown = Command::new("kitten")
                .args([
                    "icat",
                    "--clear",
                    "--stdin=no",
                    "--transfer-mode=memory",
                    "--unicode-placeholder",
                    &place,
                ])
                .arg(png.path())
                .status()
                .is_ok_and(|s| s.success());
            if shown {
                return;
            }
        }
    }
    print!("{}", halfblocks(image, u32::from(cols.saturating_sub(1))));
}

pub fn terminal_size() -> (u16, u16) {
    let mut ws = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ fills the winsize struct.
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0;
    if ok && ws.ws_col > 0 {
        (ws.ws_col, ws.ws_row)
    } else {
        (80, 24)
    }
}

/// A black-and-white image as half-block characters, `cols` wide. Works in
/// any terminal and in fzf previews.
pub fn halfblocks(image: &DynamicImage, cols: u32) -> String {
    let (w, h) = image.dimensions();
    let cols = cols.max(1).min(w.max(1));
    let rows = ((h as f32 * cols as f32 / w.max(1) as f32) / 2.0)
        .ceil()
        .max(1.0) as u32;
    let small = image::imageops::resize(
        &to_gray(image),
        cols,
        rows * 2,
        image::imageops::FilterType::Triangle,
    );
    let mut out = String::new();
    for row in 0..rows {
        for col in 0..cols {
            let top = small.get_pixel(col, row * 2).0[0] < 128;
            let bottom = small.get_pixel(col, row * 2 + 1).0[0] < 128;
            out.push(match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push('\n');
    }
    out
}

pub fn confirm(question: &str) -> bool {
    eprint!("{question} [y/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).is_ok() && answer.trim().eq_ignore_ascii_case("y")
}

/// Let the user pick one of `lines` with fzf; returns its index.
pub fn fzf_pick(
    lines: &[String],
    prompt: &str,
    preview: Option<&str>,
    query: Option<&str>,
) -> Result<Option<usize>> {
    let mut command = Command::new("fzf");
    command
        .args([
            "--delimiter",
            "\t",
            "--with-nth",
            "2..",
            "--no-sort",
            "--ansi",
        ])
        .arg(format!("--prompt={prompt}> "))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    if let Some(preview) = preview {
        command.args(["--preview", preview, "--preview-window", "right:50%:wrap"]);
    }
    if let Some(query) = query {
        command.args(["--query", query]);
    }
    let mut child = command
        .spawn()
        .context("fzf is required to choose between several matches")?;
    if let Some(mut stdin) = child.stdin.take() {
        for (i, line) in lines.iter().enumerate() {
            writeln!(stdin, "{i}\t{line}")?;
        }
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split('\t')
        .next()
        .and_then(|i| i.trim().parse().ok()))
}
