//! Kitty graphics with Unicode placeholders, drawn the same way for every
//! terminal that shows the pane.
//!
//! An image is sent once with its size in cells (`c`, `r`) as a virtual
//! placement (`U=1`), and the TUI fills those cells with `U+10EEEE`, each
//! carrying its row and column. Every terminal scales the image to its own
//! cells: a tmux session seen from a kitty window and from a phone shows it
//! right on both, with nothing to re-encode when the other one is used.
//! ratatui-image leaves the size out, so each terminal would size the image
//! from its own pixel cells instead.
//!
//! - https://sw.kovidgoyal.net/kitty/graphics-protocol/#unicode-placeholders

use std::io::{Cursor, Write};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use base64::Engine as _;
use image::{imageops::FilterType, DynamicImage, ImageFormat};
use ratatui::{buffer::Buffer, layout::Rect, style::Color};

/// Commands for the terminal, written after the next frame.
static PENDING: Mutex<String> = Mutex::new(String::new());

/// Image ids, which the placeholder cells carry as their 24-bit colour.
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// The largest payload of one graphics command.
const CHUNK: usize = 4096;

const PLACEHOLDER: char = '\u{10EEEE}';

/// How an image fills the area it is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// As large as fits, but never larger than the image itself.
    Shrink,
    /// As large as fits.
    Fill,
}

/// An image drawn with Unicode placeholders.
pub struct KittyImage {
    image: DynamicImage,
    placed: Option<Placed>,
}

/// The image as the terminals have it.
struct Placed {
    id: u32,
    cols: u16,
    rows: u16,
}

impl KittyImage {
    pub fn new(image: DynamicImage) -> Self {
        Self {
            image,
            placed: None,
        }
    }

    /// Fill `area` (from its top left corner) with the image's placeholder
    /// cells, sending the image first if the terminals do not have it at
    /// this size. `cell` is a cell's size in pixels, for the aspect ratio.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer, cell: (u16, u16), fit: Fit) {
        let (cols, rows, scale) = cells(
            (self.image.width(), self.image.height()),
            (area.width, area.height),
            cell,
            fit,
        );
        if cols == 0 || rows == 0 {
            return;
        }
        let current = self
            .placed
            .as_ref()
            .map(|placed| (placed.cols, placed.rows));
        if current != Some((cols, rows)) {
            self.forget();
            let id = next_id();
            queue(&transmit(&self.image, id, (cols, rows), cell, scale));
            self.placed = Some(Placed { id, cols, rows });
        }
        let Some(placed) = self.placed.as_ref() else {
            return;
        };
        let [_, r, g, b] = placed.id.to_be_bytes();
        let color = Color::Rgb(r, g, b);
        for y in 0..rows {
            for x in 0..cols {
                if let Some(cell) = buf.cell_mut((area.x + x, area.y + y)) {
                    cell.set_symbol(&placeholder(y, x)).set_fg(color);
                }
            }
        }
    }

    /// Send the image again on the next render, for terminals that did not
    /// see it the first time (a tmux client that attached since).
    pub fn resend(&mut self) {
        self.forget();
    }

    fn forget(&mut self) {
        if let Some(placed) = self.placed.take() {
            queue(&delete(placed.id));
        }
    }
}

impl Drop for KittyImage {
    fn drop(&mut self) {
        self.forget();
    }
}

/// Write the commands queued since the last call.
pub fn flush(out: &mut impl Write) -> std::io::Result<()> {
    let pending = std::mem::take(&mut *PENDING.lock().unwrap_or_else(|e| e.into_inner()));
    if !pending.is_empty() {
        out.write_all(pending.as_bytes())?;
        out.flush()?;
    }
    Ok(())
}

fn queue(commands: &str) {
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_str(commands);
}

fn next_id() -> u32 {
    // 24 bits, never 0: the id is the placeholders' foreground colour.
    loop {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed) & 0x00ff_ffff;
        if id != 0 {
            return id;
        }
    }
}

/// The cells an image of `image` pixels takes in an area of `area` cells,
/// and the scale it is drawn at.
fn cells(image: (u32, u32), area: (u16, u16), cell: (u16, u16), fit: Fit) -> (u16, u16, f64) {
    if image.0 == 0 || image.1 == 0 || area.0 == 0 || area.1 == 0 {
        return (0, 0, 0.0);
    }
    let (cell_width, cell_height) = (f64::from(cell.0.max(1)), f64::from(cell.1.max(1)));
    let (width, height) = (f64::from(image.0), f64::from(image.1));
    let max = DIACRITICS.len() as u16;
    let (area_width, area_height) = (area.0.min(max), area.1.min(max));
    let mut scale = (f64::from(area_width) * cell_width / width)
        .min(f64::from(area_height) * cell_height / height);
    if fit == Fit::Shrink {
        scale = scale.min(1.0);
    }
    let count = |pixels: f64, cell: f64, limit: u16| {
        ((pixels * scale / cell).ceil() as u16).clamp(1, limit)
    };
    (
        count(width, cell_width, area_width),
        count(height, cell_height, area_height),
        scale,
    )
}

/// A placeholder cell for row `row`, column `col` of the image.
fn placeholder(row: u16, col: u16) -> String {
    [
        PLACEHOLDER,
        DIACRITICS[usize::from(row)],
        DIACRITICS[usize::from(col)],
    ]
    .into_iter()
    .collect()
}

/// The commands that send `image` as id `id` with a virtual placement of
/// `cols` by `rows` cells, drawn at `scale`. The image sent fills those
/// cells exactly, the rest transparent: a terminal stretches an image to
/// its cells, and the cells are rounded up, so a small image would come out
/// larger than `scale` by a different amount for every size.
fn transmit(
    image: &DynamicImage,
    id: u32,
    (cols, rows): (u16, u16),
    cell: (u16, u16),
    scale: f64,
) -> String {
    let (width, height) = (
        u32::from(cols) * u32::from(cell.0.max(1)),
        u32::from(rows) * u32::from(cell.1.max(1)),
    );
    let image = boxed(image, (width, height), scale);
    let mut png = Vec::new();
    if DynamicImage::ImageRgba8(image)
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .is_err()
    {
        return String::new();
    }
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    let chunks: Vec<&str> = data
        .as_bytes()
        .chunks(CHUNK)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
        .collect();
    let mut out = String::new();
    for (i, chunk) in chunks.iter().enumerate() {
        let more = u8::from(i + 1 < chunks.len());
        let control = if i == 0 {
            format!("a=T,U=1,q=2,f=100,i={id},c={cols},r={rows},m={more}")
        } else {
            format!("m={more}")
        };
        out.push_str(&command(&format!("{control};{chunk}")));
    }
    out
}

/// `image` at `scale`, at most `size`, in the top left corner of a
/// transparent canvas of `size` pixels.
fn boxed(image: &DynamicImage, size: (u32, u32), scale: f64) -> image::RgbaImage {
    let scaled = |pixels: u32, limit: u32| {
        ((f64::from(pixels) * scale).round() as u32).clamp(1, limit.max(1))
    };
    let (width, height) = (
        scaled(image.width(), size.0),
        scaled(image.height(), size.1),
    );
    let image = if (width, height) == (image.width(), image.height()) {
        image.to_rgba8()
    } else {
        image
            .resize_exact(width, height, FilterType::Triangle)
            .to_rgba8()
    };
    let mut canvas = image::RgbaImage::new(size.0.max(1), size.1.max(1));
    image::imageops::replace(&mut canvas, &image, 0, 0);
    canvas
}

fn delete(id: u32) -> String {
    command(&format!("a=d,d=I,q=2,i={id}"))
}

/// One graphics command, through tmux's passthrough inside tmux.
fn command(body: &str) -> String {
    if std::env::var_os("TMUX").is_some() {
        format!("\x1bPtmux;\x1b\x1b_G{body}\x1b\x1b\\\x1b\\")
    } else {
        format!("\x1b_G{body}\x1b\\")
    }
}

/// The combining characters for the row and column numbers 0, 1, ...
/// From https://sw.kovidgoyal.net/kitty/_downloads/1792bad15b12979994cd6ecc54c967a6/rowcolumn-diacritics.txt
#[rustfmt::skip]
const DIACRITICS: [char; 297] = [
    '\u{0305}', '\u{030d}', '\u{030e}', '\u{0310}', '\u{0312}', '\u{033d}', '\u{033e}', '\u{033f}',
    '\u{0346}', '\u{034a}', '\u{034b}', '\u{034c}', '\u{0350}', '\u{0351}', '\u{0352}', '\u{0357}',
    '\u{035b}', '\u{0363}', '\u{0364}', '\u{0365}', '\u{0366}', '\u{0367}', '\u{0368}', '\u{0369}',
    '\u{036a}', '\u{036b}', '\u{036c}', '\u{036d}', '\u{036e}', '\u{036f}', '\u{0483}', '\u{0484}',
    '\u{0485}', '\u{0486}', '\u{0487}', '\u{0592}', '\u{0593}', '\u{0594}', '\u{0595}', '\u{0597}',
    '\u{0598}', '\u{0599}', '\u{059c}', '\u{059d}', '\u{059e}', '\u{059f}', '\u{05a0}', '\u{05a1}',
    '\u{05a8}', '\u{05a9}', '\u{05ab}', '\u{05ac}', '\u{05af}', '\u{05c4}', '\u{0610}', '\u{0611}',
    '\u{0612}', '\u{0613}', '\u{0614}', '\u{0615}', '\u{0616}', '\u{0617}', '\u{0657}', '\u{0658}',
    '\u{0659}', '\u{065a}', '\u{065b}', '\u{065d}', '\u{065e}', '\u{06d6}', '\u{06d7}', '\u{06d8}',
    '\u{06d9}', '\u{06da}', '\u{06db}', '\u{06dc}', '\u{06df}', '\u{06e0}', '\u{06e1}', '\u{06e2}',
    '\u{06e4}', '\u{06e7}', '\u{06e8}', '\u{06eb}', '\u{06ec}', '\u{0730}', '\u{0732}', '\u{0733}',
    '\u{0735}', '\u{0736}', '\u{073a}', '\u{073d}', '\u{073f}', '\u{0740}', '\u{0741}', '\u{0743}',
    '\u{0745}', '\u{0747}', '\u{0749}', '\u{074a}', '\u{07eb}', '\u{07ec}', '\u{07ed}', '\u{07ee}',
    '\u{07ef}', '\u{07f0}', '\u{07f1}', '\u{07f3}', '\u{0816}', '\u{0817}', '\u{0818}', '\u{0819}',
    '\u{081b}', '\u{081c}', '\u{081d}', '\u{081e}', '\u{081f}', '\u{0820}', '\u{0821}', '\u{0822}',
    '\u{0823}', '\u{0825}', '\u{0826}', '\u{0827}', '\u{0829}', '\u{082a}', '\u{082b}', '\u{082c}',
    '\u{082d}', '\u{0951}', '\u{0953}', '\u{0954}', '\u{0f82}', '\u{0f83}', '\u{0f86}', '\u{0f87}',
    '\u{135d}', '\u{135e}', '\u{135f}', '\u{17dd}', '\u{193a}', '\u{1a17}', '\u{1a75}', '\u{1a76}',
    '\u{1a77}', '\u{1a78}', '\u{1a79}', '\u{1a7a}', '\u{1a7b}', '\u{1a7c}', '\u{1b6b}', '\u{1b6d}',
    '\u{1b6e}', '\u{1b6f}', '\u{1b70}', '\u{1b71}', '\u{1b72}', '\u{1b73}', '\u{1cd0}', '\u{1cd1}',
    '\u{1cd2}', '\u{1cda}', '\u{1cdb}', '\u{1ce0}', '\u{1dc0}', '\u{1dc1}', '\u{1dc3}', '\u{1dc4}',
    '\u{1dc5}', '\u{1dc6}', '\u{1dc7}', '\u{1dc8}', '\u{1dc9}', '\u{1dcb}', '\u{1dcc}', '\u{1dd1}',
    '\u{1dd2}', '\u{1dd3}', '\u{1dd4}', '\u{1dd5}', '\u{1dd6}', '\u{1dd7}', '\u{1dd8}', '\u{1dd9}',
    '\u{1dda}', '\u{1ddb}', '\u{1ddc}', '\u{1ddd}', '\u{1dde}', '\u{1ddf}', '\u{1de0}', '\u{1de1}',
    '\u{1de2}', '\u{1de3}', '\u{1de4}', '\u{1de5}', '\u{1de6}', '\u{1dfe}', '\u{20d0}', '\u{20d1}',
    '\u{20d4}', '\u{20d5}', '\u{20d6}', '\u{20d7}', '\u{20db}', '\u{20dc}', '\u{20e1}', '\u{20e7}',
    '\u{20e9}', '\u{20f0}', '\u{2cef}', '\u{2cf0}', '\u{2cf1}', '\u{2de0}', '\u{2de1}', '\u{2de2}',
    '\u{2de3}', '\u{2de4}', '\u{2de5}', '\u{2de6}', '\u{2de7}', '\u{2de8}', '\u{2de9}', '\u{2dea}',
    '\u{2deb}', '\u{2dec}', '\u{2ded}', '\u{2dee}', '\u{2def}', '\u{2df0}', '\u{2df1}', '\u{2df2}',
    '\u{2df3}', '\u{2df4}', '\u{2df5}', '\u{2df6}', '\u{2df7}', '\u{2df8}', '\u{2df9}', '\u{2dfa}',
    '\u{2dfb}', '\u{2dfc}', '\u{2dfd}', '\u{2dfe}', '\u{2dff}', '\u{a66f}', '\u{a67c}', '\u{a67d}',
    '\u{a6f0}', '\u{a6f1}', '\u{a8e0}', '\u{a8e1}', '\u{a8e2}', '\u{a8e3}', '\u{a8e4}', '\u{a8e5}',
    '\u{a8e6}', '\u{a8e7}', '\u{a8e8}', '\u{a8e9}', '\u{a8ea}', '\u{a8eb}', '\u{a8ec}', '\u{a8ed}',
    '\u{a8ee}', '\u{a8ef}', '\u{a8f0}', '\u{a8f1}', '\u{aab0}', '\u{aab2}', '\u{aab3}', '\u{aab7}',
    '\u{aab8}', '\u{aabe}', '\u{aabf}', '\u{aac1}', '\u{fe20}', '\u{fe21}', '\u{fe22}', '\u{fe23}',
    '\u{fe24}', '\u{fe25}', '\u{fe26}', '\u{10a0f}', '\u{10a38}', '\u{1d185}', '\u{1d186}', '\u{1d187}',
    '\u{1d188}', '\u{1d189}', '\u{1d1aa}', '\u{1d1ab}', '\u{1d1ac}', '\u{1d1ad}', '\u{1d242}', '\u{1d243}',
    '\u{1d244}',
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The cells only, without the scale.
    fn size(image: (u32, u32), area: (u16, u16), cell: (u16, u16), fit: Fit) -> (u16, u16) {
        let (cols, rows, _) = cells(image, area, cell, fit);
        (cols, rows)
    }

    #[test]
    fn a_small_image_keeps_its_size_when_shrinking() {
        // 40x60 pixels in 10x20 cells: 4 by 3, whatever room there is.
        assert_eq!(size((40, 60), (80, 20), (10, 20), Fit::Shrink), (4, 3));
        assert_eq!(size((40, 60), (80, 20), (10, 20), Fit::Fill), (27, 20));
    }

    #[test]
    fn a_large_image_is_fitted_into_the_area() {
        assert_eq!(size((1000, 100), (50, 10), (10, 20), Fit::Shrink), (50, 3));
        assert_eq!(size((100, 1000), (50, 10), (10, 20), Fit::Shrink), (2, 10));
        assert_eq!(size((100, 100), (0, 10), (10, 20), Fit::Shrink), (0, 0));
    }

    #[test]
    fn placeholders_carry_row_and_column() {
        assert_eq!(placeholder(0, 0), "\u{10EEEE}\u{305}\u{305}");
        assert_eq!(placeholder(2, 1), "\u{10EEEE}\u{30E}\u{30D}");
    }

    #[test]
    fn images_are_sent_with_their_cell_size() {
        let image = DynamicImage::new_rgba8(3, 2);
        let sent = transmit(&image, 7, (2, 1), (10, 20), 1.0);
        assert!(
            sent.contains("a=T,U=1,q=2,f=100,i=7,c=2,r=1,m=0;"),
            "{sent}"
        );
    }

    #[test]
    fn images_fill_their_cells_at_their_own_scale() {
        // 64x89 pixels in 14x28 cells round up to 5 by 4 cells: the label
        // stays 64x89 in the top left, the rest of the 70x112 is transparent,
        // so the terminal has nothing to stretch.
        let image = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            64,
            89,
            image::Rgba([0, 0, 0, 255]),
        ));
        let (cols, rows, scale) = cells((64, 89), (35, 30), (14, 28), Fit::Shrink);
        assert_eq!((cols, rows), (5, 4));
        let boxed = boxed(&image, (70, 112), scale);
        assert_eq!(boxed.dimensions(), (70, 112));
        assert_eq!(boxed.get_pixel(63, 88)[3], 255);
        assert_eq!(boxed.get_pixel(64, 88)[3], 0);
        assert_eq!(boxed.get_pixel(63, 89)[3], 0);
    }
}
