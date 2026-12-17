# Terminal UI

```sh
printlabel tui
printlabel          # the same, without arguments in a terminal
```

The TUI has two tabs. **History** lists printed labels with a preview of the
selected one. **New label** is a form for text, cable, QR code, image and
NetBox labels with a live preview. Printing, printer status and NetBox
searches run in the background.

Images show in kitty graphics, sixel or iTerm when the terminal supports
them, else in half blocks. Inside tmux, the client looking at the pane
decides: kitty graphics for kitty and TermuxPP clients, sixel (drawn by
tmux 3.4+) for a client with sixel support, half blocks otherwise. Kitty
images are sized in cells, so a kitty window and a phone attached to the
same session both show them right. In NetBox mode the preview also shows
the object's details and, for devices, the device type picture.

Once the printer has reported its tape (when printing, or with `Ctrl-S`),
previews show the label in the tape's colours. Previews span the tape's
whole width (12 mm until the printer reports its tape), so they show the
label's real proportions: a smaller font looks smaller.

Every print from the form stores its recipe (type, fields and toggles) with
the label: `e` in the history opens it in the form to change and print it.
The TUI opens on the new label form, filled with the settings of the last
print (type, icon, sizes, font and toggles), kept in
`$XDG_STATE_HOME/printlabel/last-settings.json`.

The mouse works too: click a tab, a history entry, a form field or a value
to change it, double-click to print, and scroll lists with the wheel.

Inside tmux, Ctrl-H arrives as Backspace; it switches to the history only
when no text field has the focus (`Esc` always does). Set
`PRINTLABEL_TUI_LOG=FILE` to record every terminal event when keys seem
to go missing.

## Keys

| Where | Key | |
| --- | --- | --- |
| History | `↑` `↓` `j` `k` `g` `G` | Select |
| History | `Enter` `p` | Print again |
| History | `+` `-` | Number of copies |
| History | `/` | Filter by name |
| History | `e` | Edit: open the label in the form |
| History | `r` `d` | Rename, delete |
| History | `n` `Tab` | New label |
| History | `s` | Printer status |
| New label | `Tab` `↑` `↓` `Enter` | Next field |
| New label | `←` `→` `Space` | Change the type, icon or a toggle |
| New label | `←` `→` `+` `-` | Step a number (sizes, wrap zone, copies) |
| New label | `Enter` (font field) | Pick an installed font (type to filter); `←` `→` step through them |
| New label | `Ctrl-P` | Print (`Enter` only moves on, or searches in the NetBox field) |
| New label | `Esc` | Back to the history |
| Everywhere | `Ctrl-H` `Ctrl-N` | History, new label |
| Everywhere | `Ctrl-P` `Ctrl-S` | Print, printer status |
| Everywhere | `?` | Help |
| Everywhere | `Ctrl-C` `Shift-Alt-Q` | Quit |

The font field offers the installed font families (`printlabel fonts`); the
preview follows the highlighted font while you pick, and `Esc` goes back to
the one you had. A font file or a fontconfig name, as `--font` takes, still
comes in through the last settings or `--font`. Text and
QR code labels have a text size field (mm, as `--font-size`); empty means
`auto`, as big as fits. Cable labels keep their own font size (8 mm).
