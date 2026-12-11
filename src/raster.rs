//! Turn a label image into raster lines for the 128-dot print head.
//!
//! The image height runs across the tape and its width along it: every image
//! column becomes one raster line, centred on the head.

use anyhow::{bail, Result};
use image::{DynamicImage, GrayImage, Luma};

use crate::protocol::LINE_BYTES;

pub const HEAD_DOTS: u32 = (LINE_BYTES * 8) as u32;

/// Flatten any image onto white and convert it to 8-bit grey (ITU-R 601-2
/// luma, as Pillow does).
pub fn to_gray(image: &DynamicImage) -> GrayImage {
    let rgba = image.to_rgba8();
    GrayImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let over_white = |c: u8| (u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a))) / 255;
        let luma =
            (over_white(r) * 19595 + over_white(g) * 38470 + over_white(b) * 7471 + 0x8000) >> 16;
        Luma([luma.min(255) as u8])
    })
}

/// Floyd-Steinberg dithering to black and white. Returns true for ink.
pub fn dither(gray: &GrayImage) -> Vec<Vec<bool>> {
    let (w, h) = (gray.width() as usize, gray.height() as usize);
    let mut values: Vec<Vec<i32>> = (0..h)
        .map(|y| {
            (0..w)
                .map(|x| i32::from(gray.get_pixel(x as u32, y as u32).0[0]))
                .collect()
        })
        .collect();
    let mut ink = vec![vec![false; w]; h];
    for y in 0..h {
        for x in 0..w {
            let old = values[y][x].clamp(0, 255);
            let new = if old < 128 { 0 } else { 255 };
            ink[y][x] = new == 0;
            let err = old - new;
            let mut spread = |dx: isize, dy: usize, weight: i32| {
                let nx = x as isize + dx;
                if nx >= 0 && (nx as usize) < w && y + dy < h {
                    values[y + dy][nx as usize] += err * weight / 16;
                }
            };
            spread(1, 0, 7);
            spread(-1, 1, 3);
            spread(0, 1, 5);
            spread(1, 1, 1);
        }
    }
    ink
}

/// Plain threshold, no dithering. Returns true for ink.
pub fn threshold(gray: &GrayImage) -> Vec<Vec<bool>> {
    (0..gray.height())
        .map(|y| {
            (0..gray.width())
                .map(|x| gray.get_pixel(x, y).0[0] < 128)
                .collect()
        })
        .collect()
}

/// Raster lines for `image`. With `raw`, the image is taken as already laid
/// out for the head: 128 px wide, one row per raster line, no dithering.
pub fn raster_lines(image: &DynamicImage, raw: bool) -> Result<Vec<[u8; LINE_BYTES]>> {
    let gray = to_gray(image);
    if raw {
        if gray.width() != HEAD_DOTS {
            bail!(
                "a --raw image must be {HEAD_DOTS} px wide (one row per raster line), this one is {} px",
                gray.width()
            );
        }
        return Ok(threshold(&gray)
            .iter()
            .map(|row| pack_row(row.iter().copied()))
            .collect());
    }

    if gray.height() > HEAD_DOTS {
        bail!(
            "the label is {} px high, the print head has {HEAD_DOTS} dots (keep the ink inside the middle 64 px on 12 mm tape)",
            gray.height()
        );
    }
    let ink = dither(&gray);
    let height = gray.height() as usize;
    let pad = (HEAD_DOTS as usize - height) / 2;
    Ok((0..gray.width() as usize)
        .map(|column| {
            pack_row((0..HEAD_DOTS as usize).map(|dot| {
                dot.checked_sub(pad)
                    .filter(|&row| row < height)
                    .is_some_and(|row| ink[row][column])
            }))
        })
        .collect())
}

fn pack_row(dots: impl Iterator<Item = bool>) -> [u8; LINE_BYTES] {
    let mut line = [0u8; LINE_BYTES];
    for (i, set) in dots.enumerate().take(HEAD_DOTS as usize) {
        if set {
            line[i / 8] |= 0x80 >> (i % 8);
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbaImage;

    #[test]
    fn columns_become_centred_lines() {
        // 3 columns, 2 rows; ink at (column 1, row 0) and (column 2, row 1).
        let mut img = RgbaImage::from_pixel(3, 2, image::Rgba([255, 255, 255, 255]));
        img.put_pixel(1, 0, image::Rgba([0, 0, 0, 255]));
        img.put_pixel(2, 1, image::Rgba([0, 0, 0, 255]));
        let lines = raster_lines(&DynamicImage::ImageRgba8(img), false).unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], [0; LINE_BYTES]);
        // pad = (128 - 2) / 2 = 63: row 0 is dot 63, row 1 is dot 64.
        let mut expect1 = [0u8; LINE_BYTES];
        expect1[7] = 0x01;
        assert_eq!(lines[1], expect1);
        let mut expect2 = [0u8; LINE_BYTES];
        expect2[8] = 0x80;
        assert_eq!(lines[2], expect2);
    }

    #[test]
    fn transparent_is_white() {
        let img = RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 0, 0]));
        let lines = raster_lines(&DynamicImage::ImageRgba8(img), false).unwrap();
        assert!(lines.iter().all(|l| *l == [0; LINE_BYTES]));
    }

    #[test]
    fn rejects_too_high_images() {
        let img = GrayImage::new(10, 129);
        assert!(raster_lines(&DynamicImage::ImageLuma8(img), false).is_err());
    }

    #[test]
    fn raw_images_are_rows() {
        let mut img = GrayImage::from_pixel(128, 2, Luma([255]));
        img.put_pixel(0, 1, Luma([0]));
        let lines = raster_lines(&DynamicImage::ImageLuma8(img), true).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1][0], 0x80);
    }
}
