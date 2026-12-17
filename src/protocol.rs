//! Brother P-touch raster command set (PTCBP) and the printer's status
//! register, as spoken by the PT-P300BT.

use std::fmt;

use anyhow::{bail, Result};

/// Bytes per raster line: the print head has 128 dots.
pub const LINE_BYTES: usize = 16;
/// Length of a status reply.
pub const STATUS_LEN: usize = 32;

/// 64 zero bytes flush whatever is left in the printer's buffer.
pub fn invalidate() -> Vec<u8> {
    vec![0; 64]
}

pub fn reset() -> Vec<u8> {
    b"\x1b@".to_vec()
}

pub fn get_status() -> Vec<u8> {
    b"\x1biS".to_vec()
}

/// Switch to the raster command set.
pub fn use_raster_mode() -> Vec<u8> {
    vec![0x1b, b'i', b'a', 1]
}

/// Media and quality for the following job.
pub fn print_parameters(media_type: u8, width_mm: u8, length_mm: u8, raster_lines: u32) -> Vec<u8> {
    const WIDTH: u8 = 1 << 2;
    const QUALITY: u8 = 1 << 6;
    const RECOVERY: u8 = 1 << 7;

    let mut cmd = b"\x1biz".to_vec();
    cmd.extend([WIDTH | QUALITY | RECOVERY, media_type, width_mm, length_mm]);
    cmd.extend(raster_lines.to_le_bytes());
    cmd.extend([0, 0]);
    cmd
}

/// Mirroring and auto cut, both off for us.
pub fn page_mode(mode: u8) -> Vec<u8> {
    vec![0x1b, b'i', b'M', mode]
}

/// Advanced mode: bit 3 disables page chaining, so the label is fed out.
pub fn page_mode_advanced(mode: u8) -> Vec<u8> {
    vec![0x1b, b'i', b'K', mode]
}

pub const NO_PAGE_CHAINING: u8 = 1 << 3;

pub fn page_margin(dots: u16) -> Vec<u8> {
    let mut cmd = b"\x1bid".to_vec();
    cmd.extend(dots.to_le_bytes());
    cmd
}

/// Raster lines are sent PackBits ("TIFF") compressed.
pub fn compression_rle() -> Vec<u8> {
    vec![b'M', 2]
}

/// One raster line: a zero-fill command for a blank line, else PackBits data.
pub fn raster_line(line: &[u8]) -> Vec<u8> {
    if line.iter().all(|&b| b == 0) {
        return vec![b'Z'];
    }
    let packed = packbits(line);
    let mut cmd = vec![b'G'];
    cmd.extend((packed.len() as u16).to_le_bytes());
    cmd.extend(packed);
    cmd
}

/// Print and feed the last page.
pub fn print() -> Vec<u8> {
    vec![0x1a]
}

/// PackBits run-length encoding, the same choices as the reference encoder
/// (runs of three or more become a repeat packet).
pub fn packbits(data: &[u8]) -> Vec<u8> {
    let run_at = |i: usize| {
        let mut run = 1;
        while i + run < data.len() && data[i + run] == data[i] && run < 128 {
            run += 1;
        }
        run
    };

    let mut out = Vec::with_capacity(data.len() + data.len() / 64 + 1);
    let mut i = 0;
    while i < data.len() {
        let run = run_at(i);
        if run >= 3 {
            out.push((257 - run) as u8);
            out.push(data[i]);
            i += run;
            continue;
        }

        let start = i;
        let mut literal = 0;
        while i < data.len() && literal < 128 {
            if run_at(i) >= 3 {
                break;
            }
            i += 1;
            literal += 1;
        }
        out.push((literal - 1) as u8);
        out.extend_from_slice(&data[start..start + literal]);
    }
    out
}

#[cfg(test)]
pub fn unpackbits(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let header = data[i];
        i += 1;
        match header {
            0..=127 => {
                let n = header as usize + 1;
                out.extend_from_slice(&data[i..i + n]);
                i += n;
            }
            128 => {}
            _ => {
                let n = 257 - header as usize;
                out.extend(std::iter::repeat_n(data[i], n));
                i += 1;
            }
        }
    }
    out
}

/// The 32-byte status register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub model: u8,
    pub error: u16,
    pub tape_width_mm: u8,
    pub tape_type: u8,
    pub mode: u8,
    pub tape_length_mm: u8,
    pub status_type: u8,
    pub phase_type: u8,
    pub phase: u16,
    pub notification: u8,
    pub tape_background: u8,
    pub tape_foreground: u8,
}

impl Status {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        if raw.len() != STATUS_LEN {
            bail!(
                "status reply has {} bytes, expected {STATUS_LEN}",
                raw.len()
            );
        }
        if raw[0..4] != *b"\x80\x20B0" {
            bail!("status reply has an unknown header {:02x?}", &raw[0..4]);
        }
        Ok(Self {
            model: raw[4],
            error: u16::from_be_bytes([raw[8], raw[9]]),
            tape_width_mm: raw[10],
            tape_type: raw[11],
            mode: raw[15],
            tape_length_mm: raw[17],
            status_type: raw[18],
            phase_type: raw[19],
            phase: u16::from_be_bytes([raw[20], raw[21]]),
            notification: raw[22],
            tape_background: raw[24],
            tape_foreground: raw[25],
        })
    }

    /// Ready to take a job: no error and in the ready phase.
    pub fn is_ready(&self) -> bool {
        self.error == 0 && self.phase_type == 0 && self.phase == 0
    }

    pub fn errors(&self) -> Vec<&'static str> {
        (0..16)
            .filter(|bit| self.error & (1 << bit) != 0)
            .map(|bit| ERROR_FLAGS[bit as usize])
            .collect()
    }

    /// The colours of the loaded tape, as RGB (text, tape), when known.
    pub fn tape_colors(&self) -> Option<([u8; 3], [u8; 3])> {
        if self.tape_type == 0 {
            return None;
        }
        let text = color_rgb(lookup(TAPE_FOREGROUND, self.tape_foreground))?;
        let tape = color_rgb(lookup(TAPE_BACKGROUND, self.tape_background))?;
        Some((text, tape))
    }

    /// The loaded tape's width in mm, if there is a tape.
    pub fn tape_width(&self) -> Option<u8> {
        (self.tape_type != 0 && self.tape_width_mm > 0).then_some(self.tape_width_mm)
    }

    /// Short tape description, e.g. "12 mm, black on White (Flex ID)".
    pub fn tape_summary(&self) -> String {
        if self.tape_type == 0 {
            return "no tape".to_string();
        }
        format!(
            "{} mm, {} on {}",
            self.tape_width_mm,
            lookup(TAPE_FOREGROUND, self.tape_foreground).to_lowercase(),
            lookup(TAPE_BACKGROUND, self.tape_background),
        )
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let errors = self.errors();
        let print_flags: Vec<&str> = [(6, "Auto cut"), (7, "Hardware mirroring")]
            .iter()
            .filter(|(bit, _)| self.mode & (1 << bit) != 0)
            .map(|(_, name)| *name)
            .collect();
        writeln!(f, "Model: {}", describe(MODELS, self.model))?;
        writeln!(
            f,
            "Errors: {}",
            if errors.is_empty() {
                "None".into()
            } else {
                errors.join(", ")
            }
        )?;
        writeln!(f, "Tape width: {}mm", self.tape_width_mm)?;
        writeln!(f, "Tape type: {}", describe(TAPE_TYPES, self.tape_type))?;
        writeln!(
            f,
            "Print flags: {}",
            if print_flags.is_empty() {
                "None".into()
            } else {
                print_flags.join(", ")
            }
        )?;
        if self.tape_length_mm == 0 {
            writeln!(f, "Fixed label length: N/A")?;
        } else {
            writeln!(f, "Fixed label length: {}mm", self.tape_length_mm)?;
        }
        writeln!(f, "Status: {}", describe(STATUS_TYPES, self.status_type))?;
        let phase = u32::from(self.phase_type) << 16 | u32::from(self.phase);
        let phase_name = PHASES
            .iter()
            .find(|(code, _)| *code == phase)
            .map_or("Unknown", |(_, n)| n);
        writeln!(f, "Phase: {phase_name} (0x{phase:x})")?;
        writeln!(
            f,
            "Notification: {}",
            describe(NOTIFICATIONS, self.notification)
        )?;
        writeln!(
            f,
            "Tape background: {}",
            describe(TAPE_BACKGROUND, self.tape_background)
        )?;
        write!(
            f,
            "Tape foreground: {}",
            describe(TAPE_FOREGROUND, self.tape_foreground)
        )
    }
}

/// An approximate RGB colour for a tape or text colour name.
fn color_rgb(name: &str) -> Option<[u8; 3]> {
    let name = name.to_ascii_lowercase();
    [
        ("clear", [0xe4, 0xe8, 0xea]),
        ("fluorescent orange", [0xff, 0x8a, 0x2a]),
        ("fluorescent yellow", [0xe8, 0xff, 0x30]),
        ("berry pink", [0xd9, 0x4f, 0x86]),
        ("pink", [0xf4, 0xa6, 0xc0]),
        ("light gray", [0xc8, 0xc8, 0xc8]),
        ("lime green", [0x9c, 0xd3, 0x3c]),
        ("silver", [0xbc, 0xbe, 0xc0]),
        ("gold", [0xc9, 0xa2, 0x27]),
        ("white", [0xff, 0xff, 0xff]),
        ("black", [0x14, 0x14, 0x14]),
        ("red", [0xc8, 0x2a, 0x2a]),
        ("blue", [0x1f, 0x5f, 0xbf]),
        ("yellow", [0xf5, 0xd5, 0x00]),
        ("green", [0x2e, 0x8b, 0x46]),
    ]
    .into_iter()
    .find(|(needle, _)| name.contains(needle))
    .map(|(_, rgb)| rgb)
}

fn lookup(table: &[(u8, &'static str)], code: u8) -> &'static str {
    table
        .iter()
        .find(|(c, _)| *c == code)
        .map_or("Unknown", |(_, name)| name)
}

fn describe(table: &[(u8, &'static str)], code: u8) -> String {
    format!("{} (0x{code:02x})", lookup(table, code))
}

const ERROR_FLAGS: [&str; 16] = [
    "Replace media",
    "Expansion buffer full",
    "Communication error",
    "Communication buffer full",
    "Cover opened",
    "Overheat/Cancelled on printer side",
    "Feed error",
    "General system error",
    "Media not loaded",
    "End of media (Page too long)",
    "Cutter jammed",
    "Low battery",
    "Printer in use",
    "Printer not powered",
    "Overvoltage",
    "Fan error",
];

const MODELS: &[(u8, &str)] = &[
    (0x38, "QL-800"),
    (0x39, "QL-810W"),
    (0x41, "QL-820NWB"),
    (0x66, "PT-E550W"),
    (0x68, "PT-P750W"),
    (0x6f, "PT-P900W"),
    (0x70, "PT-P950NW"),
    (0x72, "PT-P300BT"),
];

const TAPE_TYPES: &[(u8, &str)] = &[
    (0x00, "Not loaded"),
    (0x01, "Laminated (TZexxx)"),
    (0x03, "Non-laminated (TZeNxxx)"),
    (0x11, "Heat shrink tube (HSexxx)"),
    (0x14, "Flexible ID tape (TZeFXxxx)"),
    (0x4a, "Continuous tape"),
    (0x4b, "Die-cut labels"),
    (0xff, "Unsupported"),
];

const PHASES: &[(u32, &str)] = &[
    (0x000000, "Ready"),
    (0x000001, "Feed"),
    (0x010000, "Printing"),
    (0x010014, "Cover open while receiving"),
];

const TAPE_BACKGROUND: &[(u8, &str)] = &[
    (0x00, "None"),
    (0x01, "White"),
    (0x02, "Other"),
    (0x03, "Clear"),
    (0x04, "Red"),
    (0x05, "Blue"),
    (0x06, "Yellow"),
    (0x07, "Green"),
    (0x08, "Black"),
    (0x09, "Clear (White text)"),
    (0x20, "Matte white"),
    (0x21, "Matte clear"),
    (0x22, "Matte silver"),
    (0x23, "Satin gold"),
    (0x24, "Satin silver"),
    (0x30, "Blue (D)"),
    (0x31, "Red (D)"),
    (0x40, "Fluorescent orange"),
    (0x41, "Fluorescent yellow"),
    (0x50, "Berry pink (S)"),
    (0x51, "Light gray (S)"),
    (0x52, "Lime green (S)"),
    (0x60, "Yellow (F)"),
    (0x61, "Pink (F)"),
    (0x62, "Blue (F)"),
    (0x70, "White (Heat shrink tube)"),
    (0x90, "White (Flex ID)"),
    (0x91, "Yellow (Flex ID)"),
    (0xf0, "Printing head cleaner"),
    (0xf1, "Stencil"),
    (0xff, "Unsupported"),
];

const TAPE_FOREGROUND: &[(u8, &str)] = &[
    (0x00, "None"),
    (0x01, "White"),
    (0x02, "Other"),
    (0x04, "Red"),
    (0x05, "Blue"),
    (0x08, "Black"),
    (0x0a, "Gold"),
    (0x62, "Blue (F)"),
    (0xf0, "Printing head cleaner"),
    (0xf1, "Stencil"),
    (0xff, "Unsupported"),
];

const STATUS_TYPES: &[(u8, &str)] = &[
    (0x00, "Reply to status request"),
    (0x01, "Printing completed"),
    (0x02, "Error occured"),
    (0x03, "IF mode finished"),
    (0x04, "Power off"),
    (0x05, "Notification"),
    (0x06, "Phase change"),
];

const NOTIFICATIONS: &[(u8, &str)] = &[(0x00, "N/A"), (0x01, "Cover open"), (0x02, "Cover close")];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packbits_round_trips() {
        let samples: [&[u8]; 6] = [
            &[],
            &[1],
            &[0xff; 16],
            &[0, 0, 0, 1, 2, 3, 3, 3, 3, 4, 5, 6, 7, 8, 9, 9],
            &[1, 2, 1, 2, 1, 2, 1, 2, 1, 2, 1, 2, 1, 2, 1, 2],
            &[7, 7, 1, 1, 2, 2, 3, 3, 3, 0, 0, 0, 0, 0, 0, 0],
        ];
        for sample in samples {
            assert_eq!(unpackbits(&packbits(sample)), sample);
        }
    }

    #[test]
    fn packbits_matches_reference_encoder() {
        // Output of the original Python encoder for the same input.
        assert_eq!(packbits(&[0xff; 16]), vec![0xf1, 0xff]);
        assert_eq!(packbits(&[1, 2, 3]), vec![2, 1, 2, 3]);
        assert_eq!(packbits(&[1, 1, 1, 2]), vec![0xfe, 1, 0, 2]);
    }

    #[test]
    fn raster_line_uses_zero_fill() {
        assert_eq!(raster_line(&[0; LINE_BYTES]), vec![b'Z']);
        let line = raster_line(&[0xff; LINE_BYTES]);
        assert_eq!(line, vec![b'G', 2, 0, 0xf1, 0xff]);
    }

    #[test]
    fn print_parameters_layout() {
        let cmd = print_parameters(0x01, 12, 0, 536);
        assert_eq!(
            cmd,
            vec![0x1b, b'i', b'z', 0xc4, 0x01, 12, 0, 0x18, 0x02, 0, 0, 0, 0]
        );
    }

    #[test]
    fn parses_status() {
        let mut raw = [0u8; STATUS_LEN];
        raw[0..4].copy_from_slice(b"\x80\x20B0");
        raw[4] = 0x72;
        raw[10] = 12;
        raw[11] = 0x14;
        raw[18] = 0x06;
        raw[19] = 0x01;
        raw[24] = 0x90;
        raw[25] = 0x08;
        let status = Status::parse(&raw).unwrap();
        assert!(!status.is_ready());
        let text = status.to_string();
        assert!(text.contains("Model: PT-P300BT (0x72)"));
        assert!(text.contains("Phase: Printing (0x10000)"));
        assert!(text.contains("Tape background: White (Flex ID) (0x90)"));
        assert_eq!(status.tape_summary(), "12 mm, black on White (Flex ID)");
    }

    #[test]
    fn knows_tape_colours() {
        let mut raw = [0u8; STATUS_LEN];
        raw[0..4].copy_from_slice(b"\x80\x20B0");
        raw[10] = 12;
        raw[11] = 0x14;
        raw[24] = 0x90;
        raw[25] = 0x08;
        let status = Status::parse(&raw).unwrap();
        assert_eq!(
            status.tape_colors(),
            Some(([0x14, 0x14, 0x14], [0xff, 0xff, 0xff]))
        );
        assert!(status.to_string().contains("Flexible ID tape"));
    }
}
