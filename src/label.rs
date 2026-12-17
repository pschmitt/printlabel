//! What to print, independent of where the request came from (CLI or TUI).

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use image::DynamicImage;
use serde_json::Value;

use crate::netbox;
use crate::render::{self, CableLabel, Fonts, NetboxLabel};

#[derive(Clone)]
pub enum Spec {
    Text {
        text: String,
        /// Em size in mm; None fits the tape.
        font_size: Option<f32>,
    },
    Cable {
        text: String,
        icon: String,
        font_size: f32,
        wrap: f32,
    },
    Qr {
        data: String,
        text: String,
        size: u32,
        black: bool,
        /// Em size in mm of the text; None fits the code.
        font_size: Option<f32>,
    },
    Image {
        path: PathBuf,
        raw: bool,
    },
    Netbox {
        object: Value,
        qr_size: u32,
        black: bool,
        long: bool,
        vertical: bool,
    },
}

/// A rendered label, ready to print and to record.
#[derive(Clone)]
pub struct Label {
    pub image: DynamicImage,
    /// Send as is, without dithering (see --raw).
    pub raw: bool,
    pub mode: String,
    pub description: String,
}

impl Spec {
    pub fn mode(&self) -> &'static str {
        match self {
            Self::Text { .. } => "text",
            Self::Cable { .. } => "cable",
            Self::Qr { .. } => "qr",
            Self::Image { .. } => "image",
            Self::Netbox { .. } => "netbox",
        }
    }

    pub fn description(&self) -> String {
        match self {
            Self::Text { text, .. } => render::normalize_line(text),
            Self::Cable { text, .. } => format!("{} cable", render::normalize_line(text)),
            Self::Qr { data, text, .. } => {
                if text.trim().is_empty() {
                    data.clone()
                } else {
                    render::normalize_line(text)
                }
            }
            Self::Image { path, .. } => path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            Self::Netbox { object, .. } => [
                netbox::kind(object),
                netbox::name(object),
                netbox::asset_tag(object),
            ]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" "),
        }
    }

    pub fn render(&self, fonts: Option<&Fonts>, invert: bool) -> Result<Label> {
        let fonts = || fonts.context("no font available for this label (pass --font FILE)");
        let mut raw = false;
        let mut image = match self {
            Self::Text { text, font_size } => {
                if text.trim().is_empty() {
                    bail!("the label text is empty");
                }
                DynamicImage::ImageLuma8(render::text_label(fonts()?, text, *font_size)?)
            }
            Self::Cable {
                text,
                icon,
                font_size,
                wrap,
            } => {
                if text.trim().is_empty() {
                    bail!("the cable label text is empty");
                }
                DynamicImage::ImageLuma8(render::cable_label(
                    fonts()?,
                    &CableLabel {
                        text,
                        icon,
                        font_size: *font_size,
                        wrap: *wrap,
                    },
                )?)
            }
            Self::Qr {
                data,
                text,
                size,
                black,
                font_size,
            } => {
                if data.is_empty() {
                    bail!("the QR code content is empty");
                }
                DynamicImage::ImageLuma8(if text.trim().is_empty() {
                    let mut code = render::qr(data, *size)?;
                    if *black {
                        render::invert(&mut code);
                    }
                    code
                } else {
                    render::qr_with_text(fonts()?, data, text, *size, *black, *font_size)?
                })
            }
            Self::Image { path, raw: as_is } => {
                raw = *as_is;
                image::open(path)
                    .with_context(|| format!("cannot read image {}", path.display()))?
            }
            Self::Netbox {
                object,
                qr_size,
                black,
                long,
                vertical,
            } => {
                let what = format!("NetBox {} {}", netbox::kind(object), netbox::id(object));
                if !long && netbox::asset_tag(object).is_empty() {
                    bail!("{what} has no asset tag (try --long)");
                }
                if netbox::url(object).is_empty() {
                    bail!("{what} has no display URL");
                }
                if *long && netbox::name(object).is_empty() {
                    bail!("{what} has no name");
                }
                DynamicImage::ImageLuma8(render::netbox_label(
                    fonts()?,
                    &NetboxLabel {
                        url: netbox::url(object),
                        name: netbox::name(object),
                        asset_tag: netbox::asset_tag(object),
                        serial: netbox::serial(object),
                        qr_size: *qr_size,
                        black: *black,
                        long: *long,
                        vertical: *vertical,
                    },
                )?)
            }
        };
        if invert {
            image.invert();
        }
        Ok(Label {
            image,
            raw,
            mode: self.mode().into(),
            description: self.description(),
        })
    }
}
