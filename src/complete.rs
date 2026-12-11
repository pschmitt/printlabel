//! Dynamic shell completion candidates: history entries, fonts, printers.
//! The shell asks the binary itself (`COMPLETE=zsh printlabel`), so the
//! candidates are always those of this machine.

use clap_complete::CompletionCandidate;

use crate::history::History;
use crate::{printer, render};

/// History entries by number, described by their name and last print.
pub fn history() -> Vec<CompletionCandidate> {
    let dir = std::env::var_os("PRINTLABEL_HISTORY_DIR").map(std::path::PathBuf::from);
    let Ok(history) = History::open(dir.as_deref()) else {
        return Vec::new();
    };
    history
        .entries()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(i, entry)| {
            CompletionCandidate::new((i + 1).to_string())
                .help(Some(
                    format!(
                        "{} ({}, {}×, {})",
                        entry.description,
                        entry.mode,
                        entry.prints,
                        entry.last_printed()
                    )
                    .into(),
                ))
                .display_order(Some(i))
        })
        .collect()
}

/// Installed font families.
pub fn fonts() -> Vec<CompletionCandidate> {
    render::font_families()
        .unwrap_or_default()
        .into_iter()
        .map(CompletionCandidate::new)
        .collect()
}

/// Brother printers BlueZ knows.
pub fn printers() -> Vec<CompletionCandidate> {
    printer::printer_candidates()
        .unwrap_or_default()
        .into_iter()
        .map(|addr| CompletionCandidate::new(addr.to_string()).help(Some("Brother P-touch".into())))
        .collect()
}
