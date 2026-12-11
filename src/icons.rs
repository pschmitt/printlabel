//! Icons for cable labels, drawn in a 20 x 10 box (SVG user units) and placed
//! at half size, 10 x 5 mm, in front of the text.

pub const NAMES: [&str; 5] = ["usb", "network", "power", "mi", "none"];

pub fn svg_body(name: &str) -> Option<&'static str> {
    Some(match name {
        "usb" => {
            r#"<circle cx="1.6" cy="5" r="1.6" stroke="none"/>
      <path d="M1.6 5 H16.5" fill="none"/>
      <path d="M20 5 L16 2.9 L16 7.1 Z" stroke="none"/>
      <path d="M5.5 5 L8.5 2 H12.5" fill="none"/>
      <circle cx="13.2" cy="2" r="1.25" stroke="none"/>
      <path d="M8 5 L11 8 H13.2" fill="none"/>
      <rect x="12.8" y="6.8" width="2.4" height="2.4" stroke="none"/>"#
        }
        "power" => {
            r#"<path d="M6.6 2.4 A4.2 4.2 0 1 0 13.4 2.4" fill="none"/>
      <path d="M10 0.6 V5" fill="none"/>"#
        }
        "network" => {
            r#"<rect x="4" y="1" width="12" height="8" rx="0.6" fill="none"/>
      <path d="M7 9 V6.5 H8.5 V4.5 H11.5 V6.5 H13 V9" fill="none"/>"#
        }
        // Xiaomi: filled rounded square with a knocked-out "mi".
        "mi" => {
            r##"<rect x="10" y="0" width="10" height="10" rx="3.2" stroke="none"/>
      <path d="M12.4 7.5 V3.3 H16 Q17.1 3.3 17.1 4.4 V7.5 M14.75 5.3 V7.5 M18.5 3.3 V7.5"
            fill="none" stroke="#fff" stroke-width="1.2" stroke-linecap="butt"
            stroke-linejoin="round"/>"##
        }
        "none" => "",
        _ => return None,
    })
}

/// A standalone SVG document for an icon.
pub fn svg_document(name: &str) -> Option<String> {
    let body = svg_body(name)?;
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10" viewBox="0 0 20 10">
  <rect width="20" height="10" fill="#fff"/>
  <g fill="#000" stroke="#000" stroke-width="0.9" stroke-linecap="round" stroke-linejoin="round">{body}</g>
</svg>"##
    ))
}
