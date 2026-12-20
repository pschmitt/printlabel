//! Terminal UI: browse and reprint the history, compose new labels with a
//! live preview. Printing and NetBox searches run in background threads.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use image::DynamicImage;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event as TermEvent, KeyCode, KeyEvent,
    KeyEventKind, KeyModifiers, KeyboardEnhancementFlags, MouseButton, MouseEvent, MouseEventKind,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Clear, List, ListItem, ListState, Paragraph, Tabs, Wrap,
};
use ratatui::{DefaultTerminal, Frame};
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, StatefulImage};

use crate::kitty::{self, Fit, KittyImage};
use serde_json::Value;

use crate::history::{self, Entry, History};
use crate::label::{Label, Spec};
use crate::netbox::{self, Netbox};
use crate::printer::{self, Event as PrintEvent};
use crate::render::{Fonts, DPI};
use crate::{icons, raster, term, TuiArgs};

// Palette (shared with resume): dark panels, violet accents, mint for what
// is ready or on, gold for what needs a look, rose for errors.
const BASE: Color = Color::Rgb(19, 22, 31);
const PANEL: Color = Color::Rgb(26, 30, 43);
const PICK: Color = Color::Rgb(52, 57, 80);
const TEXT: Color = Color::Rgb(220, 226, 245);
const DIM: Color = Color::Rgb(145, 155, 183);
const VIOLET: Color = Color::Rgb(190, 164, 250);
const MINT: Color = Color::Rgb(156, 224, 191);
const GOLD: Color = Color::Rgb(250, 217, 152);
const ROSE: Color = Color::Rgb(243, 139, 168);
const SKY: Color = Color::Rgb(137, 180, 250);
const ACCENT: Color = VIOLET;

/// A single-line text input.
#[derive(Default, Clone)]
struct Input {
    value: String,
    cursor: usize,
}

impl Input {
    fn new(value: &str) -> Self {
        Self {
            value: value.into(),
            cursor: value.chars().count(),
        }
    }

    fn byte_index(&self) -> usize {
        self.value
            .char_indices()
            .nth(self.cursor)
            .map_or(self.value.len(), |(i, _)| i)
    }

    /// Handle an editing key; returns whether the value changed.
    fn handle(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('u') if ctrl => {
                self.value.drain(..self.byte_index());
                self.cursor = 0;
                true
            }
            KeyCode::Char('w') if ctrl => {
                let before: String = self.value.chars().take(self.cursor).collect();
                let trimmed = before.trim_end();
                let keep = trimmed.rfind(' ').map_or(0, |i| i + 1);
                let removed = before.chars().count() - trimmed[..keep].chars().count();
                let start = self
                    .value
                    .char_indices()
                    .nth(self.cursor - removed)
                    .map_or(0, |(i, _)| i);
                self.value.replace_range(start..self.byte_index(), "");
                self.cursor -= removed;
                removed > 0
            }
            KeyCode::Char('a') if ctrl => {
                self.cursor = 0;
                false
            }
            KeyCode::Char('e') if ctrl => {
                self.cursor = self.value.chars().count();
                false
            }
            KeyCode::Char(c) if !ctrl => {
                let at = self.byte_index();
                self.value.insert(at, c);
                self.cursor += 1;
                true
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                let at = self.byte_index();
                self.value.remove(at);
                true
            }
            KeyCode::Delete if self.cursor < self.value.chars().count() => {
                let at = self.byte_index();
                self.value.remove(at);
                true
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                false
            }
            KeyCode::Right => {
                self.cursor = (self.cursor + 1).min(self.value.chars().count());
                false
            }
            KeyCode::Home => {
                self.cursor = 0;
                false
            }
            KeyCode::End => {
                self.cursor = self.value.chars().count();
                false
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    History,
    Compose,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Text,
    Cable,
    Qr,
    Image,
    Netbox,
}

impl Mode {
    const ALL: [Mode; 5] = [Mode::Text, Mode::Cable, Mode::Qr, Mode::Image, Mode::Netbox];

    /// The name in recipes.
    fn key(self) -> &'static str {
        match self {
            Mode::Text => "text",
            Mode::Cable => "cable",
            Mode::Qr => "qr",
            Mode::Image => "image",
            Mode::Netbox => "netbox",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Mode::Text => "Text",
            Mode::Cable => "Cable",
            Mode::Qr => "QR code",
            Mode::Image => "Image",
            Mode::Netbox => "NetBox",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Field {
    Mode,
    Text,
    Icon,
    Wrap,
    FontSize,
    TextSize,
    QrData,
    QrText,
    QrSize,
    Black,
    ImagePath,
    Raw,
    NetboxQuery,
    NetboxResults,
    Long,
    Vertical,
    Font,
    Invert,
    Count,
}

impl Field {
    /// The fields a recipe keeps (the NetBox results are kept as the object).
    const STORED: [Field; 17] = [
        Field::Text,
        Field::Icon,
        Field::Wrap,
        Field::FontSize,
        Field::TextSize,
        Field::QrData,
        Field::QrText,
        Field::QrSize,
        Field::Black,
        Field::ImagePath,
        Field::Raw,
        Field::NetboxQuery,
        Field::Long,
        Field::Vertical,
        Field::Font,
        Field::Invert,
        Field::Count,
    ];

    /// The name in recipes.
    fn key(self) -> &'static str {
        match self {
            Field::Mode => "type",
            Field::Text => "text",
            Field::Icon => "icon",
            Field::Wrap => "wrap",
            Field::FontSize => "font_size",
            Field::TextSize => "text_size",
            Field::QrData => "qr_data",
            Field::QrText => "qr_text",
            Field::QrSize => "qr_size",
            Field::Black => "black",
            Field::ImagePath => "image",
            Field::Raw => "raw",
            Field::NetboxQuery => "netbox_query",
            Field::NetboxResults => "netbox_results",
            Field::Long => "long",
            Field::Vertical => "vertical",
            Field::Font => "font",
            Field::Invert => "invert",
            Field::Count => "count",
        }
    }

    /// What a label says rather than how it looks: not carried over as a
    /// setting from the last print.
    fn is_content(self) -> bool {
        matches!(
            self,
            Field::Text
                | Field::QrData
                | Field::QrText
                | Field::ImagePath
                | Field::NetboxQuery
                | Field::Count
        )
    }

    fn label(self) -> &'static str {
        match self {
            Field::Mode => "Type",
            Field::Text => "Text",
            Field::Icon => "Icon",
            Field::Wrap => "Wrap zone (mm)",
            Field::FontSize => "Font size (mm)",
            Field::TextSize => "Text size (mm)",
            Field::QrData => "QR content",
            Field::QrText => "Text",
            Field::QrSize => "QR size (px)",
            Field::Black => "Black tape",
            Field::ImagePath => "Image file",
            Field::Raw => "Raw (no dither)",
            Field::NetboxQuery => "Search",
            Field::NetboxResults => "Results",
            Field::Long => "Name + serial",
            Field::Vertical => "Vertical text",
            Field::Font => "Font",
            Field::Invert => "Invert",
            Field::Count => "Copies",
        }
    }

    /// Changed by cycling or toggling rather than typing.
    fn is_choice(self) -> bool {
        matches!(self, Field::Mode | Field::Icon) || self.is_toggle()
    }

    /// Number fields step with ← → (and + -): (step, min, max).
    fn steps(self) -> Option<(f32, f32, f32)> {
        match self {
            Field::TextSize => Some((0.5, 1.0, 15.0)),
            Field::FontSize => Some((0.5, 2.0, 12.0)),
            Field::Wrap => Some((1.0, 0.0, 60.0)),
            Field::QrSize => Some((4.0, 16.0, 128.0)),
            Field::Count => Some((1.0, 1.0, 99.0)),
            _ => None,
        }
    }

    fn is_toggle(self) -> bool {
        matches!(
            self,
            Field::Black | Field::Raw | Field::Long | Field::Vertical | Field::Invert
        )
    }

    fn is_input(self) -> bool {
        matches!(
            self,
            Field::Text
                | Field::Wrap
                | Field::FontSize
                | Field::TextSize
                | Field::QrData
                | Field::QrText
                | Field::QrSize
                | Field::ImagePath
                | Field::NetboxQuery
                | Field::Font
                | Field::Count
        )
    }
}

fn fields(mode: Mode) -> Vec<Field> {
    let mut fields = vec![Field::Mode];
    fields.extend(match mode {
        Mode::Text => vec![Field::Text, Field::TextSize],
        Mode::Cable => vec![Field::Text, Field::Icon, Field::Wrap, Field::FontSize],
        Mode::Qr => vec![
            Field::QrData,
            Field::QrText,
            Field::TextSize,
            Field::QrSize,
            Field::Black,
        ],
        Mode::Image => vec![Field::ImagePath, Field::Raw],
        Mode::Netbox => vec![
            Field::NetboxQuery,
            Field::NetboxResults,
            Field::Long,
            Field::Vertical,
            Field::Black,
        ],
    });
    if mode != Mode::Image {
        fields.push(Field::Font);
    }
    fields.extend([Field::Invert, Field::Count]);
    fields
}

enum Msg {
    Log(String),
    Progress(usize, usize),
    /// The loaded tape: a description and its colours (text, tape).
    /// Summary, colours (text, tape) and width in mm of the loaded tape.
    Tape(String, Option<([u8; 3], [u8; 3])>, Option<u8>),
    PrintDone(Result<(), String>),
    NetboxResults(Result<Vec<Value>, String>),
    DeviceImage(String, Option<PathBuf>),
}

enum Popup {
    Rename(Input),
    /// Pick an installed font: the filter, the selection and the font the
    /// form had when the picker opened (Esc goes back to it).
    Font {
        filter: Input,
        list: ListState,
        before: String,
    },
    Delete,
    Help,
}

struct App {
    args: TuiArgs,
    fonts: Option<Fonts>,
    font_error: Option<String>,
    history: Option<History>,
    entries: Vec<Entry>,
    visible: Vec<usize>,
    list: ListState,
    filter: Input,
    filtering: bool,
    history_count: u32,
    tab: Tab,
    popup: Option<Popup>,
    /// Installed font families (fontconfig), read when first needed.
    font_families: Option<Vec<String>>,

    mode: Mode,
    focus: usize,
    inputs: HashMap<Field, Input>,
    toggles: HashSet<Field>,
    icon: usize,
    netbox_results: Vec<Value>,
    netbox_list: ListState,

    preview: Option<Label>,
    preview_error: Option<String>,
    preview_proto: Option<Pic>,
    entry_protos: HashMap<PathBuf, Pic>,
    /// The tmux clients showing this pane, which need kitty images sent to them.
    clients: Vec<String>,
    picker: Picker,

    status: String,
    progress: Option<(usize, usize)>,
    tape: Option<String>,
    /// The loaded tape's colours (text, tape), to show previews in.
    tape_colors: Option<([u8; 3], [u8; 3])>,
    /// The loaded tape's width in mm (12 until the printer reports one).
    tape_mm: u8,
    busy: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    quit: bool,

    /// The selected NetBox device's type picture, by object key.
    device_key: Option<String>,
    device_proto: Option<Pic>,

    // Where things were drawn, for mouse clicks.
    tab_areas: Vec<(Rect, Tab)>,
    history_area: Rect,
    field_areas: Vec<(usize, Rect, Rect)>,
    netbox_area: Rect,
    last_click: Option<(Instant, u16, u16)>,
}

pub fn run(args: &TuiArgs) -> Result<()> {
    let mut terminal = ratatui::init();
    let picker = match tmux_viewer() {
        // tmux knows the viewer: no need to ask the terminal.
        Some(_) => with_viewer(picker_with_cell((10, 20))),
        None => picker(),
    };
    let mut stdout = std::io::stdout();
    let _ = ratatui::crossterm::execute!(stdout, EnableMouseCapture);
    // Tell Ctrl-H from Backspace where the terminal can (kitty keyboard
    // protocol). Not inside tmux: there crossterm loses keys after the push.
    let enhanced = std::env::var_os("TMUX").is_none()
        && ratatui::crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false)
        && ratatui::crossterm::execute!(
            stdout,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
        .is_ok();
    let result = App::new(args.clone(), picker).and_then(|mut app| app.run(&mut terminal));
    if enhanced {
        let _ = ratatui::crossterm::execute!(stdout, PopKeyboardEnhancementFlags);
    }
    let _ = ratatui::crossterm::execute!(stdout, DisableMouseCapture);
    ratatui::restore();
    result
}

impl App {
    fn new(args: TuiArgs, picker: Picker) -> Result<Self> {
        let (fonts, font_error) = match Fonts::load(args.font.as_deref()) {
            Ok(fonts) => (Some(fonts), None),
            Err(err) => (None, Some(format!("{err:#}"))),
        };
        let history = History::open(args.history_dir.as_deref())?;
        let (tx, rx) = mpsc::channel();
        let mut inputs = HashMap::new();
        inputs.insert(Field::Wrap, Input::new("16"));
        inputs.insert(Field::FontSize, Input::new("8"));
        inputs.insert(Field::QrSize, Input::new(&args.qr_size.to_string()));
        inputs.insert(Field::Count, Input::new("1"));
        inputs.insert(Field::Font, Input::new(args.font.as_deref().unwrap_or("")));
        let mut app = Self {
            args,
            fonts,
            font_error,
            history: Some(history),
            entries: Vec::new(),
            visible: Vec::new(),
            list: ListState::default(),
            filter: Input::default(),
            filtering: false,
            history_count: 1,
            tab: Tab::Compose,
            popup: None,
            font_families: None,
            mode: Mode::Text,
            focus: 1,
            inputs,
            toggles: HashSet::new(),
            icon: 0,
            netbox_results: Vec::new(),
            netbox_list: ListState::default(),
            preview: None,
            preview_error: None,
            preview_proto: None,
            entry_protos: HashMap::new(),
            clients: tmux_clients(),
            picker,
            status: String::new(),
            progress: None,
            tape: None,
            tape_colors: None,
            tape_mm: DEFAULT_TAPE_MM,
            busy: false,
            tx,
            rx,
            quit: false,
            device_key: None,
            device_proto: None,
            tab_areas: Vec::new(),
            history_area: Rect::default(),
            field_areas: Vec::new(),
            netbox_area: Rect::default(),
            last_click: None,
        };
        app.reload_history();
        // The settings of the last print, but not what it said; --font wins.
        if let Some(settings) = load_settings() {
            app.apply_recipe(&settings, false);
            if let Some(font) = app.args.font.clone() {
                app.inputs.insert(Field::Font, Input::new(&font));
                app.reload_fonts();
            }
        }
        app.refresh_preview();
        Ok(app)
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let mut replies = ReplyFilter::default();
        // PRINTLABEL_TUI_LOG=FILE records every terminal event, for debugging.
        let mut event_log = std::env::var_os("PRINTLABEL_TUI_LOG")
            .and_then(|path| std::fs::File::create(path).ok());
        let mut cell_checked_at = Instant::now();
        while !self.quit {
            terminal.autoresize()?;
            if cell_checked_at.elapsed() >= CELL_CHECK_INTERVAL {
                cell_checked_at = Instant::now();
                if self.check_viewer() {
                    // Drop images drawn with the old protocol.
                    terminal.clear()?;
                }
            }
            terminal.draw(|frame| self.draw(frame))?;
            kitty::flush(terminal.backend_mut())?;
            if event::poll(Duration::from_millis(100))? {
                let input = event::read()?;
                if let Some(log) = event_log.as_mut() {
                    use std::io::Write as _;
                    let _ = writeln!(log, "{input:?}");
                }
                match input {
                    TermEvent::Key(key) if replies.swallow(&key) => {}
                    TermEvent::Key(key) if key.kind == KeyEventKind::Press => self.on_key(key),
                    TermEvent::Mouse(mouse) => self.on_mouse(mouse),
                    TermEvent::Resize(_, _) => {
                        // Redraw everything: after a tmux client switch or a
                        // resize, the old frame and images are left behind.
                        terminal.autoresize()?;
                        terminal.clear()?;
                        // The new viewer may have a different cell size.
                        cell_checked_at = Instant::now()
                            .checked_sub(CELL_CHECK_INTERVAL)
                            .unwrap_or(cell_checked_at);
                    }
                    _ => {}
                }
            }
            while let Ok(msg) = self.rx.try_recv() {
                self.on_msg(msg);
            }
        }
        // Free the images in the terminals.
        self.preview_proto = None;
        self.device_proto = None;
        self.entry_protos.clear();
        kitty::flush(terminal.backend_mut())?;
        Ok(())
    }

    /// How the label in the form is made, to store with its print.
    fn recipe(&self) -> Value {
        let fields: serde_json::Map<String, Value> = Field::STORED
            .iter()
            .filter(|field| field.is_input())
            .map(|field| (field.key().to_string(), Value::from(self.input(*field))))
            .collect();
        let toggles: Vec<&str> = Field::STORED
            .iter()
            .filter(|field| self.toggles.contains(field))
            .map(|field| field.key())
            .collect();
        let mut recipe = serde_json::json!({
            "type": self.mode.key(),
            "icon": icons::NAMES[self.icon],
            "fields": fields,
            "toggles": toggles,
        });
        if self.mode == Mode::Netbox {
            if let Some(object) = self
                .netbox_list
                .selected()
                .and_then(|i| self.netbox_results.get(i))
            {
                recipe["netbox"] = object.clone();
            }
        }
        recipe
    }

    /// Fill the form from a recipe: all of it, or (`content` false) only
    /// the settings, not what the label says.
    fn apply_recipe(&mut self, recipe: &Value, content: bool) {
        if let Some(mode) = Mode::ALL
            .into_iter()
            .find(|mode| recipe["type"].as_str() == Some(mode.key()))
        {
            self.mode = mode;
        }
        if let Some(icon) = recipe["icon"].as_str() {
            if let Some(index) = icons::NAMES.iter().position(|name| *name == icon) {
                self.icon = index;
            }
        }
        for field in Field::STORED {
            if !field.is_input() || (field.is_content() && !content) {
                continue;
            }
            if let Some(value) = recipe["fields"][field.key()].as_str() {
                self.inputs.insert(field, Input::new(value));
            }
        }
        if let Some(toggles) = recipe["toggles"].as_array() {
            self.toggles = Field::STORED
                .into_iter()
                .filter(|field| field.is_toggle())
                .filter(|field| toggles.iter().any(|t| t.as_str() == Some(field.key())))
                .collect();
        }
        if content && self.mode == Mode::Netbox {
            self.netbox_results = if recipe["netbox"].is_object() {
                vec![recipe["netbox"].clone()]
            } else {
                Vec::new()
            };
            self.netbox_list
                .select((!self.netbox_results.is_empty()).then_some(0));
        }
        self.focus = 1;
        self.reload_fonts();
        self.refresh_preview();
    }

    /// Open the selected history label in the form, to change and print it.
    fn edit_selected(&mut self) {
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        let recipe = entry
            .recipe
            .as_deref()
            .and_then(|recipe| serde_json::from_str::<Value>(recipe).ok());
        match recipe {
            Some(recipe) => {
                self.apply_recipe(&recipe, true);
                self.tab = Tab::Compose;
                self.status = format!("Editing {}", entry.description);
            }
            None => {
                self.status = format!(
                    "{} has no recipe (printed before printlabel stored them).",
                    entry.description
                )
            }
        }
    }

    /// A label as it looks on the loaded tape, framed for the preview.
    /// A preview as it comes out of the printer: across the tape's whole
    /// width and centred as the print head places it, so a smaller font looks
    /// smaller instead of being scaled up to fill the preview. Raw images are
    /// laid out differently and shown as they are.
    fn on_tape(&self, image: &image::DynamicImage, raw: bool) -> image::DynamicImage {
        let image = if raw {
            image.clone()
        } else {
            across_tape(
                image,
                crate::render::mm(f32::from(self.tape_mm)).round() as u32,
            )
        };
        let framed = padded(&image);
        match self.tape_colors {
            Some((text, tape)) => tinted(&framed, text, tape),
            None => framed,
        }
    }

    /// An image for the current protocol: kitty draws it with Unicode
    /// placeholders of our own, the rest goes through ratatui-image.
    fn new_pic(&self, image: image::DynamicImage) -> Pic {
        if self.picker.protocol_type() == ProtocolType::Kitty {
            Pic::Kitty(KittyImage::new(image))
        } else {
            Pic::Proto(self.picker.new_resize_protocol(image))
        }
    }

    /// Follow the tmux client looking at the pane. Kitty images are sized in
    /// cells and every terminal scales them itself, so they only need sending
    /// again to clients that attached since. Sixel and half blocks are
    /// encoded for one cell size, and another protocol needs every image
    /// encoded again: then this returns true, and the screen must be cleared.
    fn check_viewer(&mut self) -> bool {
        let updated = with_viewer(self.picker.clone());
        let kitty = updated.protocol_type() == ProtocolType::Kitty;
        let changed = updated.protocol_type() != self.picker.protocol_type()
            || (!kitty && cell_size(&updated) != cell_size(&self.picker));
        let clients = tmux_clients();
        if kitty && !changed && clients != self.clients {
            let pics = self
                .preview_proto
                .iter_mut()
                .chain(self.device_proto.iter_mut())
                .chain(self.entry_protos.values_mut());
            for pic in pics {
                if let Pic::Kitty(image) = pic {
                    image.resend();
                }
            }
        }
        self.clients = clients;
        if !changed {
            // Kitty only uses the cell size for the aspect ratio.
            self.picker = updated;
            return false;
        }
        {
            self.picker = updated;
            self.entry_protos.clear();
            self.device_proto = None;
            self.device_key = None;
            self.refresh_preview();
        }
        changed
    }

    // ---- state ----------------------------------------------------------

    fn reload_history(&mut self) {
        let selected = self.selected_entry().map(|e| e.base.clone());
        self.entries = self
            .history
            .as_ref()
            .and_then(|h| h.entries().ok())
            .unwrap_or_default();
        self.apply_filter();
        if let Some(base) = selected {
            if let Some(pos) = self
                .visible
                .iter()
                .position(|&i| self.entries[i].base == base)
            {
                self.list.select(Some(pos));
            }
        }
    }

    fn apply_filter(&mut self) {
        let query = self.filter.value.to_lowercase();
        self.visible = (0..self.entries.len())
            .filter(|&i| {
                query.is_empty() || self.entries[i].description.to_lowercase().contains(&query)
            })
            .collect();
        let selected = self
            .list
            .selected()
            .unwrap_or(0)
            .min(self.visible.len().saturating_sub(1));
        self.list
            .select((!self.visible.is_empty()).then_some(selected));
    }

    fn selected_entry(&self) -> Option<&Entry> {
        self.list
            .selected()
            .and_then(|i| self.visible.get(i))
            .map(|&i| &self.entries[i])
    }

    fn input(&self, field: Field) -> &str {
        self.inputs.get(&field).map_or("", |i| i.value.as_str())
    }

    fn number<T: std::str::FromStr>(&self, field: Field, default: T) -> T {
        self.input(field).trim().parse().unwrap_or(default)
    }

    /// The text size in mm, None (as big as fits) when empty or not a number.
    fn text_size(&self) -> Option<f32> {
        self.input(Field::TextSize).trim().parse().ok()
    }

    fn spec(&self) -> Option<Spec> {
        let black = self.toggles.contains(&Field::Black);
        Some(match self.mode {
            Mode::Text => Spec::Text {
                text: self.input(Field::Text).into(),
                font_size: self.text_size(),
            },
            Mode::Cable => Spec::Cable {
                text: self.input(Field::Text).into(),
                icon: icons::NAMES[self.icon].into(),
                font_size: self.number(Field::FontSize, 8.0),
                wrap: self.number(Field::Wrap, 16.0),
            },
            Mode::Qr => Spec::Qr {
                data: self.input(Field::QrData).into(),
                text: self.input(Field::QrText).into(),
                size: self.number(Field::QrSize, 64),
                black,
                font_size: self.text_size(),
            },
            Mode::Image => {
                let path = self.input(Field::ImagePath).trim();
                if path.is_empty() {
                    return None;
                }
                let path = match path.strip_prefix("~/") {
                    Some(rest) => std::env::var_os("HOME")
                        .map(PathBuf::from)
                        .unwrap_or_default()
                        .join(rest),
                    None => PathBuf::from(path),
                };
                Spec::Image {
                    path,
                    raw: self.toggles.contains(&Field::Raw),
                }
            }
            Mode::Netbox => Spec::Netbox {
                object: self
                    .netbox_list
                    .selected()
                    .and_then(|i| self.netbox_results.get(i))?
                    .clone(),
                qr_size: self.args.qr_size,
                black,
                long: self.toggles.contains(&Field::Long),
                vertical: self.toggles.contains(&Field::Vertical),
            },
        })
    }

    /// Use the font typed into the form; keep the previous one while the
    /// name does not resolve yet.
    fn reload_fonts(&mut self) {
        let font = self.input(Field::Font).trim().to_string();
        match Fonts::load((!font.is_empty()).then_some(font.as_str())) {
            Ok(fonts) => {
                self.fonts = Some(fonts);
                self.font_error = None;
            }
            Err(err) => self.font_error = Some(format!("{err:#}")),
        }
    }

    /// Fetch the selected device's type picture in the background.
    fn load_device_image(&mut self) {
        let object = (self.mode == Mode::Netbox)
            .then(|| {
                self.netbox_list
                    .selected()
                    .and_then(|i| self.netbox_results.get(i))
            })
            .flatten()
            .cloned();
        let key = object
            .as_ref()
            .map(|o| format!("{}:{}", netbox::kind(o), netbox::id(o)));
        if key == self.device_key {
            return;
        }
        self.device_key = key.clone();
        self.device_proto = None;
        let (Some(object), Some(key)) = (object, key) else {
            return;
        };
        if netbox::kind(&object) != "device" {
            return;
        }
        let Ok(netbox) = Netbox::new(self.args.netbox_url.clone(), self.args.netbox_token.clone())
        else {
            return;
        };
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Msg::DeviceImage(key, netbox.device_image(&object)));
        });
    }

    fn refresh_preview(&mut self) {
        self.load_device_image();
        self.preview_proto = None;
        self.preview = None;
        self.preview_error = None;
        let Some(spec) = self.spec() else { return };
        let empty = match &spec {
            Spec::Text { text, .. } | Spec::Cable { text, .. } => text.trim().is_empty(),
            Spec::Qr { data, .. } => data.is_empty(),
            _ => false,
        };
        if empty {
            return;
        }
        match spec.render(self.fonts.as_ref(), self.toggles.contains(&Field::Invert)) {
            Ok(label) => {
                if let Err(err) = raster::raster_lines(&label.image, label.raw) {
                    self.preview_error = Some(format!("{err:#}"));
                }
                self.preview_proto = Some(self.new_pic(self.on_tape(&label.image, label.raw)));
                self.preview = Some(label);
            }
            Err(err) => self.preview_error = Some(format!("{err:#}")),
        }
    }

    fn print(&mut self, label: Label, count: u32, recipe: Option<String>) {
        if self.busy {
            self.status = "Still printing…".into();
            return;
        }
        if let Err(err) = raster::raster_lines(&label.image, label.raw) {
            self.status = format!("Cannot print: {err:#}");
            return;
        }
        self.busy = true;
        self.progress = None;
        self.status = format!("Printing {}…", label.description);
        let tx = self.tx.clone();
        let printer = self.args.printer.clone();
        let history_dir = self.history.as_ref().map(|h| h.dir.clone());
        thread::spawn(move || {
            let result = print_in_background(
                &tx,
                printer.as_deref(),
                &label,
                count,
                history_dir,
                recipe.as_deref(),
            );
            let _ = tx.send(Msg::PrintDone(result.map_err(|e| format!("{e:#}"))));
        });
    }

    fn query_printer(&mut self) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.status = "Asking the printer…".into();
        let tx = self.tx.clone();
        let printer = self.args.printer.clone();
        thread::spawn(move || {
            let result = (|| -> Result<()> {
                let addr = printer::find_printer(printer.as_deref(), &mut |m| {
                    let _ = tx.send(Msg::Log(m.into()));
                })?;
                let status = printer::connect(addr)?.status()?;
                let _ = tx.send(Msg::Tape(
                    status.tape_summary(),
                    status.tape_colors(),
                    status.tape_width(),
                ));
                let errors = status.errors();
                let _ = tx.send(Msg::Log(if errors.is_empty() {
                    format!("{addr}: ready, {}", status.tape_summary())
                } else {
                    format!("{addr}: {}", errors.join(", "))
                }));
                Ok(())
            })();
            let _ = tx.send(Msg::PrintDone(result.map_err(|e| format!("{e:#}"))));
        });
    }

    fn search_netbox(&mut self) {
        let netbox = match Netbox::new(self.args.netbox_url.clone(), self.args.netbox_token.clone())
        {
            Ok(netbox) => netbox,
            Err(err) => {
                self.status = format!("{err:#}");
                return;
            }
        };
        let query = self.input(Field::NetboxQuery).to_string();
        self.status = format!("Searching NetBox for '{query}'…");
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Msg::NetboxResults(
                netbox.fetch(&query).map_err(|e| format!("{e:#}")),
            ));
        });
    }

    fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Log(line) => self.status = line,
            Msg::Progress(done, total) => self.progress = Some((done, total)),
            Msg::Tape(tape, colors, width) => {
                self.tape = Some(tape);
                let width = width.unwrap_or(self.tape_mm);
                if colors != self.tape_colors || width != self.tape_mm {
                    self.tape_colors = colors;
                    self.tape_mm = width;
                    self.entry_protos.clear();
                    self.refresh_preview();
                }
            }
            Msg::PrintDone(result) => {
                self.busy = false;
                self.progress = None;
                match result {
                    Ok(()) => {
                        if self.status.starts_with("Printing") || self.status.starts_with("Sending")
                        {
                            self.status = "Printed.".into();
                        }
                    }
                    Err(err) => self.status = format!("Error: {err}"),
                }
                self.reload_history();
            }
            Msg::NetboxResults(Ok(results)) => {
                self.status = format!("{} NetBox objects found", results.len());
                self.netbox_results = results;
                self.netbox_list
                    .select((!self.netbox_results.is_empty()).then_some(0));
                if !self.netbox_results.is_empty() {
                    self.focus = fields(self.mode)
                        .iter()
                        .position(|&f| f == Field::NetboxResults)
                        .unwrap_or(self.focus);
                }
                self.refresh_preview();
            }
            Msg::NetboxResults(Err(err)) => self.status = format!("NetBox: {err}"),
            Msg::DeviceImage(key, path) => {
                if self.device_key.as_deref() == Some(key.as_str()) {
                    self.device_proto = path
                        .and_then(|p| image::open(p).ok())
                        .map(|image| self.new_pic(image));
                }
            }
        }
    }

    // ---- keys -----------------------------------------------------------

    fn on_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if (ctrl && key.code == KeyCode::Char('c')) || (alt && key.code == KeyCode::Char('Q')) {
            self.quit = true;
            return;
        }
        if let Some(popup) = self.popup.take() {
            self.on_popup_key(popup, key);
            return;
        }
        match key.code {
            KeyCode::Char('h') if ctrl => self.tab = Tab::History,
            // Without the kitty keyboard protocol (tmux), Ctrl-H arrives as
            // Backspace: take it as Ctrl-H where nothing is being typed.
            KeyCode::Backspace if !self.typing() => self.tab = Tab::History,
            KeyCode::Char('n') if ctrl => self.tab = Tab::Compose,
            KeyCode::Char('p') if ctrl => self.print_current(),
            KeyCode::Char('s') if ctrl => self.query_printer(),
            _ => match self.tab {
                Tab::History => self.on_history_key(key),
                Tab::Compose => self.on_compose_key(key),
            },
        }
    }

    /// Whether keys go to a text field right now.
    fn typing(&self) -> bool {
        match self.tab {
            Tab::History => self.filtering,
            Tab::Compose => fields(self.mode)
                .get(self.focus)
                .is_some_and(|f| f.is_input()),
        }
    }

    fn print_current(&mut self) {
        match self.tab {
            Tab::History => {
                if let Some(entry) = self.selected_entry().cloned() {
                    match entry.image() {
                        Ok(image) => self.print(
                            Label {
                                image,
                                raw: entry.raw,
                                mode: entry.mode.clone(),
                                description: entry.description,
                            },
                            self.history_count,
                            entry.recipe.clone(),
                        ),
                        Err(err) => self.status = format!("{err:#}"),
                    }
                }
            }
            Tab::Compose => match self.preview.clone() {
                Some(label) => {
                    let count = self.number(Field::Count, 1u32).max(1);
                    let recipe = self.recipe();
                    save_settings(&recipe);
                    self.print(label, count, Some(recipe.to_string()));
                }
                None => {
                    self.status = self
                        .preview_error
                        .clone()
                        .unwrap_or_else(|| "Nothing to print yet.".into());
                }
            },
        }
    }

    fn on_popup_key(&mut self, popup: Popup, key: KeyEvent) {
        match popup {
            Popup::Help => {}
            Popup::Font {
                filter,
                list,
                before,
            } => self.on_font_key(filter, list, before, key),
            Popup::Delete => {
                if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                    if let (Some(history), Some(entry)) =
                        (&self.history, self.selected_entry().cloned())
                    {
                        match history.remove(&entry) {
                            Ok(()) => self.status = format!("Deleted {}", entry.description),
                            Err(err) => self.status = format!("{err:#}"),
                        }
                        self.reload_history();
                    }
                }
            }
            Popup::Rename(mut input) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    if let (Some(history), Some(entry)) =
                        (&self.history, self.selected_entry().cloned())
                    {
                        match history.rename(&entry, &input.value) {
                            Ok(_) => self.status = format!("Renamed to {}", input.value.trim()),
                            Err(err) => self.status = format!("{err:#}"),
                        }
                        self.reload_history();
                    }
                }
                _ => {
                    input.handle(key);
                    self.popup = Some(Popup::Rename(input));
                }
            },
        }
    }

    fn on_history_key(&mut self, key: KeyEvent) {
        if self.filtering {
            match key.code {
                KeyCode::Esc => {
                    self.filter = Input::default();
                    self.filtering = false;
                }
                KeyCode::Enter | KeyCode::Down | KeyCode::Up => self.filtering = false,
                _ => {}
            }
            if self.filtering && self.filter.handle(key) {
                self.list.select(Some(0));
            }
            self.apply_filter();
            return;
        }
        let len = self.visible.len();
        let move_to = |state: &mut ListState, pos: usize| {
            state.select((len > 0).then_some(pos.min(len.saturating_sub(1))))
        };
        let current = self.list.selected().unwrap_or(0);
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc if !self.filter.value.is_empty() => {
                self.filter = Input::default();
                self.apply_filter();
            }
            KeyCode::Down | KeyCode::Char('j') => move_to(&mut self.list, current + 1),
            KeyCode::Up | KeyCode::Char('k') => move_to(&mut self.list, current.saturating_sub(1)),
            KeyCode::PageDown => move_to(&mut self.list, current + 10),
            KeyCode::PageUp => move_to(&mut self.list, current.saturating_sub(10)),
            KeyCode::Home | KeyCode::Char('g') => move_to(&mut self.list, 0),
            KeyCode::End | KeyCode::Char('G') => move_to(&mut self.list, len.saturating_sub(1)),
            KeyCode::Char('/') => self.filtering = true,
            KeyCode::Enter | KeyCode::Char('p') => self.print_current(),
            KeyCode::Char('+' | '=') => self.history_count = (self.history_count + 1).min(99),
            KeyCode::Char('-') => self.history_count = self.history_count.saturating_sub(1).max(1),
            KeyCode::Char('r') => {
                if let Some(entry) = self.selected_entry() {
                    self.popup = Some(Popup::Rename(Input::new(&entry.description)));
                }
            }
            KeyCode::Char('e') => self.edit_selected(),
            KeyCode::Char('d') | KeyCode::Delete => {
                if self.selected_entry().is_some() {
                    self.popup = Some(Popup::Delete);
                }
            }
            KeyCode::Char('n') | KeyCode::Tab => self.tab = Tab::Compose,
            KeyCode::Char('s') => self.query_printer(),
            KeyCode::Char('?') => self.popup = Some(Popup::Help),
            _ => {}
        }
    }

    fn on_compose_key(&mut self, key: KeyEvent) {
        let fields = fields(self.mode);
        self.focus = self.focus.min(fields.len() - 1);
        let field = fields[self.focus];
        let mut changed = false;
        match key.code {
            KeyCode::Esc => self.tab = Tab::History,
            KeyCode::Tab => self.focus = (self.focus + 1) % fields.len(),
            KeyCode::BackTab => self.focus = (self.focus + fields.len() - 1) % fields.len(),
            // Up and Down move through the results and leave them at either end.
            KeyCode::Down
                if field == Field::NetboxResults
                    && self
                        .netbox_list
                        .selected()
                        .is_some_and(|i| i + 1 < self.netbox_results.len()) =>
            {
                self.netbox_list
                    .select(self.netbox_list.selected().map(|i| i + 1));
                changed = true;
            }
            KeyCode::Up
                if field == Field::NetboxResults
                    && self.netbox_list.selected().is_some_and(|i| i > 0) =>
            {
                self.netbox_list
                    .select(self.netbox_list.selected().map(|i| i - 1));
                changed = true;
            }
            KeyCode::Down => self.focus = (self.focus + 1) % fields.len(),
            KeyCode::Up => self.focus = (self.focus + fields.len() - 1) % fields.len(),
            KeyCode::Enter if field == Field::NetboxQuery => self.search_netbox(),
            KeyCode::Enter if field == Field::Font => self.open_font_picker(""),
            // Print is Ctrl-P only: Enter after typing must not waste tape.
            KeyCode::Enter => self.focus = (self.focus + 1) % fields.len(),
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if field.is_choice() => {
                self.change_value(field, key.code != KeyCode::Left);
                changed = true;
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char('-' | '+')
                if field.steps().is_some() =>
            {
                changed = self.step_number(
                    field,
                    matches!(key.code, KeyCode::Right | KeyCode::Char('+')),
                );
            }
            KeyCode::Left | KeyCode::Right if field == Field::Font => {
                changed = self.cycle_font(key.code == KeyCode::Right);
            }
            KeyCode::Char(' ') if field == Field::Font => self.open_font_picker(""),
            KeyCode::Char(c) if field == Field::Font && !c.is_control() => {
                self.open_font_picker(&c.to_string());
            }
            _ if field.is_input() => {
                let input = self.inputs.entry(field).or_default();
                changed = input.handle(key);
            }
            _ => {}
        }
        if changed {
            self.after_change(field);
        }
    }

    /// Cycle a type or icon, or flip a toggle.
    fn change_value(&mut self, field: Field, forward: bool) {
        match field {
            Field::Mode => {
                let step = if forward { 1 } else { Mode::ALL.len() - 1 };
                let index = Mode::ALL.iter().position(|&m| m == self.mode).unwrap_or(0);
                self.mode = Mode::ALL[(index + step) % Mode::ALL.len()];
            }
            Field::Icon => {
                let step = if forward { 1 } else { icons::NAMES.len() - 1 };
                self.icon = (self.icon + step) % icons::NAMES.len();
            }
            f if f.is_toggle() => {
                if !self.toggles.remove(&f) {
                    self.toggles.insert(f);
                }
            }
            _ => {}
        }
    }

    /// Step a number field up or down within its range. An empty text size
    /// (auto) starts from about the size auto picks. Returns whether it changed.
    fn step_number(&mut self, field: Field, up: bool) -> bool {
        let Some((step, min, max)) = field.steps() else {
            return false;
        };
        let current = self
            .input(field)
            .trim()
            .parse::<f32>()
            .ok()
            .or(match field {
                Field::TextSize if self.mode == Mode::Qr => Some(3.0),
                Field::TextSize => Some(12.0),
                _ => None,
            });
        let Some(current) = current else {
            return false;
        };
        // Snap to the step grid, then move one step.
        let snapped = (current / step).round() * step;
        let next = if up {
            if snapped > current {
                snapped
            } else {
                snapped + step
            }
        } else if snapped < current {
            snapped
        } else {
            snapped - step
        }
        .clamp(min, max);
        let text = format_number(next);
        if text == self.input(field) {
            return false;
        }
        self.inputs.insert(field, Input::new(&text));
        true
    }

    fn families(&mut self) -> &[String] {
        self.font_families
            .get_or_insert_with(|| crate::render::font_families().unwrap_or_default())
    }

    /// Choices for the font field: the default (empty) and every family.
    fn font_choices(&mut self) -> Vec<String> {
        std::iter::once(String::new())
            .chain(self.families().iter().cloned())
            .collect()
    }

    /// The next or previous installed family. Returns whether it changed.
    fn cycle_font(&mut self, forward: bool) -> bool {
        let choices = self.font_choices();
        let current = self.input(Field::Font).trim().to_lowercase();
        let family = current.split(':').next().unwrap_or("").to_string();
        let index = choices
            .iter()
            .position(|c| c.to_lowercase() == family)
            .map_or(0, |i| {
                if forward {
                    (i + 1) % choices.len()
                } else {
                    (i + choices.len() - 1) % choices.len()
                }
            });
        self.inputs.insert(Field::Font, Input::new(&choices[index]));
        true
    }

    fn open_font_picker(&mut self, filter: &str) {
        let before = self.input(Field::Font).to_string();
        let mut list = ListState::default();
        list.select(Some(0));
        self.families();
        self.popup = Some(Popup::Font {
            filter: Input::new(filter),
            list,
            before,
        });
    }

    /// The font choices matching the picker's filter.
    fn font_matches(&self, filter: &str) -> Vec<String> {
        let filter = filter.trim().to_lowercase();
        std::iter::once(String::new())
            .chain(self.font_families.iter().flatten().cloned())
            .filter(|f| {
                if filter.is_empty() {
                    true
                } else if f.is_empty() {
                    "default".contains(&filter)
                } else {
                    f.to_lowercase().contains(&filter)
                }
            })
            .collect()
    }

    fn on_font_key(
        &mut self,
        mut filter: Input,
        mut list: ListState,
        before: String,
        key: KeyEvent,
    ) {
        let set_font = |app: &mut Self, font: &str| {
            if app.input(Field::Font) != font {
                app.inputs.insert(Field::Font, Input::new(font));
                app.after_change(Field::Font);
            }
        };
        match key.code {
            KeyCode::Esc => {
                set_font(self, &before);
                return;
            }
            KeyCode::Enter => {
                let matches = self.font_matches(&filter.value);
                if let Some(font) = list.selected().and_then(|i| matches.get(i)) {
                    let font = font.clone();
                    set_font(self, &font);
                }
                return;
            }
            KeyCode::Down | KeyCode::Up => {
                let len = self.font_matches(&filter.value).len();
                let current = list.selected().unwrap_or(0);
                let next = if key.code == KeyCode::Down {
                    (current + 1).min(len.saturating_sub(1))
                } else {
                    current.saturating_sub(1)
                };
                list.select(Some(next));
            }
            _ => {
                if filter.handle(key) {
                    list.select(Some(0));
                }
            }
        }
        // Show the highlighted font in the preview right away.
        let matches = self.font_matches(&filter.value);
        if let Some(font) = list.selected().and_then(|i| matches.get(i)) {
            let font = font.clone();
            set_font(self, &font);
        }
        self.popup = Some(Popup::Font {
            filter,
            list,
            before,
        });
    }

    fn after_change(&mut self, field: Field) {
        if field == Field::Font {
            self.reload_fonts();
        }
        if field != Field::NetboxQuery && field != Field::Count {
            self.refresh_preview();
        }
    }

    // ---- mouse ----------------------------------------------------------

    fn on_mouse(&mut self, mouse: MouseEvent) {
        if self.popup.is_some() {
            return;
        }
        let (x, y) = (mouse.column, mouse.row);
        let inside = |r: Rect| x >= r.x && x < r.right() && y >= r.y && y < r.bottom();
        match mouse.kind {
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let down = mouse.kind == MouseEventKind::ScrollDown;
                if self.tab == Tab::History {
                    let len = self.visible.len();
                    let current = self.list.selected().unwrap_or(0);
                    let next = if down {
                        (current + 1).min(len.saturating_sub(1))
                    } else {
                        current.saturating_sub(1)
                    };
                    self.list.select((len > 0).then_some(next));
                } else if inside(self.netbox_area) && !self.netbox_results.is_empty() {
                    let len = self.netbox_results.len();
                    let current = self.netbox_list.selected().unwrap_or(0);
                    let next = if down {
                        (current + 1).min(len - 1)
                    } else {
                        current.saturating_sub(1)
                    };
                    self.netbox_list.select(Some(next));
                    self.refresh_preview();
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let double = self.last_click.is_some_and(|(at, cx, cy)| {
                    at.elapsed() < Duration::from_millis(400) && cx == x && cy == y
                });
                self.last_click = Some((Instant::now(), x, y));
                if let Some(&(_, tab)) = self.tab_areas.iter().find(|(r, _)| inside(*r)) {
                    self.tab = tab;
                    return;
                }
                match self.tab {
                    Tab::History => self.click_history(x, y, double),
                    Tab::Compose => self.click_compose(x, y, double),
                }
            }
            _ => {}
        }
    }

    fn click_history(&mut self, x: u16, y: u16, double: bool) {
        let area = self.history_area.inner(Margin::new(1, 1));
        if x < area.x || x >= area.right() || y < area.y || y >= area.bottom() {
            return;
        }
        let index = self.list.offset() + usize::from(y - area.y);
        if index < self.visible.len() {
            self.filtering = false;
            self.list.select(Some(index));
            if double {
                self.print_current();
            }
        }
    }

    fn click_compose(&mut self, x: u16, y: u16, double: bool) {
        let inside = |r: Rect| x >= r.x && x < r.right() && y >= r.y && y < r.bottom();
        let fields = fields(self.mode);
        let Some(&(index, label, value)) = self
            .field_areas
            .iter()
            .find(|(_, l, v)| inside(*l) || inside(*v))
        else {
            return;
        };
        let Some(&field) = fields.get(index) else {
            return;
        };
        self.focus = index;
        match field {
            Field::NetboxResults if inside(value) => {
                let row = self.netbox_list.offset() + usize::from(y - value.y);
                if row < self.netbox_results.len() {
                    self.netbox_list.select(Some(row));
                    self.refresh_preview();
                    if double {
                        self.print_current();
                    }
                }
            }
            f if f.is_choice() && inside(value) => {
                // The left arrow of "◀ value ▶" goes back, the rest forward.
                let forward = f.is_toggle() || x > value.x + 1;
                self.change_value(f, forward);
                self.after_change(f);
            }
            f if f.is_input() && inside(value) => {
                if let Some(input) = self.inputs.get_mut(&f) {
                    input.cursor = usize::from(x - value.x).min(input.value.chars().count());
                }
            }
            _ => {
                let _ = label;
            }
        }
    }

    // ---- drawing --------------------------------------------------------

    fn draw(&mut self, frame: &mut Frame) {
        frame.render_widget(
            Block::new().style(Style::new().bg(BASE).fg(TEXT)),
            frame.area(),
        );
        let [header, body, status, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(frame.area());

        self.draw_header(frame, header);
        match self.tab {
            Tab::History => self.draw_history(frame, body),
            Tab::Compose => self.draw_compose(frame, body),
        }
        self.draw_status(frame, status);
        self.draw_footer(frame, footer);

        match &self.popup {
            Some(Popup::Rename(input)) => {
                let area = centered(frame.area(), 60, 3);
                frame.render_widget(Clear, area);
                let block = panel("Rename", GOLD);
                let inner = block.inner(area);
                frame.render_widget(Paragraph::new(input.value.as_str()).block(block), area);
                frame.set_cursor_position((inner.x + input.cursor as u16, inner.y));
            }
            Some(Popup::Delete) => {
                let name = self
                    .selected_entry()
                    .map(|e| e.description.clone())
                    .unwrap_or_default();
                let area = centered(frame.area(), 60, 3);
                frame.render_widget(Clear, area);
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::from("Delete "),
                        Span::from(format!("'{name}'")).fg(GOLD).bold(),
                        Span::from(" from the history? "),
                        Span::from("(y/n)").fg(ROSE).bold(),
                    ]))
                    .block(panel("Delete", ROSE)),
                    area,
                );
            }
            Some(Popup::Font { filter, list, .. }) => {
                let matches = self.font_matches(&filter.value);
                let area = centered(frame.area(), 52, 22);
                frame.render_widget(Clear, area);
                let block = panel(&format!("Font ({})", matches.len()), VIOLET);
                let inner = block.inner(area);
                frame.render_widget(block, area);
                let [search, list_area] =
                    Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).areas(inner);
                frame.render_widget(
                    Line::from(vec![
                        Span::from(" › ").fg(MINT),
                        Span::from(filter.value.clone()).fg(TEXT),
                    ]),
                    search,
                );
                frame.set_cursor_position((search.x + 3 + filter.cursor as u16, search.y));
                let items: Vec<ListItem> = matches
                    .iter()
                    .map(|f| {
                        ListItem::new(if f.is_empty() {
                            Line::from(Span::from("default (DejaVu Sans)").fg(DIM).italic())
                        } else {
                            Line::from(Span::from(f.clone()).fg(TEXT))
                        })
                    })
                    .collect();
                let mut state = list.clone();
                frame.render_stateful_widget(
                    List::new(items)
                        .highlight_style(Style::new().bg(PICK).fg(VIOLET).bold())
                        .highlight_symbol("▸ "),
                    list_area,
                    &mut state,
                );
            }
            Some(Popup::Help) => {
                let lines = help_lines();
                let area = centered(frame.area(), 56, lines.len() as u16 + 2);
                frame.render_widget(Clear, area);
                frame.render_widget(Paragraph::new(lines).block(panel("Keys", VIOLET)), area);
            }
            None => {}
        }
    }

    fn draw_header(&mut self, frame: &mut Frame, area: Rect) {
        const BRAND: &str = " 󰓹 printlabel ";
        let brand_width = BRAND.chars().count() as u16;
        let [brand, left, right] = Layout::horizontal([
            Constraint::Length(brand_width + 1),
            Constraint::Min(30),
            Constraint::Length(44),
        ])
        .areas(area);
        frame.render_widget(
            Line::from(Span::from(BRAND).fg(BASE).bg(VIOLET).bold()),
            brand,
        );
        let tabs = Tabs::new(vec![" History [Ctrl-H] ", " New label [Ctrl-N] "])
            .select(match self.tab {
                Tab::History => 0,
                Tab::Compose => 1,
            })
            .style(Style::new().fg(DIM))
            .highlight_style(Style::new().fg(VIOLET).bg(PICK).bold())
            .padding("", "")
            .divider("");
        frame.render_widget(tabs, left);
        let history_width = " History [Ctrl-H] ".chars().count() as u16;
        let compose_width = " New label [Ctrl-N] ".chars().count() as u16;
        self.tab_areas = vec![
            (
                Rect {
                    width: history_width,
                    ..left
                },
                Tab::History,
            ),
            (
                Rect {
                    x: left.x + history_width,
                    width: compose_width,
                    ..left
                },
                Tab::Compose,
            ),
        ];
        let tape = match &self.tape {
            Some(tape) if tape != "no tape" => Line::from(vec![
                Span::from("● ").fg(MINT),
                Span::from(format!("{tape} ")).fg(TEXT),
            ]),
            Some(tape) => Line::from(vec![
                Span::from("● ").fg(ROSE),
                Span::from(format!("{tape} ")).fg(ROSE),
            ]),
            None => Line::from(vec![
                Span::from("○ ").fg(GOLD),
                Span::from("printer ? ").fg(DIM),
                Span::from("Ctrl-S ").fg(GOLD),
            ]),
        };
        frame.render_widget(tape.right_aligned(), right);
    }

    fn draw_status(&self, frame: &mut Frame, area: Rect) {
        let error = self.status.starts_with("Error");
        let mut spans = Vec::new();
        if !self.status.is_empty() {
            spans.extend([
                Span::from(if error { " ✗ " } else { " › " }).fg(if error { ROSE } else { MINT }),
                Span::from(self.status.clone()).fg(if error { ROSE } else { GOLD }),
            ]);
        }
        if let Some((done, total)) = self.progress {
            let width = 20;
            let filled = done * width / total.max(1);
            spans.extend([
                Span::from("  "),
                Span::from("━".repeat(filled)).fg(MINT),
                Span::from("━".repeat(width - filled)).fg(PICK),
                Span::from(format!(" {done}/{total}")).fg(DIM),
            ]);
        }
        frame.render_widget(Line::from(spans), area);
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect) {
        let keys: &[(&str, &str)] = match (self.tab, self.filtering) {
            (Tab::History, true) => &[("type", "filter"), ("Enter", "done"), ("Esc", "clear")],
            (Tab::History, false) => &[
                ("Enter", "print"),
                ("e", "edit"),
                ("+/-", "copies"),
                ("/", "filter"),
                ("r", "rename"),
                ("d", "delete"),
                ("n", "new"),
                ("s", "printer"),
                ("?", "help"),
                ("q", "quit"),
            ],
            (Tab::Compose, _) => &[
                ("Tab/↑↓", "field"),
                ("←→/Space", "change"),
                ("Ctrl-P", "print"),
                ("Esc", "history"),
                ("Ctrl-S", "printer"),
                ("Ctrl-C", "quit"),
            ],
        };
        let spans: Vec<Span> = keys
            .iter()
            .flat_map(|(k, v)| {
                [
                    Span::from(format!(" {k}")).fg(VIOLET).bold(),
                    Span::from(format!(" {v} ")).fg(DIM),
                ]
            })
            .collect();
        frame.render_widget(Line::from(spans), area);
    }

    fn draw_history(&mut self, frame: &mut Frame, area: Rect) {
        let [list_area, detail_area] =
            Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
                .areas(area);

        let title = if self.filter.value.is_empty() && !self.filtering {
            format!(" History ({}) ", self.entries.len())
        } else {
            format!(
                " History: /{} ({}/{}) ",
                self.filter.value,
                self.visible.len(),
                self.entries.len()
            )
        };
        let items: Vec<ListItem> = self
            .visible
            .iter()
            .map(|&i| {
                let e = &self.entries[i];
                ListItem::new(Line::from(vec![
                    Span::from(format!("{:>3} ", i + 1)).fg(DIM),
                    Span::from(mode_icon(&e.mode)).fg(mode_color(&e.mode)),
                    Span::from(" "),
                    Span::from(e.description.clone()).fg(TEXT),
                    Span::from(format!("  ×{}", e.prints)).fg(DIM),
                ]))
            })
            .collect();
        let empty = items.is_empty();
        let list = List::new(items)
            .block(panel(title.trim(), VIOLET))
            .highlight_style(Style::new().bg(PICK).add_modifier(Modifier::BOLD))
            .highlight_symbol("▸ ");
        frame.render_stateful_widget(list, list_area, &mut self.list);
        self.history_area = list_area;
        if empty {
            let hint = if self.entries.is_empty() {
                "No labels printed yet.\nPress n to make one."
            } else {
                "Nothing matches the filter."
            };
            frame.render_widget(
                Paragraph::new(hint).fg(DIM),
                list_area.inner(Margin::new(2, 2)),
            );
        }
        if self.filtering {
            let x = list_area.x + 11 + self.filter.cursor as u16;
            frame.set_cursor_position((x.min(list_area.right().saturating_sub(2)), list_area.y));
        }

        let block = panel("Label", MINT);
        let inner = block.inner(detail_area);
        frame.render_widget(block, detail_area);
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        let [image_area, info_area] =
            Layout::vertical([Constraint::Min(4), Constraint::Length(7)]).areas(inner);

        if !self.entry_protos.contains_key(&entry.base) {
            if let Ok(image) = entry.image() {
                let pic = self.new_pic(self.on_tape(&image, entry.raw));
                self.entry_protos.insert(entry.base.clone(), pic);
            }
        }
        let cell = cell_size(&self.picker);
        if let Some(pic) = self.entry_protos.get_mut(&entry.base) {
            draw_pic(frame, image_area, pic, cell, Fit::Shrink);
        }

        let size = entry.image().map(|i| size_text(&i)).unwrap_or_default();
        let info = vec![
            kv("Name", &entry.description),
            Line::from(vec![
                Span::from(format!("{:<13}", "Type")).fg(ACCENT),
                Span::from(format!("{} {}", mode_icon(&entry.mode), entry.mode))
                    .fg(mode_color(&entry.mode)),
            ]),
            kv(
                "Printed",
                &format!(
                    "{} times, last {} on {}",
                    entry.prints,
                    entry.last_printed(),
                    entry.host
                ),
            ),
            kv("First", &entry.first_printed()),
            kv("Size", &size),
            kv("Copies", &format!("{} (+/-)", self.history_count)),
        ];
        frame.render_widget(Paragraph::new(info), info_area);
    }

    fn draw_compose(&mut self, frame: &mut Frame, area: Rect) {
        let fields = fields(self.mode);
        self.focus = self.focus.min(fields.len() - 1);
        // The form on top, as high as its fields (NetBox results get a few
        // rows), and the full-width preview below: labels are long and flat.
        let results_rows = if fields.contains(&Field::NetboxResults) {
            7
        } else {
            0
        };
        let form_height = fields.len() as u16 + results_rows + 2;
        let [form_area, preview_area] =
            Layout::vertical([Constraint::Length(form_height), Constraint::Min(6)]).areas(area);

        let block = panel("New label", VIOLET);
        let inner = block.inner(form_area);
        frame.render_widget(block, form_area);

        let heights: Vec<Constraint> = fields
            .iter()
            .map(|f| {
                if *f == Field::NetboxResults {
                    Constraint::Min(4)
                } else {
                    Constraint::Length(1)
                }
            })
            .collect();
        let rows = Layout::vertical(heights).spacing(0).split(inner);
        self.field_areas.clear();
        self.netbox_area = Rect::default();
        for (i, (&field, row)) in fields.iter().zip(rows.iter()).enumerate() {
            let focused = i == self.focus;
            let [label_area, value_area] =
                Layout::horizontal([Constraint::Length(17), Constraint::Min(5)]).areas(*row);
            self.field_areas.push((i, label_area, value_area));
            if field == Field::NetboxResults {
                self.netbox_area = value_area;
            }
            if focused && field != Field::NetboxResults {
                frame.render_widget(Block::new().style(Style::new().bg(PICK)), *row);
            }
            let label_style = if focused {
                Style::new().fg(VIOLET).bold()
            } else {
                Style::new().fg(DIM)
            };
            frame.render_widget(
                Line::from(vec![
                    Span::from(if focused { "▸ " } else { "  " }).fg(VIOLET),
                    Span::from(field.label()).style(label_style),
                ]),
                label_area,
            );
            let value_style = if focused {
                Style::new().fg(TEXT).bold()
            } else {
                Style::new().fg(TEXT)
            };
            let choice = |value: String, color: Color| {
                Line::from(vec![
                    Span::from("◀ ").fg(if focused { VIOLET } else { DIM }),
                    Span::from(value).style(value_style.fg(color)),
                    Span::from(" ▶").fg(if focused { VIOLET } else { DIM }),
                ])
            };
            match field {
                Field::Mode => frame.render_widget(
                    choice(
                        format!("{} {}", mode_icon(self.mode.key()), self.mode.name()),
                        mode_color(self.mode.key()),
                    ),
                    value_area,
                ),
                Field::Icon => frame.render_widget(
                    choice(icons::NAMES[self.icon].to_string(), TEXT),
                    value_area,
                ),
                f if f.is_toggle() => {
                    let on = self.toggles.contains(&f);
                    frame.render_widget(
                        if on {
                            Line::from(vec![
                                Span::from("● ").fg(MINT),
                                Span::from("on").style(value_style.fg(MINT)),
                            ])
                        } else {
                            Line::from(vec![
                                Span::from("○ ").fg(DIM),
                                Span::from("off").style(value_style.fg(DIM)),
                            ])
                        },
                        value_area,
                    );
                }
                Field::NetboxResults => {
                    let items: Vec<ListItem> = self
                        .netbox_results
                        .iter()
                        .map(|o| ListItem::new(netbox::one_line(o)))
                        .collect();
                    let hint = items.is_empty();
                    let list = List::new(items)
                        .style(Style::new().fg(TEXT))
                        .highlight_style(Style::new().bg(PICK).bold())
                        .highlight_symbol("▸ ");
                    frame.render_stateful_widget(list, value_area, &mut self.netbox_list);
                    if hint {
                        frame.render_widget(Line::from("type a query, Enter").fg(DIM), value_area);
                    }
                }
                _ => {
                    let input = self.inputs.get(&field).cloned().unwrap_or_default();
                    let style = if focused {
                        Style::new().fg(TEXT).bold()
                    } else {
                        Style::new().fg(TEXT)
                    };
                    let stepper = field.steps().is_some();
                    let shown = if input.value.is_empty() && field == Field::TextSize {
                        Span::from("auto").fg(DIM).italic()
                    } else if input.value.is_empty() && field == Field::Font {
                        Span::from("default").fg(DIM).italic()
                    } else {
                        Span::from(input.value.clone()).style(style)
                    };
                    let mut spans = Vec::new();
                    if stepper && focused {
                        spans.push(Span::from("◀ ").fg(VIOLET));
                    }
                    spans.push(shown);
                    if stepper && focused {
                        spans.push(Span::from(" ▶").fg(VIOLET));
                    } else if field == Field::Font && focused {
                        spans.push(Span::from("  Enter: pick, ←→: next").fg(DIM));
                    }
                    frame.render_widget(Line::from(spans), value_area);
                    if focused && field != Field::Font {
                        let offset = if stepper { 2 } else { 0 };
                        let cursor = if input.value.is_empty() {
                            0
                        } else {
                            input.cursor as u16
                        };
                        frame.set_cursor_position((value_area.x + offset + cursor, value_area.y));
                    }
                }
            }
        }

        let block = panel("Preview", MINT);
        let inner = block.inner(preview_area);
        frame.render_widget(block, preview_area);
        // NetBox: the object's details and device type picture on the right.
        let side_width = if self.mode == Mode::Netbox { 40 } else { 0 };
        let [inner, side_area] = Layout::horizontal([
            Constraint::Percentage(100 - side_width),
            Constraint::Percentage(side_width),
        ])
        .areas(inner);
        let [image_area, info_area] =
            Layout::vertical([Constraint::Min(4), Constraint::Length(4)]).areas(inner);
        let cell = cell_size(&self.picker);
        if let Some(pic) = self.preview_proto.as_mut() {
            draw_pic(frame, image_area, pic, cell, Fit::Shrink);
        }
        let mut info = Vec::new();
        if let Some(label) = &self.preview {
            info.push(kv("Size", &size_text(&label.image)));
            info.push(kv("History name", &label.description));
        }
        if let Some(err) = &self.preview_error {
            info.push(Line::from(format!("✗ {err}")).fg(ROSE));
        }
        if let Some(err) = &self.font_error {
            info.push(Line::from(format!("✗ {err}")).fg(ROSE));
        }
        frame.render_widget(Paragraph::new(info).wrap(Wrap { trim: true }), info_area);
        if self.mode == Mode::Netbox {
            if let Some(object) = self
                .netbox_list
                .selected()
                .and_then(|i| self.netbox_results.get(i))
            {
                let lines: Vec<Line> = netbox::summary(object)
                    .into_iter()
                    .filter(|(_, v)| !v.is_empty())
                    .map(|(k, v)| kv(k, &v))
                    .collect();
                let [picture, details] =
                    Layout::vertical([Constraint::Min(0), Constraint::Length(lines.len() as u16)])
                        .areas(side_area);
                frame.render_widget(Paragraph::new(lines), details);
                let cell = cell_size(&self.picker);
                if let Some(pic) = self.device_proto.as_mut() {
                    draw_pic(frame, picture, pic, cell, Fit::Fill);
                }
            }
        }
    }
}

fn print_in_background(
    tx: &Sender<Msg>,
    printer: Option<&str>,
    label: &Label,
    count: u32,
    history_dir: Option<PathBuf>,
    recipe: Option<&str>,
) -> Result<()> {
    let lines = raster::raster_lines(&label.image, label.raw)?;
    let log = |m: &str| {
        let _ = tx.send(Msg::Log(m.into()));
    };
    log("Looking for the printer…");
    let addr = printer::find_printer(printer, &mut |m| log(m))?;
    log(&format!("Connecting to {addr}…"));
    let mut conn = printer::connect(addr)?;
    for copy in 1..=count {
        printer::print_job(&mut conn, &lines, &mut |event| match event {
            PrintEvent::Message(m) => {
                let prefix = if count > 1 {
                    format!("[{copy}/{count}] ")
                } else {
                    String::new()
                };
                log(&format!("{prefix}{m}"));
            }
            PrintEvent::Status(status) => {
                let _ = tx.send(Msg::Tape(
                    status.tape_summary(),
                    status.tape_colors(),
                    status.tape_width(),
                ));
            }
            PrintEvent::Progress(done, total) => {
                let _ = tx.send(Msg::Progress(done, total));
            }
        })?;
    }
    log(&format!("Printed {} ({count}×).", label.description));
    if history::enabled() {
        if let Some(dir) = history_dir {
            History::open(Some(&dir))?.record(
                &label.image,
                &label.mode,
                &label.description,
                label.raw,
                count,
                recipe,
            )?;
        }
    }
    Ok(())
}

/// `image` with black as `text` and white as `tape`, the greys in between.
fn tinted(image: &DynamicImage, text: [u8; 3], tape: [u8; 3]) -> DynamicImage {
    let mut rgba = image.to_rgba8();
    for pixel in rgba.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let light = (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000;
        let mix = |dark: u8, bright: u8| {
            ((u32::from(dark) * (255 - light) + u32::from(bright) * light) / 255) as u8
        };
        pixel.0 = [
            mix(text[0], tape[0]),
            mix(text[1], tape[1]),
            mix(text[2], tape[2]),
            a,
        ];
    }
    DynamicImage::ImageRgba8(rgba)
}

/// Where the settings of the last print are kept.
fn settings_path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
        })?;
    Some(dir.join("printlabel/last-settings.json"))
}

fn save_settings(recipe: &Value) {
    if let Some(path) = settings_path() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, recipe.to_string());
    }
}

fn load_settings() -> Option<Value> {
    let text = std::fs::read_to_string(settings_path()?).ok()?;
    serde_json::from_str(&text).ok()
}

/// The label on a little white margin with a grey frame.
/// Tape width assumed until the printer reports the loaded tape.
const DEFAULT_TAPE_MM: u8 = 12;

/// `image` centred on a strip `tape_px` high (at most the print head), white
/// where the label leaves the tape blank; rows past the tape's edges are cut
/// off. Images taller than the head are not labels and stay as they are.
fn across_tape(image: &DynamicImage, tape_px: u32) -> DynamicImage {
    let tape_px = tape_px.clamp(1, raster::HEAD_DOTS);
    if image.height() > raster::HEAD_DOTS || image.height() == tape_px {
        return image.clone();
    }
    let mut out =
        image::RgbaImage::from_pixel(image.width(), tape_px, image::Rgba([255, 255, 255, 255]));
    let y = (i64::from(tape_px) - i64::from(image.height())) / 2;
    image::imageops::overlay(&mut out, &image.to_rgba8(), 0, y);
    DynamicImage::ImageRgba8(out)
}

fn padded(image: &DynamicImage) -> DynamicImage {
    term::framed(image)
}

fn size_text(image: &DynamicImage) -> String {
    let mm = |px: u32| px as f32 * 25.4 / DPI;
    format!(
        "{}×{} px, {:.0} mm long, {:.1} mm high",
        image.width(),
        image.height(),
        mm(image.width()),
        mm(image.height())
    )
}

fn kv(key: &str, value: &str) -> Line<'static> {
    Line::from(vec![
        Span::from(format!("{key:<13}")).fg(ACCENT),
        Span::from(value.to_string()).fg(TEXT),
    ])
}

/// A number for a form field: no trailing ".0".
fn format_number(value: f32) -> String {
    let text = format!("{value:.1}");
    text.strip_suffix(".0").unwrap_or(&text).to_string()
}

/// A rounded panel with a coloured title.
fn panel(title: &str, color: Color) -> Block<'static> {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(color))
        .style(Style::new().bg(PANEL).fg(TEXT));
    if title.is_empty() {
        block
    } else {
        block.title(Span::from(format!(" {title} ")).fg(color).bold())
    }
}

/// A glyph for a label type (recipe/history key).
fn mode_icon(mode: &str) -> &'static str {
    match mode {
        "text" => "󰗴",
        "cable" => "󱘖",
        "qr" => "󰐲",
        "image" => "󰋩",
        "netbox" => "󰒋",
        _ => "󰓹",
    }
}

fn mode_color(mode: &str) -> Color {
    match mode {
        "text" => SKY,
        "cable" => GOLD,
        "qr" => MINT,
        "image" => ROSE,
        "netbox" => VIOLET,
        _ => DIM,
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// The keys, by where they work.
const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "History",
        &[
            ("↑↓ j k g G", "select"),
            ("Enter p", "print again"),
            ("e", "edit in the form"),
            ("+ -", "copies"),
            ("/", "filter by name"),
            ("r d", "rename, delete"),
            ("n Tab", "new label"),
            ("s", "ask the printer"),
            ("q", "quit"),
        ],
    ),
    (
        "New label",
        &[
            ("Tab ↑↓ Enter", "next field"),
            ("←→ Space", "change type, icon, toggles"),
            ("←→ + -", "step sizes, copies"),
            ("Enter", "pick a font (font field)"),
            ("Ctrl-P", "print"),
            ("Enter", "search (NetBox field)"),
            ("Esc", "back to the history"),
        ],
    ),
    (
        "Everywhere",
        &[
            ("Ctrl-H Ctrl-N", "history, new label"),
            ("Ctrl-P Ctrl-S", "print, printer status"),
            ("Ctrl-C", "quit (also Shift-Alt-Q)"),
            ("Mouse", "click, double-click prints, wheel"),
        ],
    ),
];

/// The help popup's lines: section titles in gold, keys in violet.
fn help_lines() -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (i, (section, keys)) in HELP.iter().enumerate() {
        if i > 0 {
            lines.push(Line::default());
        }
        lines.push(Line::from(
            Span::from(format!(" {section}")).fg(GOLD).bold(),
        ));
        for (key, what) in keys.iter() {
            lines.push(Line::from(vec![
                Span::from(format!("   {key:<15}")).fg(VIOLET).bold(),
                Span::from(*what).fg(TEXT),
            ]));
        }
    }
    lines.push(Line::default());
    lines.push(Line::from(
        Span::from(" Press any key to close.").fg(DIM).italic(),
    ));
    lines
}

/// The image protocol and cell size. In kitty (also inside tmux) both are
/// known without asking the terminal; only other terminals are queried.
/// ratatui-image's query leaves a thread reading stdin when the terminal does
/// not answer within a second, and that thread then swallows keystrokes.
fn picker() -> Picker {
    let kitty = std::env::var("KITTY_WINDOW_ID").is_ok_and(|id| !id.is_empty())
        || std::env::var("TERM").is_ok_and(|term| term.contains("kitty"));
    if kitty {
        let mut picker = picker_with_cell(ioctl_cell_size().unwrap_or((10, 20)));
        picker.set_protocol_type(ProtocolType::Kitty);
        return picker;
    }
    Picker::from_query_stdio().unwrap_or_else(|_| picker_with_cell((10, 20)))
}

/// A picker with a known cell size. `Picker::from_fontsize` is deprecated in
/// favour of asking the terminal, but tmux and `TIOCGWINSZ` already told us.
#[allow(deprecated)]
fn picker_with_cell(cell: (u16, u16)) -> Picker {
    Picker::from_fontsize(cell.into())
}

/// The cell size of a picker in pixels.
fn cell_size(picker: &Picker) -> (u16, u16) {
    let font = picker.font_size();
    (font.width, font.height)
}

/// The cell size in pixels from the terminal's window size, if it reports pixels.
fn ioctl_cell_size() -> Option<(u16, u16)> {
    let mut ws = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ fills the winsize struct.
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0;
    (ok && ws.ws_col > 0 && ws.ws_row > 0 && ws.ws_xpixel > 0 && ws.ws_ypixel > 0)
        .then(|| (ws.ws_xpixel / ws.ws_col, ws.ws_ypixel / ws.ws_row))
}

/// How often to re-check the viewing tmux client's cell size.
const CELL_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// An image ready to draw.
enum Pic {
    Kitty(KittyImage),
    Proto(StatefulProtocol),
}

fn draw_pic(frame: &mut Frame, area: Rect, pic: &mut Pic, cell: (u16, u16), fit: Fit) {
    match pic {
        Pic::Kitty(image) => image.render(area, frame.buffer_mut(), cell, fit),
        Pic::Proto(proto) => {
            let resize = match fit {
                // Fit never scales up, Scale does.
                Fit::Shrink => Resize::Fit(None),
                Fit::Fill => Resize::Scale(None),
            };
            frame.render_stateful_widget(
                StatefulImage::<StatefulProtocol>::default().resize(resize),
                area,
                proto,
            );
        }
    }
}

/// The tmux clients showing this pane's window, sorted; empty outside tmux.
fn tmux_clients() -> Vec<String> {
    let Some(pane) = std::env::var_os("TMUX").and(std::env::var("TMUX_PANE").ok()) else {
        return Vec::new();
    };
    let tmux = |args: &[&str]| {
        Command::new("tmux")
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
            .unwrap_or_default()
    };
    let window = tmux(&["display-message", "-p", "-t", &pane, "#{window_id}"]);
    let mut clients: Vec<String> = tmux(&["list-clients", "-F", "#{window_id} #{client_tty}"])
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(id, _)| *id == window.trim())
        .map(|(_, tty)| tty.to_owned())
        .collect();
    clients.sort();
    clients
}

/// What the tmux client looking at this pane can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Graphics {
    Kitty,
    Sixel,
    Blocks,
}

/// The tmux client viewing this pane: its cell size and image support.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Viewer {
    cell: (u16, u16),
    graphics: Graphics,
}

/// A picker for the tmux client actually looking at this pane, which may be a
/// different terminal than the one the session was started in: a kitty window
/// on the desktop and a sixel terminal on a phone, with different cell sizes.
/// Outside tmux, or when tmux cannot tell, `picker` stays as it is.
fn with_viewer(picker: Picker) -> Picker {
    let Some(viewer) = tmux_viewer() else {
        return picker;
    };
    let protocol = match viewer.graphics {
        Graphics::Kitty => ProtocolType::Kitty,
        Graphics::Sixel => ProtocolType::Sixel,
        Graphics::Blocks => ProtocolType::Halfblocks,
    };
    if viewer.cell == cell_size(&picker) && protocol == picker.protocol_type() {
        return picker;
    }
    let mut updated = if viewer.graphics == Graphics::Sixel {
        untmuxed_picker(viewer.cell)
    } else {
        picker_with_cell(viewer.cell)
    };
    updated.set_protocol_type(protocol);
    updated
}

/// A picker that does not wrap its output in tmux passthrough. tmux 3.4+ draws
/// plain sixel itself, for each client that supports it; passthrough would
/// send it unpositioned to every client. ratatui-image only decides this from
/// TERM and TERM_PROGRAM, so hide them while it looks.
fn untmuxed_picker(cell: (u16, u16)) -> Picker {
    let term = std::env::var_os("TERM");
    let term_program = std::env::var_os("TERM_PROGRAM");
    // Rust's env lock orders this with our own reads and process spawns.
    std::env::set_var("TERM", "xterm-256color");
    std::env::remove_var("TERM_PROGRAM");
    let picker = picker_with_cell(cell);
    match term {
        Some(term) => std::env::set_var("TERM", term),
        None => std::env::remove_var("TERM"),
    }
    if let Some(term_program) = term_program {
        std::env::set_var("TERM_PROGRAM", term_program);
    }
    picker
}

fn tmux_viewer() -> Option<Viewer> {
    std::env::var_os("TMUX")?;
    let pane = std::env::var("TMUX_PANE").ok()?;
    let tmux = |args: &[&str]| {
        Command::new("tmux")
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let window = tmux(&[
        "display-message",
        "-p",
        "-t",
        &pane,
        "#{window_id}\t#{sixel_support}",
    ])?;
    let (window, sixel_support) = window.trim().split_once('\t')?;
    let clients = tmux(&[
        "list-clients",
        "-F",
        "#{client_activity}\t#{window_id}\t#{client_cell_width}\t#{client_cell_height}\t#{client_termname}\t#{client_termtype}\t#{client_termfeatures}",
    ])?;
    viewer(&clients, window, sixel_support == "1")
}

/// The most recently active client viewing `window`, from `list-clients`
/// output (activity, window id, cell width and height, terminal name, type
/// and features). Sixel needs tmux built with it (`sixel_support`).
fn viewer(clients: &str, window: &str, tmux_sixel: bool) -> Option<Viewer> {
    clients
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            let [activity, window_id, width, height, rest @ ..] = &fields[..] else {
                return None;
            };
            let (width, height): (u16, u16) = (width.parse().ok()?, height.parse().ok()?);
            if *window_id != window || width == 0 || height == 0 {
                return None;
            }
            let field = |i: usize| rest.get(i).copied().unwrap_or("");
            let (termname, termtype, features) = (field(0), field(1), field(2));
            // tmux learns the type from XTVERSION. TermuxPP draws kitty Unicode placeholders.
            let kitty = ["kitty", "TermuxPP"]
                .iter()
                .any(|t| termtype.starts_with(t));
            let graphics = if kitty || termname.contains("kitty") {
                Graphics::Kitty
            } else if tmux_sixel && features.split(',').any(|f| f == "sixel") {
                Graphics::Sixel
            } else {
                Graphics::Blocks
            };
            let viewer = Viewer {
                cell: (width, height),
                graphics,
            };
            Some((activity.parse::<u64>().ok()?, viewer))
        })
        .max_by_key(|(activity, _)| *activity)
        .map(|(_, viewer)| viewer)
}

/// Swallows late terminal replies that crossterm hands over as keystrokes.
///
/// The startup image-protocol query gives up after a second; when kitty's
/// answer (`ESC _Gi=31;OK ESC \`, often slow through tmux) arrives later, it
/// would be read as typed keys. crossterm reports the APC introducer `ESC _`
/// as Alt+`_` and the terminator `ESC \` as Alt+`\`; everything in between
/// belongs to the reply.
#[derive(Default)]
struct ReplyFilter {
    since: Option<Instant>,
}

impl ReplyFilter {
    /// A reply arrives in one burst; give up on a missing terminator after this.
    const TIMEOUT: Duration = Duration::from_millis(500);

    fn swallow(&mut self, key: &KeyEvent) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if let Some(since) = self.since {
            if since.elapsed() <= Self::TIMEOUT {
                if (alt && key.code == KeyCode::Char('\\')) || key.code == KeyCode::Esc {
                    self.since = None;
                }
                return true;
            }
            self.since = None;
        }
        if alt && key.code == KeyCode::Char('_') {
            self.since = Some(Instant::now());
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_terminal_replies_are_not_keystrokes() {
        let key = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        let alt = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT);
        let mut filter = ReplyFilter::default();
        // ESC _ G i = 3 1 ; O K ESC \
        assert!(filter.swallow(&alt('_')));
        for c in "Gi=31;OK".chars() {
            assert!(filter.swallow(&key(c)), "{c}");
        }
        assert!(filter.swallow(&alt('\\')));
        assert!(!filter.swallow(&key('q')));
        assert!(!filter.swallow(&KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    }

    #[test]
    fn numbers_format_without_trailing_zero() {
        assert_eq!(format_number(6.0), "6");
        assert_eq!(format_number(6.5), "6.5");
    }

    #[test]
    fn previews_keep_the_tape_scale() {
        let small =
            DynamicImage::ImageLuma8(image::GrayImage::from_pixel(10, 20, image::Luma([0])));
        let laid = across_tape(&small, 85).to_rgba8();
        assert_eq!(laid.dimensions(), (10, 85));
        assert_eq!(laid.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(laid.get_pixel(0, 42).0, [0, 0, 0, 255]);
        let tall =
            DynamicImage::ImageLuma8(image::GrayImage::from_pixel(10, 126, image::Luma([0])));
        assert_eq!(across_tape(&tall, 85).height(), 85);
        let raw = DynamicImage::ImageLuma8(image::GrayImage::new(128, 300));
        assert_eq!(across_tape(&raw, 85).height(), 300);
    }

    #[test]
    fn previews_take_the_tape_colours() {
        let image = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(2, 1, |x, _| {
            if x == 0 {
                image::Rgba([0, 0, 0, 255])
            } else {
                image::Rgba([255, 255, 255, 255])
            }
        }));
        let tinted = tinted(&image, [255, 255, 255], [0x1f, 0x5f, 0xbf]).to_rgba8();
        assert_eq!(tinted.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert_eq!(tinted.get_pixel(1, 0).0, [0x1f, 0x5f, 0xbf, 255]);
    }

    #[test]
    fn the_active_viewer_decides() {
        let clients = "\
100\t@1\t19\t39\tscreen-256color\tkitty(0.51.1)\tRGB,sync
200\t@1\t16\t33\txterm-256color\t\tRGB,sixel,sync
300\t@2\t12\t24\txterm-kitty\t\tRGB
";
        let phone = Viewer {
            cell: (16, 33),
            graphics: Graphics::Sixel,
        };
        assert_eq!(viewer(clients, "@1", true), Some(phone));
        // tmux without sixel support falls back to blocks.
        assert_eq!(
            viewer(clients, "@1", false).map(|v| v.graphics),
            Some(Graphics::Blocks)
        );
        assert_eq!(
            viewer(clients, "@2", true).map(|v| v.graphics),
            Some(Graphics::Kitty)
        );
        assert_eq!(viewer(clients, "@3", true), None);
        let termuxpp = "100\t@1\t16\t33\txterm-256color\tTermuxPP(0.119.0)\tRGB,sixel\n";
        assert_eq!(
            viewer(termuxpp, "@1", true).map(|v| v.graphics),
            Some(Graphics::Kitty)
        );
        // Older tmux without cell sizes reports empty or zero fields.
        assert_eq!(viewer("100\t@1\t\t\n200\t@1\t0\t0\n", "@1", true), None);
    }
}
