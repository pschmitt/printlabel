//! printlabel: print labels on a Brother P-touch Cube (PT-P300BT) over
//! Bluetooth.

mod complete;
mod history;
mod icons;
mod kitty;
mod label;
mod netbox;
mod printer;
mod protocol;
mod raster;
mod render;
mod term;
mod tui;

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use clap::builder::PossibleValuesParser;
use clap::{ArgAction, ArgGroup, Args, CommandFactory, Parser, Subcommand, ValueHint};
use clap_complete::{ArgValueCandidates, CompleteEnv};

use crate::history::{History, Selection};
use crate::label::{Label, Spec};
use crate::netbox::Netbox;
use crate::printer::Event;
use crate::render::Fonts;

pub const VERSION: &str = match option_env!("PRINTLABEL_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

const EXAMPLES: &str = "\
Examples:
  printlabel 'USB HUB'
  printlabel --count 3 'USB HUB'
  printlabel --cable --icon usb 'USB HUB'
  printlabel --qr 'https://example.com' test1234
  printlabel --netbox Schmutzi --vertical
  printlabel --image label.png --preview
  printlabel --font 'Fira Sans:bold' 'NAS'
  printlabel history mp4
  printlabel reprint mp4 --count 2
  printlabel tui";

#[derive(Parser)]
#[command(
    name = "printlabel",
    version = VERSION,
    about = "Print text, cable, QR code, image and NetBox labels on a Brother P-touch Cube",
    args_conflicts_with_subcommands = true,
    disable_version_flag = true,
    after_help = EXAMPLES,
)]
struct Cli {
    /// Show version information
    #[arg(short = 'v', long, action = ArgAction::Version)]
    version: Option<bool>,

    #[command(subcommand)]
    command: Option<Cmd>,

    #[command(flatten)]
    print: PrintArgs,
}

/// Options for anything that prints.
#[derive(Args, Clone)]
struct PrintOpts {
    /// Printer MAC address (default: the Brother printer BlueZ knows)
    #[arg(short, long, env = "PRINTLABEL_PRINTER", hide_env_values = true, value_name = "MAC", add = ArgValueCandidates::new(complete::printers))]
    printer: Option<String>,

    /// Print the label N times
    #[arg(short, long, value_name = "N", default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    count: u32,

    /// Show the label and ask before printing
    #[arg(long)]
    preview: bool,

    /// Name the label in the history (default: its text, QR text, NetBox object or file name)
    #[arg(long, value_name = "NAME")]
    name: Option<String>,

    /// History directory [default: ~/.cache/printlabel/history]
    #[arg(long, env = "PRINTLABEL_HISTORY_DIR", hide_env_values = true, value_hint = ValueHint::DirPath, value_name = "DIR")]
    history_dir: Option<PathBuf>,

    /// Do not record this print in the history (or set PRINTLABEL_HISTORY=0)
    #[arg(long)]
    no_history: bool,

    /// Save the label as PNG instead of printing it
    #[arg(short, long, value_name = "FILE", value_hint = ValueHint::FilePath)]
    output: Option<PathBuf>,
}

#[derive(Args)]
#[command(group(ArgGroup::new("mode").multiple(false)))]
struct PrintArgs {
    #[command(flatten)]
    opts: PrintOpts,

    /// Print an image file (its height runs across the tape, at most 128 px)
    #[arg(long, value_name = "PATH", group = "mode", value_hint = ValueHint::FilePath)]
    image: Option<PathBuf>,

    /// Print a QR code, with the label text on its right
    #[arg(long, value_name = "TEXT", group = "mode")]
    qr: Option<String>,

    /// Print a cable flag label: [icon] TEXT, wrap zone, [icon] TEXT
    #[arg(long, group = "mode")]
    cable: bool,

    /// Print a NetBox device, rack, module or inventory item label (by id, name, serial or asset tag; pick with fzf without QUERY)
    #[arg(long, value_name = "QUERY", num_args = 0..=1, default_missing_value = "", group = "mode")]
    netbox: Option<String>,

    /// Print a label from the history again: N, TEXT or nothing (pick with fzf)
    #[arg(long, value_name = "SEL", num_args = 0..=1, default_missing_value = "", group = "mode", add = ArgValueCandidates::new(complete::history))]
    reprint: Option<String>,

    /// List printed labels (same as: printlabel history)
    #[arg(long, group = "mode")]
    history: bool,

    /// Cable label icon
    #[arg(long, value_name = "ICON", default_value = "usb", value_parser = PossibleValuesParser::new(icons::NAMES))]
    icon: String,

    /// Cable label wrap zone in mm (16 fits USB cables)
    #[arg(long, value_name = "MM", default_value_t = 16.0)]
    wrap: f32,

    /// Font size (em) in mm [default: as big as fits; --cable: 8]
    #[arg(long, value_name = "MM")]
    font_size: Option<f32>,

    /// NetBox: QR code and asset tag only (default)
    #[arg(long, requires = "netbox", conflicts_with = "long")]
    simple: bool,

    /// NetBox: QR code, name, asset tag and serial
    #[arg(long, requires = "netbox")]
    long: bool,

    /// NetBox: rotate the text next to the QR code
    #[arg(long, requires = "netbox")]
    vertical: bool,

    /// NetBox base URL
    #[arg(long, env = "NETBOX_URL", value_name = "URL", hide_env_values = true)]
    netbox_url: Option<String>,

    /// NetBox API token
    #[arg(
        long,
        env = "NETBOX_API_TOKEN",
        value_name = "TOKEN",
        hide_env_values = true
    )]
    netbox_token: Option<String>,

    /// QR code size in pixels (64 is the safe size for 12 mm tape)
    #[arg(
        long,
        env = "PRINTLABEL_QR_SIZE",
        hide_env_values = true,
        value_name = "PX",
        default_value_t = 64
    )]
    qr_size: u32,

    /// Scale the QR code, e.g. 0.8 or 80%
    #[arg(long, value_name = "FACTOR")]
    scale: Option<String>,

    /// Invert QR codes for black tape
    #[arg(long, conflicts_with = "invert")]
    black: bool,

    /// Invert black and white
    #[arg(long)]
    invert: bool,

    /// Send an --image as is: 128 px wide, one row per raster line, no dithering
    #[arg(long, requires = "image")]
    raw: bool,

    /// Font for all labels: a file or a fontconfig name such as 'Fira Sans:bold' [default: DejaVu Sans]
    #[arg(long, env = "PRINTLABEL_FONT", hide_env_values = true, value_name = "FONT", add = ArgValueCandidates::new(complete::fonts))]
    font: Option<String>,

    /// Label text (for --qr: the text next to the code; for --cable: the cable name)
    #[arg(value_name = "TEXT")]
    text: Vec<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// List, show, rename or delete printed labels
    History(HistoryCmd),

    /// Print a label from the history again
    Reprint {
        /// N (1 is the most recent), text matching the name, or nothing to pick with fzf
        #[arg(add = ArgValueCandidates::new(complete::history))]
        selector: Option<String>,

        #[command(flatten)]
        opts: PrintOpts,
    },

    /// Interactive terminal UI: browse the history, compose and print labels
    Tui(TuiArgs),

    /// List the installed font families usable with --font
    Fonts {
        /// Only families containing QUERY
        query: Option<String>,
    },

    /// Show the printer's status: model, tape and errors
    Status {
        /// Printer MAC address (default: the Brother printer BlueZ knows)
        #[arg(short, long, env = "PRINTLABEL_PRINTER", hide_env_values = true, value_name = "MAC", add = ArgValueCandidates::new(complete::printers))]
        printer: Option<String>,
    },

    #[command(name = "__history-preview", hide = true)]
    HistoryPreview { meta: PathBuf },

    #[command(name = "__netbox-preview", hide = true)]
    NetboxPreview { file: PathBuf, index: usize },
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
struct HistoryCmd {
    #[command(subcommand)]
    action: Option<HistoryAction>,

    /// Only labels whose name contains QUERY
    query: Option<String>,

    /// History directory [default: ~/.cache/printlabel/history]
    #[arg(
        long,
        env = "PRINTLABEL_HISTORY_DIR", hide_env_values = true, value_hint = ValueHint::DirPath,
        value_name = "DIR",
        global = true
    )]
    history_dir: Option<PathBuf>,
}

#[derive(Subcommand)]
enum HistoryAction {
    /// List printed labels, most recent first
    #[command(alias = "ls")]
    List { query: Option<String> },
    /// Show a label's details and image
    Show {
        #[arg(add = ArgValueCandidates::new(complete::history))]
        selector: Option<String>,
    },
    /// Rename a label
    Rename {
        #[arg(add = ArgValueCandidates::new(complete::history))]
        selector: String,
        name: String,
    },
    /// Delete a label from the history
    #[command(alias = "delete")]
    Rm {
        #[arg(add = ArgValueCandidates::new(complete::history))]
        selector: Option<String>,
        /// Do not ask
        #[arg(short, long)]
        yes: bool,
    },
    /// Print the history directory
    Path,
}

#[derive(Args, Clone)]
pub struct TuiArgs {
    /// Printer MAC address (default: the Brother printer BlueZ knows)
    #[arg(short, long, env = "PRINTLABEL_PRINTER", hide_env_values = true, value_name = "MAC", add = ArgValueCandidates::new(complete::printers))]
    pub printer: Option<String>,
    /// History directory [default: ~/.cache/printlabel/history]
    #[arg(long, env = "PRINTLABEL_HISTORY_DIR", hide_env_values = true, value_hint = ValueHint::DirPath, value_name = "DIR")]
    pub history_dir: Option<PathBuf>,
    /// NetBox base URL
    #[arg(long, env = "NETBOX_URL", value_name = "URL", hide_env_values = true)]
    pub netbox_url: Option<String>,
    /// NetBox API token
    #[arg(
        long,
        env = "NETBOX_API_TOKEN",
        value_name = "TOKEN",
        hide_env_values = true
    )]
    pub netbox_token: Option<String>,
    /// Font for all labels: a file or a fontconfig name
    #[arg(long, env = "PRINTLABEL_FONT", hide_env_values = true, value_name = "FONT", add = ArgValueCandidates::new(complete::fonts))]
    pub font: Option<String>,
    /// QR code size in pixels
    #[arg(
        long,
        env = "PRINTLABEL_QR_SIZE",
        hide_env_values = true,
        value_name = "PX",
        default_value_t = 64
    )]
    pub qr_size: u32,
}

fn main() -> ExitCode {
    CompleteEnv::with_factory(Cli::command)
        .bin("printlabel")
        .completer("printlabel")
        .complete();
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            if term::color_enabled() {
                eprintln!("\x1b[31mERR\x1b[0m {err:#}");
            } else {
                eprintln!("ERR {err:#}");
            }
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Some(Cmd::History(cmd)) => history_command(cmd),
        Some(Cmd::Reprint { selector, opts }) => reprint(selector.as_deref(), &opts),
        Some(Cmd::Tui(args)) => tui::run(&args).map(|()| ExitCode::SUCCESS),
        Some(Cmd::Status { printer }) => status(printer.as_deref()),
        Some(Cmd::Fonts { query }) => {
            let query = query.unwrap_or_default().to_lowercase();
            for family in render::font_families()? {
                if family.to_lowercase().contains(&query) {
                    println!("{family}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Some(Cmd::HistoryPreview { meta }) => history_preview(&meta),
        Some(Cmd::NetboxPreview { file, index }) => netbox_preview(&file, index),
        None => print_command(cli.print),
    }
}

fn status(printer: Option<&str>) -> Result<ExitCode> {
    let addr = printer::find_printer(printer, &mut |m| term::info(m))?;
    term::info(&format!("Using printer: {addr}"));
    let mut conn = printer::connect(addr)?;
    println!("{}", conn.status()?);
    Ok(ExitCode::SUCCESS)
}

fn print_command(args: PrintArgs) -> Result<ExitCode> {
    if args.history {
        return list_history(&History::open(args.opts.history_dir.as_deref())?, None);
    }
    if let Some(selector) = args.reprint.as_deref() {
        if args.invert
            || args.black
            || args.scale.is_some()
            || args.font_size.is_some()
            || !args.text.is_empty()
        {
            bail!("--reprint prints the stored label as it was; --invert, --black, --scale, --font-size and text do not apply");
        }
        return reprint(Some(selector), &args.opts);
    }

    let qr_size = scaled(args.qr_size, args.scale.as_deref())?;
    let text = args.text.join(" ");
    let spec = if let Some(query) = &args.netbox {
        if !text.is_empty() {
            bail!("--netbox takes no label text");
        }
        let netbox = Netbox::new(args.netbox_url.clone(), args.netbox_token.clone())?;
        let object = pick_netbox_object(&netbox, query)?;
        netbox::print_summary(&object, term::color_enabled());
        if std::io::stdout().is_terminal() {
            if let Some(image) = netbox
                .device_image(&object)
                .and_then(|p| image::open(p).ok())
            {
                term::show_image(&image);
            }
        }
        Spec::Netbox {
            object,
            qr_size,
            black: args.black,
            long: args.long,
            vertical: args.vertical,
        }
    } else if let Some(path) = &args.image {
        if !text.is_empty() {
            bail!("--image takes no label text");
        }
        Spec::Image {
            path: path.clone(),
            raw: args.raw,
        }
    } else if let Some(data) = &args.qr {
        Spec::Qr {
            data: data.clone(),
            text,
            size: qr_size,
            black: args.black,
            font_size: args.font_size,
        }
    } else if args.cable {
        Spec::Cable {
            text,
            icon: args.icon.clone(),
            font_size: args.font_size.unwrap_or(8.0),
            wrap: args.wrap,
        }
    } else if text.is_empty() {
        if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
            return tui::run(&TuiArgs {
                printer: args.opts.printer.clone(),
                history_dir: args.opts.history_dir.clone(),
                netbox_url: args.netbox_url.clone(),
                netbox_token: args.netbox_token.clone(),
                font: args.font.clone(),
                qr_size: args.qr_size,
            })
            .map(|()| ExitCode::SUCCESS);
        }
        bail!(
            "nothing to print: give a label text, --cable, --qr, --image or --netbox (see --help)"
        );
    } else {
        Spec::Text {
            text,
            font_size: args.font_size,
        }
    };

    let fonts = match spec {
        Spec::Image { .. } => None,
        _ => Some(Fonts::load(args.font.as_deref())?),
    };
    let label = spec.render(fonts.as_ref(), args.invert)?;
    print_label(label, &args.opts)
}

fn scaled(size: u32, scale: Option<&str>) -> Result<u32> {
    let Some(scale) = scale else { return Ok(size) };
    let factor = match scale.strip_suffix('%') {
        Some(percent) => percent.trim().parse::<f32>().context("--scale")? / 100.0,
        None => scale.trim().parse::<f32>().context("--scale")?,
    };
    if factor <= 0.0 {
        bail!("--scale must be positive");
    }
    Ok(((size as f32) * factor) as u32)
}

fn pick_netbox_object(netbox: &Netbox, query: &str) -> Result<serde_json::Value> {
    let mut objects = netbox.fetch(query)?;
    match objects.len() {
        0 if query.is_empty() => {
            bail!("no NetBox devices, racks, modules or inventory items found")
        }
        0 => bail!("no NetBox device, rack, module or inventory item matched '{query}'"),
        1 => return Ok(objects.remove(0)),
        _ => {}
    }
    let cache = std::env::temp_dir().join(format!("printlabel-netbox-{}.json", std::process::id()));
    std::fs::write(&cache, serde_json::to_string(&objects)?)?;
    let exe = std::env::current_exe()?;
    let preview = format!(
        "PRINTLABEL_FORCE_COLOR=1 {} __netbox-preview {} {{1}}",
        shell_quote(&exe.to_string_lossy()),
        shell_quote(&cache.to_string_lossy())
    );
    let lines: Vec<String> = objects.iter().map(netbox::one_line).collect();
    let picked = term::fzf_pick(
        &lines,
        "NetBox object",
        Some(&preview),
        (!query.is_empty()).then_some(query),
    );
    let _ = std::fs::remove_file(&cache);
    match picked? {
        Some(index) => Ok(objects.swap_remove(index)),
        None => bail!("nothing selected"),
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn netbox_preview(file: &std::path::Path, index: usize) -> Result<ExitCode> {
    let objects: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(file)?)?;
    if let Some(object) = objects.get(index) {
        netbox::print_summary(object, term::color_enabled());
    }
    Ok(ExitCode::SUCCESS)
}

/// Preview, print and record a rendered label.
fn print_label(mut label: Label, opts: &PrintOpts) -> Result<ExitCode> {
    if let Some(name) = &opts.name {
        label.description.clone_from(name);
    }
    if let Some(path) = &opts.output {
        label
            .image
            .save_with_format(path, image::ImageFormat::Png)?;
        term::info(&format!(
            "Saved {} ({}x{} px)",
            path.display(),
            label.image.width(),
            label.image.height()
        ));
        return Ok(ExitCode::SUCCESS);
    }
    let lines = raster::raster_lines(&label.image, label.raw)?;

    if opts.preview {
        term::show_image(&label.image);
        if !term::confirm("Print?") {
            term::warn("Aborted.");
            return Ok(ExitCode::FAILURE);
        }
    }

    let addr = printer::find_printer(opts.printer.as_deref(), &mut |m| term::info(m))?;
    term::info(&format!("Using printer: {addr}"));
    let mut conn = printer::connect(addr)?;
    let interactive = std::io::stderr().is_terminal();
    for copy in 1..=opts.count {
        if opts.count > 1 {
            term::info(&format!("Copy {copy} of {}", opts.count));
        }
        printer::print_job(&mut conn, &lines, &mut |event| {
            cli_event(event, interactive)
        })?;
    }
    println!("=> All done.");

    if !opts.no_history && history::enabled() {
        match History::open(opts.history_dir.as_deref()).and_then(|h| {
            h.record(
                &label.image,
                &label.mode,
                &label.description,
                label.raw,
                opts.count,
                None,
            )
        }) {
            Ok(_) => {}
            Err(err) => term::warn(&format!(
                "Could not record the label in the history: {err:#}"
            )),
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cli_event(event: Event, interactive: bool) {
    match event {
        Event::Message(message) => println!("=> {message}"),
        Event::Status(status) => println!("{status}"),
        Event::Progress(done, total) => {
            if interactive && (done == total || done % 16 == 0) {
                eprint!("\r   {done}/{total} lines");
                if done == total {
                    eprintln!();
                }
                let _ = std::io::stderr().flush();
            }
        }
    }
}

fn reprint(selector: Option<&str>, opts: &PrintOpts) -> Result<ExitCode> {
    let history = History::open(opts.history_dir.as_deref())?;
    let Some(entry) = select_entry(&history, selector)? else {
        bail!("nothing selected")
    };
    term::info(&format!(
        "Reprinting: {} ({})",
        entry.description, entry.mode
    ));
    let label = Label {
        image: entry.image()?,
        raw: entry.raw,
        mode: entry.mode.clone(),
        description: entry.description.clone(),
    };
    print_label(label, opts)
}

/// Resolve a selector, asking with fzf when several labels match.
fn select_entry(history: &History, selector: Option<&str>) -> Result<Option<history::Entry>> {
    match history.select(selector)? {
        Selection::One(entry) => Ok(Some(entry)),
        Selection::Many(entries) => {
            let exe = std::env::current_exe()?;
            let preview = format!(
                "{} __history-preview {{3}}",
                shell_quote(&exe.to_string_lossy())
            );
            let lines: Vec<String> = entries
                .iter()
                .map(|(n, e)| {
                    format!(
                        "{}\t{}",
                        history_line(*n, e),
                        e.base.with_extension("meta").to_string_lossy()
                    )
                })
                .collect();
            let picked = term::fzf_pick(&lines, "reprint", Some(&preview), None)?;
            Ok(picked.map(|i| entries[i].1.clone()))
        }
    }
}

fn history_line(number: usize, entry: &history::Entry) -> String {
    format!(
        "{number:>3}  {}  {:<7} {:>5}  {}",
        entry.last_printed(),
        entry.mode,
        format!("x{}", entry.prints),
        entry.description
    )
}

fn list_history(history: &History, query: Option<&str>) -> Result<ExitCode> {
    let entries: Vec<(usize, history::Entry)> = match query.filter(|q| !q.is_empty()) {
        Some(query) => history.search(query)?,
        None => history
            .entries()?
            .into_iter()
            .enumerate()
            .map(|(i, e)| (i + 1, e))
            .collect(),
    };
    if entries.is_empty() {
        match query {
            Some(query) => {
                term::warn(&format!("No printed label matches '{query}'."));
                return Ok(ExitCode::FAILURE);
            }
            None => term::info(&format!(
                "No labels printed yet (history: {}).",
                history.dir.display()
            )),
        }
    }
    for (number, entry) in &entries {
        println!("{}", history_line(*number, entry));
    }
    Ok(ExitCode::SUCCESS)
}

fn show_entry(entry: &history::Entry) {
    println!("description: {}", entry.description);
    println!("mode: {}", entry.mode);
    println!("prints: {}", entry.prints);
    println!("host: {}", entry.host);
    println!("first: {}", entry.first_printed());
    println!("last: {}", entry.last_printed());
    println!("image: {}", entry.image_path().display());
    if let Ok(image) = entry.image() {
        println!();
        term::show_image(&image);
    }
}

fn history_command(cmd: HistoryCmd) -> Result<ExitCode> {
    let history = History::open(cmd.history_dir.as_deref())?;
    match cmd.action {
        None => list_history(&history, cmd.query.as_deref()),
        Some(HistoryAction::List { query }) => list_history(&history, query.as_deref()),
        Some(HistoryAction::Show { selector }) => {
            let Some(entry) = select_entry(&history, selector.as_deref())? else {
                bail!("nothing selected")
            };
            show_entry(&entry);
            Ok(ExitCode::SUCCESS)
        }
        Some(HistoryAction::Rename { selector, name }) => {
            let Some(entry) = select_entry(&history, Some(&selector))? else {
                bail!("nothing selected")
            };
            let entry = history.rename(&entry, &name)?;
            term::info(&format!("Renamed to: {}", entry.description));
            Ok(ExitCode::SUCCESS)
        }
        Some(HistoryAction::Rm { selector, yes }) => {
            let Some(entry) = select_entry(&history, selector.as_deref())? else {
                bail!("nothing selected")
            };
            if !yes && !term::confirm(&format!("Delete '{}' from the history?", entry.description))
            {
                return Ok(ExitCode::FAILURE);
            }
            history.remove(&entry)?;
            term::info(&format!("Deleted: {}", entry.description));
            Ok(ExitCode::SUCCESS)
        }
        Some(HistoryAction::Path) => {
            println!("{}", history.dir.display());
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn history_preview(meta: &std::path::Path) -> Result<ExitCode> {
    let history = History::open(meta.parent())?;
    let Some(entry) = history
        .entries()?
        .into_iter()
        .find(|e| e.base == meta.with_extension(""))
    else {
        return Ok(ExitCode::SUCCESS);
    };
    println!("description: {}", entry.description);
    println!(
        "mode: {}  prints: {}  host: {}",
        entry.mode, entry.prints, entry.host
    );
    println!("last: {}", entry.last_printed());
    println!();
    if let Ok(image) = entry.image() {
        term::show_image_in_fzf(&image, 4);
    }
    Ok(ExitCode::SUCCESS)
}
