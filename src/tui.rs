//! Terminal UI: browse and reprint the history, compose new labels with a
//! live preview. Printing and NetBox searches run in background threads.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use image::DynamicImage;
use ratatui::crossterm::event::{
    self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Tabs, Wrap};
use ratatui::{DefaultTerminal, Frame};
use ratatui_image::picker::Picker;
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, StatefulImage};
use serde_json::Value;

use crate::history::{self, Entry, History};
use crate::label::{Label, Spec};
use crate::netbox::{self, Netbox};
use crate::printer::{self, Event as PrintEvent};
use crate::render::{Fonts, DPI};
use crate::{icons, raster, term, TuiArgs};

const ACCENT: Color = Color::Cyan;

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
    fn label(self) -> &'static str {
        match self {
            Field::Mode => "Type",
            Field::Text => "Text",
            Field::Icon => "Icon",
            Field::Wrap => "Wrap zone (mm)",
            Field::FontSize => "Font size (mm)",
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
        Mode::Text => vec![Field::Text],
        Mode::Cable => vec![Field::Text, Field::Icon, Field::Wrap, Field::FontSize],
        Mode::Qr => vec![Field::QrData, Field::QrText, Field::QrSize, Field::Black],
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
    Tape(String),
    PrintDone(Result<(), String>),
    NetboxResults(Result<Vec<Value>, String>),
}

enum Popup {
    Rename(Input),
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

    mode: Mode,
    focus: usize,
    inputs: HashMap<Field, Input>,
    toggles: HashSet<Field>,
    icon: usize,
    netbox_results: Vec<Value>,
    netbox_list: ListState,

    preview: Option<Label>,
    preview_error: Option<String>,
    preview_proto: Option<StatefulProtocol>,
    entry_protos: HashMap<PathBuf, StatefulProtocol>,
    picker: Picker,

    status: String,
    progress: Option<(usize, usize)>,
    tape: Option<String>,
    busy: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    quit: bool,
}

pub fn run(args: &TuiArgs) -> Result<()> {
    let mut terminal = ratatui::init();
    let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::from_fontsize((8, 16)));
    let result = App::new(args.clone(), picker).and_then(|mut app| app.run(&mut terminal));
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
            tab: Tab::History,
            popup: None,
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
            picker,
            status: String::new(),
            progress: None,
            tape: None,
            busy: false,
            tx,
            rx,
            quit: false,
        };
        app.reload_history();
        if app.entries.is_empty() {
            app.tab = Tab::Compose;
        }
        app.refresh_preview();
        Ok(app)
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        while !self.quit {
            terminal.draw(|frame| self.draw(frame))?;
            if event::poll(Duration::from_millis(100))? {
                if let TermEvent::Key(key) = event::read()? {
                    if key.kind == KeyEventKind::Press {
                        self.on_key(key);
                    }
                }
            }
            while let Ok(msg) = self.rx.try_recv() {
                self.on_msg(msg);
            }
        }
        Ok(())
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

    fn spec(&self) -> Option<Spec> {
        let black = self.toggles.contains(&Field::Black);
        Some(match self.mode {
            Mode::Text => Spec::Text {
                text: self.input(Field::Text).into(),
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

    fn refresh_preview(&mut self) {
        self.preview_proto = None;
        self.preview = None;
        self.preview_error = None;
        let Some(spec) = self.spec() else { return };
        let empty = match &spec {
            Spec::Text { text } | Spec::Cable { text, .. } => text.trim().is_empty(),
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
                self.preview_proto = Some(self.picker.new_resize_protocol(padded(&label.image)));
                self.preview = Some(label);
            }
            Err(err) => self.preview_error = Some(format!("{err:#}")),
        }
    }

    fn print(&mut self, label: Label, count: u32) {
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
            let result = print_in_background(&tx, printer.as_deref(), &label, count, history_dir);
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
                let _ = tx.send(Msg::Tape(status.tape_summary()));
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
            Msg::Tape(tape) => self.tape = Some(tape),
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
        }
    }

    // ---- keys -----------------------------------------------------------

    fn on_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if let Some(popup) = self.popup.take() {
            self.on_popup_key(popup, key);
            return;
        }
        match key.code {
            KeyCode::F(1) => self.tab = Tab::History,
            KeyCode::F(2) => self.tab = Tab::Compose,
            KeyCode::Char('p') if ctrl => self.print_current(),
            KeyCode::Char('s') if ctrl => self.query_printer(),
            _ => match self.tab {
                Tab::History => self.on_history_key(key),
                Tab::Compose => self.on_compose_key(key),
            },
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
                        ),
                        Err(err) => self.status = format!("{err:#}"),
                    }
                }
            }
            Tab::Compose => match self.preview.clone() {
                Some(label) => {
                    let count = self.number(Field::Count, 1u32).max(1);
                    self.print(label, count);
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
            KeyCode::Down if field == Field::NetboxResults => {
                let len = self.netbox_results.len();
                let next = self
                    .netbox_list
                    .selected()
                    .map_or(0, |i| (i + 1).min(len.saturating_sub(1)));
                self.netbox_list.select((len > 0).then_some(next));
                changed = true;
            }
            KeyCode::Up if field == Field::NetboxResults => {
                let previous = self
                    .netbox_list
                    .selected()
                    .map_or(0, |i| i.saturating_sub(1));
                self.netbox_list
                    .select((!self.netbox_results.is_empty()).then_some(previous));
                changed = true;
            }
            KeyCode::Down => self.focus = (self.focus + 1) % fields.len(),
            KeyCode::Up => self.focus = (self.focus + fields.len() - 1) % fields.len(),
            KeyCode::Enter if field == Field::NetboxQuery => self.search_netbox(),
            KeyCode::Enter => self.print_current(),
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if field == Field::Mode => {
                let step = if key.code == KeyCode::Left {
                    Mode::ALL.len() - 1
                } else {
                    1
                };
                let index = Mode::ALL.iter().position(|&m| m == self.mode).unwrap_or(0);
                self.mode = Mode::ALL[(index + step) % Mode::ALL.len()];
                changed = true;
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if field == Field::Icon => {
                let step = if key.code == KeyCode::Left {
                    icons::NAMES.len() - 1
                } else {
                    1
                };
                self.icon = (self.icon + step) % icons::NAMES.len();
                changed = true;
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if field.is_toggle() => {
                if !self.toggles.remove(&field) {
                    self.toggles.insert(field);
                }
                changed = true;
            }
            _ if field.is_input() => {
                let input = self.inputs.entry(field).or_default();
                changed = input.handle(key);
            }
            _ => {}
        }
        if changed && field == Field::Font {
            self.reload_fonts();
        }
        if changed && field != Field::NetboxQuery && field != Field::Count {
            self.refresh_preview();
        }
    }

    // ---- drawing --------------------------------------------------------

    fn draw(&mut self, frame: &mut Frame) {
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
                let block = Block::bordered()
                    .title(" Rename ")
                    .border_style(Style::new().fg(ACCENT));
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
                    Paragraph::new(format!("Delete '{name}' from the history? (y/n)")).block(
                        Block::bordered()
                            .title(" Delete ")
                            .border_style(Style::new().fg(Color::Red)),
                    ),
                    area,
                );
            }
            Some(Popup::Help) => {
                let area = centered(frame.area(), 64, 18);
                frame.render_widget(Clear, area);
                frame.render_widget(
                    Paragraph::new(HELP).block(Block::bordered().title(" Keys ")),
                    area,
                );
            }
            None => {}
        }
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let tabs = Tabs::new(vec![" History [F1] ", " New label [F2] "])
            .select(match self.tab {
                Tab::History => 0,
                Tab::Compose => 1,
            })
            .highlight_style(Style::new().fg(Color::Black).bg(ACCENT).bold())
            .divider("");
        let [left, right] =
            Layout::horizontal([Constraint::Min(30), Constraint::Length(44)]).areas(area);
        frame.render_widget(tabs, left);
        let tape = match &self.tape {
            Some(tape) => format!("tape: {tape} "),
            None => "printer: ? (Ctrl-S) ".into(),
        };
        frame.render_widget(Line::from(tape).right_aligned().fg(Color::DarkGray), right);
    }

    fn draw_status(&self, frame: &mut Frame, area: Rect) {
        let mut text = self.status.clone();
        if let Some((done, total)) = self.progress {
            let width = 20;
            let filled = done * width / total.max(1);
            text = format!(
                "{text}  [{}{}] {done}/{total}",
                "█".repeat(filled),
                "·".repeat(width - filled)
            );
        }
        let style = if text.starts_with("Error") {
            Style::new().fg(Color::Red)
        } else {
            Style::new().fg(Color::Yellow)
        };
        frame.render_widget(Line::from(text).style(style), area);
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect) {
        let keys: &[(&str, &str)] = match (self.tab, self.filtering) {
            (Tab::History, true) => &[("type", "filter"), ("Enter", "done"), ("Esc", "clear")],
            (Tab::History, false) => &[
                ("Enter", "print"),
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
                ("Enter", "print"),
                ("Esc", "history"),
                ("Ctrl-S", "printer"),
                ("Ctrl-C", "quit"),
            ],
        };
        let spans: Vec<Span> = keys
            .iter()
            .flat_map(|(k, v)| {
                [
                    Span::from(format!(" {k} "))
                        .fg(Color::Black)
                        .bg(Color::DarkGray),
                    Span::from(format!(" {v}  ")),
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
                    Span::from(format!("{:>3} ", i + 1)).fg(Color::DarkGray),
                    Span::from(e.description.clone()),
                    Span::from(format!("  {} ×{}", e.mode, e.prints)).fg(Color::DarkGray),
                ]))
            })
            .collect();
        let empty = items.is_empty();
        let list = List::new(items)
            .block(
                Block::bordered()
                    .title(title)
                    .border_style(Style::new().fg(ACCENT)),
            )
            .highlight_style(
                Style::new()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("▶ ");
        frame.render_stateful_widget(list, list_area, &mut self.list);
        if empty {
            let hint = if self.entries.is_empty() {
                "No labels printed yet.\nPress n to make one."
            } else {
                "Nothing matches the filter."
            };
            frame.render_widget(
                Paragraph::new(hint).fg(Color::DarkGray),
                list_area.inner(Margin::new(2, 2)),
            );
        }
        if self.filtering {
            let x = list_area.x + 11 + self.filter.cursor as u16;
            frame.set_cursor_position((x.min(list_area.right().saturating_sub(2)), list_area.y));
        }

        let block = Block::bordered().title(" Label ");
        let inner = block.inner(detail_area);
        frame.render_widget(block, detail_area);
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        let [image_area, info_area] =
            Layout::vertical([Constraint::Min(4), Constraint::Length(7)]).areas(inner);

        if !self.entry_protos.contains_key(&entry.base) {
            if let Ok(image) = entry.image() {
                let proto = self.picker.new_resize_protocol(padded(&image));
                self.entry_protos.insert(entry.base.clone(), proto);
            }
        }
        if let Some(proto) = self.entry_protos.get_mut(&entry.base) {
            frame.render_stateful_widget(
                StatefulImage::default().resize(Resize::Scale(None)),
                image_area,
                proto,
            );
        }

        let size = entry.image().map(|i| size_text(&i)).unwrap_or_default();
        let info = vec![
            kv("Name", &entry.description),
            kv("Type", &entry.mode),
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
        let [form_area, preview_area] =
            Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)])
                .areas(area);
        let fields = fields(self.mode);
        self.focus = self.focus.min(fields.len() - 1);

        let block = Block::bordered()
            .title(" New label ")
            .border_style(Style::new().fg(ACCENT));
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
        for (i, (&field, row)) in fields.iter().zip(rows.iter()).enumerate() {
            let focused = i == self.focus;
            let [label_area, value_area] =
                Layout::horizontal([Constraint::Length(17), Constraint::Min(5)]).areas(*row);
            let label_style = if focused {
                Style::new().fg(ACCENT).bold()
            } else {
                Style::new().fg(Color::Gray)
            };
            frame.render_widget(
                Line::from(format!(
                    "{}{}",
                    if focused { "▶ " } else { "  " },
                    field.label()
                ))
                .style(label_style),
                label_area,
            );
            let value_style = if focused {
                Style::new().bold()
            } else {
                Style::new()
            };
            match field {
                Field::Mode => frame.render_widget(
                    Line::from(format!("◀ {} ▶", self.mode.name())).style(value_style),
                    value_area,
                ),
                Field::Icon => frame.render_widget(
                    Line::from(format!("◀ {} ▶", icons::NAMES[self.icon])).style(value_style),
                    value_area,
                ),
                f if f.is_toggle() => {
                    let on = self.toggles.contains(&f);
                    frame.render_widget(
                        Line::from(if on { "[x]" } else { "[ ]" }).style(value_style),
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
                        .highlight_style(Style::new().bg(Color::DarkGray).bold())
                        .highlight_symbol("▶ ");
                    frame.render_stateful_widget(list, value_area, &mut self.netbox_list);
                    if hint {
                        frame.render_widget(
                            Line::from("type a query, Enter").fg(Color::DarkGray),
                            value_area,
                        );
                    }
                }
                _ => {
                    let input = self.inputs.get(&field).cloned().unwrap_or_default();
                    let style = if focused {
                        Style::new().underlined()
                    } else {
                        Style::new().fg(Color::White)
                    };
                    frame.render_widget(Line::from(input.value.clone()).style(style), value_area);
                    if focused {
                        frame.set_cursor_position((
                            value_area.x + input.cursor as u16,
                            value_area.y,
                        ));
                    }
                }
            }
        }

        let block = Block::bordered().title(" Preview ");
        let inner = block.inner(preview_area);
        frame.render_widget(block, preview_area);
        let [image_area, info_area] =
            Layout::vertical([Constraint::Min(4), Constraint::Length(4)]).areas(inner);
        if let Some(proto) = self.preview_proto.as_mut() {
            frame.render_stateful_widget(
                StatefulImage::default().resize(Resize::Scale(None)),
                image_area,
                proto,
            );
        }
        let mut info = Vec::new();
        if let Some(label) = &self.preview {
            info.push(kv("Size", &size_text(&label.image)));
            info.push(kv("History name", &label.description));
        }
        if let Some(err) = &self.preview_error {
            info.push(Line::from(err.clone()).fg(Color::Red));
        }
        if let Some(err) = &self.font_error {
            info.push(Line::from(err.clone()).fg(Color::Red));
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
                let area = image_area.inner(Margin::new(0, 0));
                let [_, details] =
                    Layout::vertical([Constraint::Min(3), Constraint::Length(lines.len() as u16)])
                        .areas(area);
                frame.render_widget(Paragraph::new(lines), details);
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
                let _ = tx.send(Msg::Tape(status.tape_summary()));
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
            )?;
        }
    }
    Ok(())
}

/// The label on a little white margin with a grey frame.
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
        Span::from(value.to_string()),
    ])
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

const HELP: &str = "\
History
  ↑↓ j k      select            Enter p   print again
  + -         copies            /         filter by name
  r           rename            d         delete
  n Tab F2    new label         s         ask the printer
  q           quit

New label
  Tab ↑↓      next field        ←→ Space  change type, icon, toggles
  Enter       print (search in the NetBox field)
  Esc F1      back to the history

Everywhere
  Ctrl-P print   Ctrl-S printer status   Ctrl-C quit

Press any key to close.";
