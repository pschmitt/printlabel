//! NetBox lookups through nbx (devices, racks, modules, inventory items).

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

const KINDS: [(&str, &str); 4] = [
    ("devices", "device"),
    ("racks", "rack"),
    ("modules", "module"),
    ("inventory-items", "inventory-item"),
];

/// Key under which printlabel stores an object's kind.
pub const KIND_KEY: &str = "printlabel_kind";

#[derive(Clone)]
pub struct Netbox {
    pub url: String,
    pub token: String,
}

fn text<'a>(object: &'a Value, paths: &[&str]) -> &'a str {
    paths
        .iter()
        .filter_map(|p| object.pointer(p).and_then(Value::as_str))
        .find(|s| !s.is_empty())
        .unwrap_or("")
}

pub fn kind(object: &Value) -> &str {
    object
        .get(KIND_KEY)
        .and_then(Value::as_str)
        .unwrap_or("unknown")
}

pub fn id(object: &Value) -> i64 {
    object.get("id").and_then(Value::as_i64).unwrap_or(0)
}

pub fn name(object: &Value) -> &str {
    text(
        object,
        &["/name", "/label", "/module_type/model", "/module_bay/name"],
    )
}

pub fn asset_tag(object: &Value) -> &str {
    text(object, &["/asset_tag"])
}

pub fn serial(object: &Value) -> &str {
    text(object, &["/serial"])
}

pub fn url(object: &Value) -> &str {
    text(object, &["/display_url"])
}

pub fn site(object: &Value) -> &str {
    text(
        object,
        &["/site/name", "/device/site/name", "/rack/site/name"],
    )
}

pub fn role(object: &Value) -> &str {
    text(object, &["/role/name", "/module_bay/name"])
}

/// One line for pickers: name, asset tag, serial, kind and site.
pub fn one_line(object: &Value) -> String {
    [
        name(object),
        asset_tag(object),
        serial(object),
        kind(object),
        site(object),
    ]
    .iter()
    .filter(|s| !s.is_empty())
    .copied()
    .collect::<Vec<_>>()
    .join("  ")
}

/// Rows for a details view: (field, value).
pub fn summary(object: &Value) -> Vec<(&'static str, String)> {
    vec![
        ("Type", kind(object).to_string()),
        ("ID", id(object).to_string()),
        ("Name", name(object).to_string()),
        (
            "Manufacturer",
            text(
                object,
                &[
                    "/device_type/manufacturer/name",
                    "/module_type/manufacturer/name",
                    "/manufacturer/name",
                ],
            )
            .to_string(),
        ),
        (
            "Model",
            text(
                object,
                &["/device_type/model", "/module_type/model", "/part_id"],
            )
            .to_string(),
        ),
        ("Asset tag", asset_tag(object).to_string()),
        ("Serial", serial(object).to_string()),
        ("Role", role(object).to_string()),
        ("Site", site(object).to_string()),
        (
            "Location",
            text(
                object,
                &[
                    "/location/name",
                    "/device/location/name",
                    "/rack/location/name",
                ],
            )
            .to_string(),
        ),
        ("URL", url(object).to_string()),
    ]
}

/// Print the details, coloured on a terminal.
pub fn print_summary(object: &Value, color: bool) {
    let paint = |code: &str, s: &str| {
        if color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    };
    for (key, value) in summary(object) {
        let value_color = match key {
            "ID" | "Asset tag" | "Serial" => "33",
            "URL" => "34",
            "Type" => "36",
            _ => "32",
        };
        let value = if value.is_empty() {
            paint("90;9", "N/A")
        } else {
            paint(value_color, &value)
        };
        println!("{}  {value}", paint("1;36", &format!("{key:<12}")));
    }
}

fn sort_and_dedupe(mut objects: Vec<Value>) -> Vec<Value> {
    objects.sort_by(|a, b| {
        (name(a), asset_tag(a), serial(a), id(a), kind(a)).cmp(&(
            name(b),
            asset_tag(b),
            serial(b),
            id(b),
            kind(b),
        ))
    });
    objects.dedup_by(|a, b| kind(a) == kind(b) && id(a) == id(b));
    objects
}

fn matches(object: &Value, query: &str, exact: bool) -> bool {
    let query = query.to_lowercase();
    [
        name(object),
        text(object, &["/label"]),
        text(object, &["/module_type/model"]),
        text(object, &["/module_bay/name"]),
        serial(object),
        asset_tag(object),
    ]
    .iter()
    .map(|s| s.to_lowercase())
    .any(|s| {
        if exact {
            s == query
        } else {
            !s.is_empty() && s.contains(&query)
        }
    })
}

impl Netbox {
    pub fn new(url: Option<String>, token: Option<String>) -> Result<Self> {
        let url = url
            .filter(|u| !u.is_empty())
            .context("NetBox needs --netbox-url or NETBOX_URL")?;
        Ok(Self {
            url,
            token: token.unwrap_or_default(),
        })
    }

    fn nbx(&self, args: &[&str], stdin: Option<&str>) -> Result<String> {
        let mut child = Command::new("nbx")
            .args(args)
            .env("NETBOX_URL", &self.url)
            .env("NETBOX_API_TOKEN", &self.token)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("nbx is required for NetBox labels")?;
        if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
            pipe.write_all(input.as_bytes())?;
        }
        let output = child.wait_with_output()?;
        if !output.status.success() {
            bail!(
                "nbx {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn list(&self, filter: Option<&str>) -> Result<Vec<Value>> {
        let mut all = Vec::new();
        for (endpoint, kind) in KINDS {
            let mut args = vec!["-j", endpoint];
            args.extend(filter);
            let output = self.nbx(&args, None)?;
            let parsed: Value = if output.trim().is_empty() {
                Value::Array(vec![])
            } else {
                serde_json::from_str(output.trim())
                    .with_context(|| format!("nbx {endpoint} returned no JSON"))?
            };
            for mut object in parsed.as_array().cloned().unwrap_or_default() {
                if let Some(map) = object.as_object_mut() {
                    map.insert(KIND_KEY.into(), Value::String(kind.into()));
                }
                all.push(object);
            }
        }
        Ok(all)
    }

    /// Objects for a query: everything for an empty one; an id matches by
    /// id first; otherwise exact name, serial or asset tag matches win over
    /// NetBox's broader search.
    pub fn fetch(&self, query: &str) -> Result<Vec<Value>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(sort_and_dedupe(self.list(None)?));
        }
        if query.chars().all(|c| c.is_ascii_digit()) {
            let by_id = sort_and_dedupe(self.list(Some(&format!("id={query}")))?);
            if !by_id.is_empty() {
                return Ok(by_id);
            }
        }
        let found = sort_and_dedupe(self.list(Some(&format!("q={query}")))?);
        let exact: Vec<Value> = found
            .iter()
            .filter(|o| matches(o, query, true))
            .cloned()
            .collect();
        if !exact.is_empty() {
            return Ok(exact);
        }
        let narrowed: Vec<Value> = found
            .iter()
            .filter(|o| matches(o, query, false))
            .cloned()
            .collect();
        Ok(if narrowed.is_empty() { found } else { narrowed })
    }

    /// The device type's front image, downloaded once into the cache.
    pub fn device_image(&self, object: &Value) -> Option<PathBuf> {
        if kind(object) != "device" {
            return None;
        }
        let image_url = self
            .nbx(&["--device-image-url"], Some(&object.to_string()))
            .ok()?;
        let image_url = image_url.trim();
        if image_url.is_empty() {
            return None;
        }
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?
            .join("printlabel/device-images");
        std::fs::create_dir_all(&cache).ok()?;
        let hash: String = Sha256::digest(image_url.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let extension = image_url
            .rsplit('/')
            .next()
            .and_then(|f| f.split('?').next())
            .and_then(|f| f.rsplit_once('.').map(|(_, e)| e.to_lowercase()))
            .filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
            .unwrap_or_else(|| "img".into());
        let path = cache.join(format!("{hash}.{extension}"));
        if path.metadata().is_ok_and(|m| m.len() > 0) {
            return Some(path);
        }
        let response = ureq::get(image_url)
            .header("Authorization", &format!("Token {}", self.token))
            .call()
            .ok()?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut response.into_body().into_reader(), &mut bytes).ok()?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, bytes).ok()?;
        std::fs::rename(&tmp, &path).ok()?;
        Some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_fall_back() {
        let module =
            json!({"id": 3, "module_type": {"model": "SFP-10G"}, "printlabel_kind": "module"});
        assert_eq!(name(&module), "SFP-10G");
        assert_eq!(kind(&module), "module");
    }

    #[test]
    fn exact_and_partial_matches() {
        let device = json!({"id": 1, "name": "Schmutzi", "asset_tag": "#LGE-0001", "serial": "109PNEB0E740"});
        assert!(matches(&device, "schmutzi", true));
        assert!(matches(&device, "#lge-0001", true));
        assert!(!matches(&device, "schmu", true));
        assert!(matches(&device, "schmu", false));
    }

    #[test]
    fn dedupes_by_kind_and_id() {
        let a = json!({"id": 1, "name": "a", "printlabel_kind": "device"});
        let b = json!({"id": 1, "name": "a", "printlabel_kind": "rack"});
        let objects = sort_and_dedupe(vec![a.clone(), b, a]);
        assert_eq!(objects.len(), 2);
    }
}
