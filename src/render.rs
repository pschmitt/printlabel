//! Label layouts. Every label is a greyscale image, black ink on white: its
//! height runs across the tape (at most 128 px, 180 dpi), its width along it.

use std::path::{Path, PathBuf};
use std::process::Command;

use ab_glyph::{point, Font, FontArc, PxScale, ScaleFont};
use anyhow::{anyhow, bail, Context, Result};
use image::{imageops, GrayImage, Luma};
use qrcode::{Color, EcLevel, QrCode};

use crate::icons;

const WHITE: Luma<u8> = Luma([255]);
pub const DPI: f32 = 180.0;
/// Dots across the print head.
const HEAD_PX: u32 = 128;

pub fn mm(value: f32) -> f32 {
    value * DPI / 25.4
}

/// The fonts labels use: a regular sans for most labels, a condensed bold
/// one for cable labels.
#[derive(Clone)]
pub struct Fonts {
    pub regular: FontArc,
    pub bold_condensed: FontArc,
}

impl Fonts {
    /// `font` (--font / PRINTLABEL_FONT) is a font file or a fontconfig
    /// pattern such as "Fira Sans:bold" and is used for every label. Without
    /// it: DejaVu from PRINTLABEL_FONT_DIR (set by the Nix package), else
    /// fontconfig's sans.
    pub fn load(font: Option<&str>) -> Result<Self> {
        if let Some(font) = font.map(str::trim).filter(|f| !f.is_empty()) {
            let regular = load_font(&resolve_font(font)?)?;
            return Ok(Self {
                bold_condensed: regular.clone(),
                regular,
            });
        }

        let font_dir = std::env::var_os("PRINTLABEL_FONT_DIR").map(PathBuf::from);
        let from_dir = |name: &str| {
            font_dir
                .as_ref()
                .map(|d| d.join(name))
                .filter(|p| p.is_file())
        };
        let regular_path = from_dir("DejaVuSans.ttf")
            .or_else(|| fc_match("sans").map(|(path, _)| path))
            .ok_or_else(|| anyhow!("no font found: install DejaVu fonts or pass --font"))?;
        let regular = load_font(&regular_path)?;
        let bold_condensed = match from_dir("DejaVuSansCondensed-Bold.ttf")
            .or_else(|| fc_match("DejaVu Sans Condensed:bold").map(|(path, _)| path))
        {
            Some(path) => load_font(&path)?,
            None => regular.clone(),
        };
        Ok(Self {
            regular,
            bold_condensed,
        })
    }
}

/// A font file path, or a fontconfig pattern ("Family", "Family:bold",
/// "Family:style=Condensed Bold") that must name an installed family.
pub fn resolve_font(font: &str) -> Result<PathBuf> {
    let path = Path::new(font);
    if path.is_file() {
        return Ok(path.to_path_buf());
    }
    let (file, family) =
        fc_match(font).ok_or_else(|| anyhow!("font '{font}' not found (fontconfig: fc-match)"))?;
    let wanted = font.split(':').next().unwrap_or("").trim().to_lowercase();
    let families: Vec<String> = family.split(',').map(|f| f.trim().to_lowercase()).collect();
    if !wanted.is_empty() && !families.contains(&wanted) {
        bail!(
            "font '{font}' is not installed (fontconfig would use {family}); see printlabel fonts"
        );
    }
    Ok(file)
}

/// The file and family list fontconfig picks for a pattern.
fn fc_match(pattern: &str) -> Option<(PathBuf, String)> {
    let output = Command::new("fc-match")
        .args(["-f", "%{file}\n%{family}", pattern])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    let path = PathBuf::from(lines.next()?.trim());
    let family = lines.next().unwrap_or("").to_string();
    path.is_file().then_some((path, family))
}

/// Installed font families (fontconfig), sorted.
pub fn font_families() -> Result<Vec<String>> {
    let output = Command::new("fc-list")
        .args([":", "family"])
        .output()
        .map_err(|e| anyhow!("fc-list (fontconfig) is required to list fonts: {e}"))?;
    let mut families: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|l| l.split(',').next())
        .map(|f| f.trim().to_string())
        .filter(|f| !f.is_empty())
        .collect();
    families.sort_by_key(|f| f.to_lowercase());
    families.dedup();
    Ok(families)
}

fn load_font(path: &Path) -> Result<FontArc> {
    let bytes =
        std::fs::read(path).with_context(|| format!("cannot read font {}", path.display()))?;
    FontArc::try_from_vec(bytes).map_err(|_| anyhow!("{} is not a usable font", path.display()))
}

/// Scale for an em size in pixels (ImageMagick's pointsize at 72 dpi).
fn em(font: &FontArc, em_px: f32) -> PxScale {
    let units = font.units_per_em().unwrap_or(2048.0);
    PxScale::from(em_px * font.height_unscaled() / units)
}

struct Text<'a> {
    font: &'a FontArc,
    scale: PxScale,
}

impl Text<'_> {
    fn ascent(&self) -> f32 {
        self.font.as_scaled(self.scale).ascent()
    }

    fn line_height(&self) -> f32 {
        self.font.as_scaled(self.scale).height()
    }

    fn glyphs(&self, line: &str, x: f32, baseline: f32) -> Vec<ab_glyph::Glyph> {
        let scaled = self.font.as_scaled(self.scale);
        let mut caret = x;
        let mut previous = None;
        line.chars()
            .map(|c| {
                let id = scaled.glyph_id(c);
                if let Some(prev) = previous {
                    caret += scaled.kern(prev, id);
                }
                let glyph = id.with_scale_and_position(self.scale, point(caret, baseline));
                caret += scaled.h_advance(id);
                previous = Some(id);
                glyph
            })
            .collect()
    }

    fn width(&self, line: &str) -> f32 {
        let scaled = self.font.as_scaled(self.scale);
        self.glyphs(line, 0.0, 0.0)
            .last()
            .map_or(0.0, |g| g.position.x + scaled.h_advance(g.id))
    }

    /// Ink bounds of a line drawn at the origin: (min x, min y, max x, max y).
    fn ink_bounds(&self, line: &str) -> Option<(f32, f32, f32, f32)> {
        self.glyphs(line, 0.0, 0.0)
            .into_iter()
            .filter_map(|g| self.font.outline_glyph(g))
            .map(|o| o.px_bounds())
            .fold(None, |acc, b| {
                Some(match acc {
                    None => (b.min.x, b.min.y, b.max.x, b.max.y),
                    Some((x0, y0, x1, y1)) => (
                        x0.min(b.min.x),
                        y0.min(b.min.y),
                        x1.max(b.max.x),
                        y1.max(b.max.y),
                    ),
                })
            })
    }

    fn draw(&self, img: &mut GrayImage, line: &str, x: f32, baseline: f32) {
        for glyph in self.glyphs(line, x, baseline) {
            let Some(outlined) = self.font.outline_glyph(glyph) else {
                continue;
            };
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, coverage| {
                let px = bounds.min.x as i64 + i64::from(gx);
                let py = bounds.min.y as i64 + i64::from(gy);
                if px < 0 || py < 0 || px >= i64::from(img.width()) || py >= i64::from(img.height())
                {
                    return;
                }
                let pixel = img.get_pixel_mut(px as u32, py as u32);
                let ink = (coverage.clamp(0.0, 1.0) * 255.0) as u16;
                pixel.0[0] = (u16::from(pixel.0[0]) * (255 - ink) / 255) as u8;
            });
        }
    }

    /// Lines drawn below each other, `width` wide, left aligned or centred.
    fn block(&self, lines: &[&str], width: Option<u32>, centered: bool) -> GrayImage {
        let natural = lines
            .iter()
            .map(|l| self.width(l))
            .fold(0.0, f32::max)
            .ceil() as u32;
        let width = width.unwrap_or(natural).max(1);
        let line_height = self.line_height();
        let height = (line_height * lines.len() as f32).ceil().max(1.0) as u32;
        let mut img = GrayImage::from_pixel(width, height, WHITE);
        for (i, line) in lines.iter().enumerate() {
            let x = if centered {
                ((width as f32 - self.width(line)) / 2.0).max(0.0)
            } else {
                0.0
            };
            self.draw(&mut img, line, x, i as f32 * line_height + self.ascent());
        }
        img
    }
}

/// Collapse whitespace (including newlines) to single spaces.
pub fn normalize_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A plain text label. Without `size` (em size in mm), text without
/// descenders or brackets gets a bigger font, the rest a font that keeps them
/// on the tape.
pub fn text_label(fonts: &Fonts, text: &str, size: Option<f32>) -> Result<GrayImage> {
    let text = normalize_line(text);
    if let Some(size) = size {
        return sized_text_label(fonts, &text, size);
    }
    let needs_room = text.chars().any(|c| "]jgpq|\\$/@_(){}[".contains(c));
    if needs_room {
        // The size ImageMagick's `-size x82 label:` picked in the shell
        // version (about 94 % of an 82 px line), in an 82 px block with 15
        // blank rows below it: proven to stay on 12 mm tape.
        let t = Text {
            font: &fonts.regular,
            scale: PxScale::from(77.0),
        };
        let width = t.width(&text).ceil().max(1.0) as u32;
        let height = 82 + 15;
        let mut img = GrayImage::from_pixel(width, height, WHITE);
        let descent = -t.font.as_scaled(t.scale).descent();
        t.draw(&mut img, &text, 0.0, 82.0 - descent);
        Ok(img)
    } else {
        let t = Text {
            font: &fonts.regular,
            scale: em(&fonts.regular, 86.0),
        };
        let width = t.width(&text).ceil() as u32 + 20;
        let height = 10 + 5 + t.line_height().ceil() as u32 + 10;
        let mut img = GrayImage::from_pixel(width, height, WHITE);
        t.draw(&mut img, &text, 10.0, 15.0 + t.ascent());
        Ok(img)
    }
}

/// A text label at a given em size in mm, its line box centred on the head.
fn sized_text_label(fonts: &Fonts, text: &str, size: f32) -> Result<GrayImage> {
    if !size.is_finite() || size <= 0.0 {
        bail!("the font size must be a positive number of mm");
    }
    let t = Text {
        font: &fonts.regular,
        scale: em(&fonts.regular, mm(size)),
    };
    let height = t.line_height().ceil() as u32;
    if height > HEAD_PX {
        let max = size * HEAD_PX as f32 / t.line_height();
        bail!("font size {size} mm is too big for the print head (at most {max:.1} mm)");
    }
    let width = t.width(text).ceil() as u32 + 20;
    let mut img = GrayImage::from_pixel(width, height.max(1), WHITE);
    t.draw(&mut img, text, 10.0, t.ascent());
    Ok(img)
}

/// A QR code with a one-module quiet zone, scaled to `size` px square.
pub fn qr(data: &str, size: u32) -> Result<GrayImage> {
    if size == 0 {
        bail!("the QR size must be a positive number of pixels");
    }
    let code = QrCode::with_error_correction_level(data.as_bytes(), EcLevel::M)
        .map_err(|e| anyhow!("cannot encode the QR code: {e}"))?;
    let modules = code.width() as u32;
    let colors = code.to_colors();
    let side = modules + 2;
    let img = GrayImage::from_fn(side, side, |x, y| {
        if x == 0 || y == 0 || x > modules || y > modules {
            return WHITE;
        }
        match colors[((y - 1) * modules + (x - 1)) as usize] {
            Color::Dark => Luma([0]),
            Color::Light => WHITE,
        }
    });
    Ok(imageops::resize(
        &img,
        size,
        size,
        imageops::FilterType::Nearest,
    ))
}

pub fn invert(img: &mut GrayImage) {
    for pixel in img.pixels_mut() {
        pixel.0[0] = 255 - pixel.0[0];
    }
}

/// Place images side by side, top aligned.
fn append(left: &GrayImage, right: &GrayImage) -> GrayImage {
    let mut img = GrayImage::from_pixel(
        left.width() + right.width(),
        left.height().max(right.height()),
        WHITE,
    );
    imageops::replace(&mut img, left, 0, 0);
    imageops::replace(&mut img, right, i64::from(left.width()), 0);
    img
}

/// The largest font size from `start` down to 8 whose block fits `fits`.
fn fit_text<'a>(
    font: &'a FontArc,
    start: u32,
    lines: &[&str],
    fits: impl Fn(&Text) -> bool,
) -> Result<Text<'a>> {
    (8..=start)
        .rev()
        .map(|size| Text {
            font,
            scale: em(font, size as f32),
        })
        .find(|t| fits(t))
        .ok_or_else(|| anyhow!("the text does not fit on the label: {}", lines.join(" / ")))
}

/// Text next to a QR code, vertically centred, 4 px gaps.
fn text_beside(t: &Text, lines: &[&str], height: u32) -> GrayImage {
    let block = t.block(lines, None, false);
    let mut img = GrayImage::from_pixel(block.width() + 8, height, WHITE);
    let y = (i64::from(height) - i64::from(block.height())) / 2;
    imageops::replace(&mut img, &block, 4, y.max(0));
    img
}

/// A QR code with text on its right: the largest that fits, or `font_size`
/// (em size in mm).
pub fn qr_with_text(
    fonts: &Fonts,
    data: &str,
    text: &str,
    size: u32,
    black: bool,
    font_size: Option<f32>,
) -> Result<GrayImage> {
    let mut code = qr(data, size)?;
    if black {
        invert(&mut code);
    }
    let text = normalize_line(text);
    let lines = [text.as_str()];
    let t = match font_size {
        Some(font_size) => {
            if !font_size.is_finite() || font_size <= 0.0 {
                bail!("the font size must be a positive number of mm");
            }
            let t = Text {
                font: &fonts.regular,
                scale: em(&fonts.regular, mm(font_size)),
            };
            if t.line_height().ceil() as u32 > size {
                let max = font_size * size as f32 / t.line_height();
                bail!("font size {font_size} mm is taller than the {size} px QR code (at most {max:.1} mm)");
            }
            t
        }
        None => fit_text(&fonts.regular, 20, &lines, |t| {
            t.line_height().ceil() as u32 <= size
        })?,
    };
    Ok(append(&code, &text_beside(&t, &lines, size)))
}

pub struct NetboxLabel<'a> {
    pub url: &'a str,
    pub name: &'a str,
    pub asset_tag: &'a str,
    pub serial: &'a str,
    pub qr_size: u32,
    pub black: bool,
    /// Name, asset tag and serial instead of the asset tag alone.
    pub long: bool,
    /// Text rotated next to the QR code.
    pub vertical: bool,
}

pub fn netbox_label(fonts: &Fonts, label: &NetboxLabel) -> Result<GrayImage> {
    let mut code = qr(label.url, label.qr_size)?;
    if label.black {
        invert(&mut code);
    }
    let (name, asset, serial) = (
        normalize_line(label.name),
        normalize_line(label.asset_tag),
        normalize_line(label.serial),
    );
    let (lines, start): (Vec<&str>, u32) = if label.long {
        (
            [name.as_str(), asset.as_str(), serial.as_str()]
                .into_iter()
                .filter(|l| !l.is_empty())
                .collect(),
            14,
        )
    } else {
        (vec![asset.as_str()], 20)
    };
    let size = label.qr_size;

    let text = if label.vertical {
        let t = fit_text(&fonts.regular, start, &lines, |t| {
            lines.iter().all(|l| t.width(l).ceil() as u32 <= size)
        })?;
        let rotated = imageops::rotate270(&t.block(&lines, Some(size), true));
        let mut img = GrayImage::from_pixel(rotated.width() + 8, size, WHITE);
        imageops::replace(&mut img, &rotated, 4, 0);
        img
    } else {
        let t = fit_text(&fonts.regular, start, &lines, |t| {
            (t.line_height() * lines.len() as f32).ceil() as u32 <= size
        })?;
        text_beside(&t, &lines, size)
    };
    Ok(append(&code, &text))
}

pub struct CableLabel<'a> {
    pub text: &'a str,
    pub icon: &'a str,
    /// Font size in mm.
    pub font_size: f32,
    /// Blank zone in the middle, wrapped around the cable, in mm.
    pub wrap: f32,
}

/// A cable flag label: `[icon] TEXT  <wrap zone>  [icon] TEXT`. Wrap the blank
/// middle (between the tick marks) around the cable and stick the halves
/// back to back.
pub fn cable_label(fonts: &Fonts, label: &CableLabel) -> Result<GrayImage> {
    const HEIGHT_MM: f32 = 9.9;
    const MARGIN_MM: f32 = 2.0;
    const ICON_GAP_MM: f32 = 1.2;

    let icon_svg = icons::svg_document(label.icon).ok_or_else(|| {
        anyhow!(
            "unknown icon {}; known: {}",
            label.icon,
            icons::NAMES.join(", ")
        )
    })?;
    let text = normalize_line(label.text);
    let t = Text {
        font: &fonts.bold_condensed,
        scale: em(&fonts.bold_condensed, mm(label.font_size)),
    };
    let (ink_x0, ink_y0, ink_x1, _) = t.ink_bounds(&text).unwrap_or((0.0, 0.0, 0.0, 0.0));
    let (text_width, cap_height) = (ink_x1 - ink_x0, -ink_y0);

    let (icon_w, icon_h) = if label.icon == "none" {
        (0.0, 0.0)
    } else {
        (mm(10.0), mm(5.0))
    };
    let text_x = if icon_w > 0.0 {
        icon_w + mm(ICON_GAP_MM)
    } else {
        0.0
    };
    let half = text_x + text_width;
    let margin = mm(MARGIN_MM);
    let height = mm(HEIGHT_MM).round() as u32;
    let width = (margin + half + mm(label.wrap) + half + margin).round() as u32;
    let second = margin + half + mm(label.wrap);
    let baseline = height as f32 / 2.0 + cap_height / 2.0;

    let mut img = GrayImage::from_pixel(width, height, WHITE);
    let icon = (icon_w > 0.0)
        .then(|| render_svg(&icon_svg, icon_w.round() as u32, icon_h.round() as u32))
        .transpose()?;
    for start in [margin, second] {
        if let Some(icon) = &icon {
            let y = ((height as f32 - icon_h) / 2.0).round() as i64;
            imageops::replace(&mut img, icon, start.round() as i64, y);
        }
        t.draw(&mut img, &text, start + text_x - ink_x0, baseline);
    }

    // Tick marks at the edges of the wrap zone, top and bottom.
    let tick_w = mm(0.25).round().max(1.0) as u32;
    for x in [margin + half + mm(2.0), second - mm(1.0)] {
        for (y0, y1) in [(0.3, 1.4), (8.5, 9.6)] {
            let (y0, y1) = (mm(y0).round() as u32, mm(y1).round() as u32);
            for y in y0..y1.min(height) {
                for dx in 0..tick_w {
                    let px = x.round() as u32 + dx;
                    if px < width {
                        img.put_pixel(px, y, Luma([0]));
                    }
                }
            }
        }
    }

    for pixel in img.pixels_mut() {
        pixel.0[0] = if pixel.0[0] < 128 { 0 } else { 255 };
    }
    Ok(img)
}

fn render_svg(svg: &str, width: u32, height: u32) -> Result<GrayImage> {
    use resvg::{tiny_skia, usvg};

    let tree = usvg::Tree::from_str(svg, &usvg::Options::default(), &usvg::Resolvers::default())
        .context("cannot parse the icon")?;
    let mut pixmap =
        tiny_skia::Pixmap::new(width.max(1), height.max(1)).context("icon too small")?;
    let size = tree.size();
    let transform = tiny_skia::Transform::from_scale(
        width as f32 / size.width(),
        height as f32 / size.height(),
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Ok(GrayImage::from_fn(
        pixmap.width(),
        pixmap.height(),
        |x, y| {
            let c = pixmap
                .pixel(x, y)
                .map(|p| p.demultiply())
                .unwrap_or(tiny_skia::ColorU8::from_rgba(255, 255, 255, 255));
            let a = u32::from(c.alpha());
            let over_white = |v: u8| (u32::from(v) * a + 255 * (255 - a)) / 255;
            Luma([((over_white(c.red()) * 299
                + over_white(c.green()) * 587
                + over_white(c.blue()) * 114)
                / 1000) as u8])
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonts() -> Option<Fonts> {
        Fonts::load(None).ok()
    }

    #[test]
    fn qr_has_requested_size() {
        let img = qr("https://example.com", 64).unwrap();
        assert_eq!(img.dimensions(), (64, 64));
        assert!(img.pixels().any(|p| p.0[0] == 0));
    }

    #[test]
    fn labels_fit_the_head() {
        let Some(fonts) = fonts() else { return };
        for text in ["USB HUB", "pjq_[]", "hello"] {
            let img = text_label(&fonts, text, None).unwrap();
            assert!(img.height() <= 128, "{text}: {}", img.height());
            assert!(img.pixels().any(|p| p.0[0] < 128));
        }
        let small = text_label(&fonts, "hello", Some(4.0)).unwrap();
        let big = text_label(&fonts, "hello", Some(10.0)).unwrap();
        assert!(small.height() < big.height() && small.width() < big.width());
        assert!(text_label(&fonts, "hello", Some(40.0)).is_err());
        assert!(text_label(&fonts, "hello", Some(0.0)).is_err());
        let qr_small = qr_with_text(&fonts, "x", "hello", 64, false, Some(2.0)).unwrap();
        let qr_auto = qr_with_text(&fonts, "x", "hello", 64, false, None).unwrap();
        assert!(qr_small.width() < qr_auto.width());
        assert!(qr_with_text(&fonts, "x", "hello", 64, false, Some(12.0)).is_err());
        let cable = cable_label(
            &fonts,
            &CableLabel {
                text: "MP4",
                icon: "mi",
                font_size: 8.0,
                wrap: 16.0,
            },
        )
        .unwrap();
        assert_eq!(cable.height(), 70);
        let netbox = netbox_label(
            &fonts,
            &NetboxLabel {
                url: "https://netbox.example.com/dcim/devices/1/",
                name: "Schmutzi",
                asset_tag: "#LGE-0001",
                serial: "109PNEB0E740",
                qr_size: 64,
                black: false,
                long: true,
                vertical: false,
            },
        )
        .unwrap();
        assert_eq!(netbox.height(), 64);
    }

    #[test]
    fn unknown_icon_is_an_error() {
        let Some(fonts) = fonts() else { return };
        assert!(cable_label(
            &fonts,
            &CableLabel {
                text: "X",
                icon: "nope",
                font_size: 8.0,
                wrap: 16.0
            }
        )
        .is_err());
    }
}
