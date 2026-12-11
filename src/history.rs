//! Printed labels, kept so they can be printed again.
//!
//! Every label is stored once as `<slug>_<id>.png` plus `<slug>_<id>.meta`
//! (key=value lines) in the history directory. Printing the same pixels
//! again only updates the timestamps and the print count. The format is the
//! one the shell version of printlabel wrote, so old histories keep working.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use chrono::{Local, TimeZone};
use image::DynamicImage;
use sha2::{Digest, Sha256};

use crate::raster::to_gray;

#[derive(Debug, Clone)]
pub struct Entry {
    /// Path without extension; the image is `.png`, the metadata `.meta`.
    pub base: PathBuf,
    pub id: String,
    pub description: String,
    pub mode: String,
    pub raw: bool,
    pub first: i64,
    pub last: i64,
    pub prints: u64,
    pub host: String,
    /// How the label was made (JSON), so it can be opened for editing.
    pub recipe: Option<String>,
    pixels: Option<String>,
}

impl Entry {
    pub fn image_path(&self) -> PathBuf {
        self.base.with_extension("png")
    }

    fn meta_path(&self) -> PathBuf {
        self.base.with_extension("meta")
    }

    pub fn image(&self) -> Result<DynamicImage> {
        let path = self.image_path();
        image::open(&path).with_context(|| format!("cannot read {}", path.display()))
    }

    pub fn last_printed(&self) -> String {
        format_time(self.last)
    }

    pub fn first_printed(&self) -> String {
        format_time(self.first)
    }

    fn read(meta_path: &Path) -> Option<Self> {
        let text = fs::read_to_string(meta_path).ok()?;
        let fields: BTreeMap<&str, &str> = text.lines().filter_map(|l| l.split_once('=')).collect();
        let base = meta_path.with_extension("");
        let get = |key: &str| fields.get(key).copied().unwrap_or_default().to_string();
        let id = Some(get("id"))
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| {
                base.file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| n.rsplit('_').next())
                    .unwrap_or_default()
                    .to_string()
            });
        Some(Self {
            id,
            description: get("description"),
            mode: get("mode"),
            raw: get("raw") == "1",
            first: get("first").parse().unwrap_or(0),
            last: get("last").parse().unwrap_or(0),
            prints: get("prints").parse().unwrap_or(0),
            host: get("host"),
            recipe: fields
                .get("recipe")
                .filter(|recipe| !recipe.is_empty())
                .map(|recipe| recipe.to_string()),
            pixels: fields.get("pixels").map(|s| s.to_string()),
            base,
        })
    }

    fn write(&self) -> Result<()> {
        let mut text = String::new();
        for (key, value) in [
            ("id", self.id.clone()),
            ("description", self.description.clone()),
            ("mode", self.mode.clone()),
            ("raw", if self.raw { "1".into() } else { String::new() }),
            ("first", self.first.to_string()),
            ("last", self.last.to_string()),
            ("prints", self.prints.to_string()),
            ("host", self.host.clone()),
            ("recipe", self.recipe.clone().unwrap_or_default()),
            ("pixels", self.pixels.clone().unwrap_or_default()),
        ] {
            text.push_str(&format!("{key}={}\n", value.replace(['\n', '\r'], " ")));
        }
        let path = self.meta_path();
        let tmp = path.with_extension("meta.tmp");
        fs::write(&tmp, text).with_context(|| format!("cannot write {}", tmp.display()))?;
        fs::rename(&tmp, &path).with_context(|| format!("cannot write {}", path.display()))
    }

    /// Hash of the label's pixels, computed (and remembered) on demand.
    fn pixel_hash(&mut self) -> Option<String> {
        if self.pixels.is_none() {
            let image = self.image().ok()?;
            self.pixels = Some(pixel_hash(&image));
            let _ = self.write();
        }
        self.pixels.clone()
    }
}

fn format_time(epoch: i64) -> String {
    Local.timestamp_opt(epoch, 0).single().map_or_else(
        || epoch.to_string(),
        |t| t.format("%Y-%m-%d %H:%M").to_string(),
    )
}

/// SHA-256 over the size and the grey pixels: the same label rendered twice
/// has the same hash even when the PNG bytes differ.
pub fn pixel_hash(image: &DynamicImage) -> String {
    let gray = to_gray(image);
    let mut hasher = Sha256::new();
    hasher.update(format!("{}x{}\n", gray.width(), gray.height()));
    hasher.update(gray.as_raw());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn slug(text: &str) -> String {
    let mut slug = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(40).collect();
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "label".into()
    } else {
        slug.into()
    }
}

/// What a selector (number, text or nothing) picked.
pub enum Selection {
    One(Entry),
    /// Several candidates (or all of them, without a selector), numbered.
    Many(Vec<(usize, Entry)>),
}

pub struct History {
    pub dir: PathBuf,
}

impl History {
    /// `dir` comes from --history-dir or PRINTLABEL_HISTORY_DIR.
    pub fn open(dir: Option<&Path>) -> Result<Self> {
        let dir = match dir {
            Some(dir) => dir.to_path_buf(),
            None => std::env::var_os("XDG_CACHE_HOME")
                .filter(|d| !d.is_empty())
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
                .context("cannot find the cache directory: set HOME or --history-dir")?
                .join("printlabel/history"),
        };
        fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
        Ok(Self { dir })
    }

    /// All labels, most recently printed first.
    pub fn entries(&self) -> Result<Vec<Entry>> {
        let mut entries: Vec<Entry> = fs::read_dir(&self.dir)
            .with_context(|| format!("cannot read {}", self.dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "meta"))
            .filter_map(|p| Entry::read(&p))
            .collect();
        entries.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.base.cmp(&b.base)));
        Ok(entries)
    }

    /// Entries whose description contains `query` (case-insensitive), with
    /// their number in the full list.
    pub fn search(&self, query: &str) -> Result<Vec<(usize, Entry)>> {
        let query = query.to_lowercase();
        Ok(self
            .entries()?
            .into_iter()
            .enumerate()
            .map(|(i, e)| (i + 1, e))
            .filter(|(_, e)| e.description.to_lowercase().contains(&query))
            .collect())
    }

    /// Resolve a selector: a number is the Nth most recent label, text matches
    /// the name, nothing returns everything.
    pub fn select(&self, selector: Option<&str>) -> Result<Selection> {
        let selector = selector.map(str::trim).filter(|s| !s.is_empty());
        let entries = self.entries()?;
        if entries.is_empty() {
            bail!("no labels printed yet (history: {})", self.dir.display());
        }
        match selector {
            Some(n) if n.chars().all(|c| c.is_ascii_digit()) => {
                let index: usize = n.parse()?;
                match index.checked_sub(1).and_then(|i| entries.get(i)) {
                    Some(entry) => Ok(Selection::One(entry.clone())),
                    None => bail!("no history entry #{index}"),
                }
            }
            Some(query) => {
                let mut matches = self.search(query)?;
                match matches.len() {
                    0 => bail!("no printed label matches '{query}'"),
                    1 => Ok(Selection::One(matches.remove(0).1)),
                    _ => Ok(Selection::Many(matches)),
                }
            }
            None => Ok(Selection::Many(
                entries
                    .into_iter()
                    .enumerate()
                    .map(|(i, e)| (i + 1, e))
                    .collect(),
            )),
        }
    }

    /// Record a print of `image`.
    pub fn record(
        &self,
        image: &DynamicImage,
        mode: &str,
        description: &str,
        raw: bool,
        count: u32,
        recipe: Option<&str>,
    ) -> Result<Entry> {
        let hash = pixel_hash(image);
        let now = chrono::Utc::now().timestamp();
        let host = hostname();
        let description = description.split_whitespace().collect::<Vec<_>>().join(" ");

        for mut entry in self.entries()? {
            if entry.raw == raw && entry.pixel_hash().as_deref() == Some(hash.as_str()) {
                entry.last = now;
                entry.prints += u64::from(count);
                entry.host = host;
                if !description.is_empty() {
                    entry.description = description;
                }
                if !mode.is_empty() {
                    entry.mode = mode.into();
                }
                if let Some(recipe) = recipe {
                    entry.recipe = Some(recipe.into());
                }
                entry.write()?;
                return Ok(entry);
            }
        }

        let id = format!("{}{}", &hash[..12], if raw { "r" } else { "" });
        let base = self.dir.join(format!("{}_{id}", slug(&description)));
        let entry = Entry {
            base,
            id,
            description,
            mode: mode.into(),
            raw,
            first: now,
            last: now,
            prints: u64::from(count),
            host,
            recipe: recipe.map(Into::into),
            pixels: Some(hash),
        };
        image
            .save_with_format(entry.image_path(), image::ImageFormat::Png)
            .with_context(|| format!("cannot write {}", entry.image_path().display()))?;
        entry.write()?;
        Ok(entry)
    }

    pub fn rename(&self, entry: &Entry, description: &str) -> Result<Entry> {
        let mut entry = entry.clone();
        entry.description = description.split_whitespace().collect::<Vec<_>>().join(" ");
        entry.write()?;
        Ok(entry)
    }

    pub fn remove(&self, entry: &Entry) -> Result<()> {
        for path in [entry.meta_path(), entry.image_path()] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(e).with_context(|| format!("cannot delete {}", path.display()))
                }
            }
        }
        Ok(())
    }
}

fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most buf.len() bytes into buf.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Whether prints are recorded (PRINTLABEL_HISTORY=0 turns it off).
pub fn enabled() -> bool {
    !matches!(
        std::env::var("PRINTLABEL_HISTORY")
            .unwrap_or_default()
            .to_lowercase()
            .as_str(),
        "0" | "false" | "no" | "off"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GrayImage, Luma};

    fn tmpdir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("printlabel-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn label(ink_at: u32) -> DynamicImage {
        let mut img = GrayImage::from_pixel(8, 4, Luma([255]));
        img.put_pixel(ink_at, 1, Luma([0]));
        DynamicImage::ImageLuma8(img)
    }

    #[test]
    fn records_dedupes_and_selects() {
        let dir = tmpdir("record");
        let history = History::open(Some(&dir)).unwrap();
        history
            .record(&label(1), "text", "USB HUB", false, 1, None)
            .unwrap();
        history
            .record(&label(2), "cable", "MP4 cable", false, 2, None)
            .unwrap();
        let again = history
            .record(&label(1), "text", "USB HUB", false, 3, None)
            .unwrap();
        assert_eq!(again.prints, 4);
        let entries = history.entries().unwrap();
        assert_eq!(entries.len(), 2);
        assert!(again
            .image_path()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("usb-hub_"));

        match history.select(Some("mp4")).unwrap() {
            Selection::One(e) => assert_eq!(e.description, "MP4 cable"),
            Selection::Many(_) => panic!("expected one match"),
        }
        assert!(history.select(Some("9")).is_err());
        // A raw print of the same pixels is a different label.
        history
            .record(&label(1), "image", "raw one", true, 1, None)
            .unwrap();
        assert_eq!(history.entries().unwrap().len(), 3);

        let first = history.entries().unwrap().remove(0);
        history.remove(&first).unwrap();
        assert_eq!(history.entries().unwrap().len(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_shell_entries() {
        let dir = tmpdir("legacy");
        fs::create_dir_all(&dir).unwrap();
        label(3)
            .save_with_format(
                dir.join("mp4-cable_67a92f40817f.png"),
                image::ImageFormat::Png,
            )
            .unwrap();
        fs::write(
            dir.join("mp4-cable_67a92f40817f.meta"),
            "id=67a92f40817f\ndescription=MP4 cable\nmode=image\nraw=\nfirst=1796993201\nlast=1796993207\nprints=3\nhost=fnuc\n",
        )
        .unwrap();
        let history = History::open(Some(&dir)).unwrap();
        let entry = history
            .record(&label(3), "image", "", false, 1, None)
            .unwrap();
        assert_eq!(entry.prints, 4);
        assert_eq!(entry.description, "MP4 cable");
        assert_eq!(history.entries().unwrap().len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("MP4 cable"), "mp4-cable");
        assert_eq!(slug("  --  "), "label");
        assert_eq!(
            slug("Device Schmutzi #LGE-0001"),
            "device-schmutzi-lge-0001"
        );
    }

    #[test]
    fn keeps_the_recipe() {
        let dir = std::env::temp_dir().join(format!("printlabel-recipe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let history = History::open(Some(&dir)).unwrap();
        let recipe = r#"{"type":"cable","fields":{"text":"MP4"}}"#;
        history
            .record(&label(4), "cable", "MP4", false, 1, Some(recipe))
            .unwrap();
        let entries = history.entries().unwrap();
        assert_eq!(entries[0].recipe.as_deref(), Some(recipe));
        // Printing it again from the history keeps the recipe.
        history
            .record(&label(4), "cable", "", false, 1, None)
            .unwrap();
        assert_eq!(
            history.entries().unwrap()[0].recipe.as_deref(),
            Some(recipe)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
