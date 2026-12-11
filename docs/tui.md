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
decides: kitty graphics for kitty and TermuxPP clients, sixel (drawn by tmux 3.4+) for
a client with sixel support, half blocks otherwise, sized for that client's
cells. Switching clients switches the images. In NetBox mode the preview also shows the
object's details and, for devices, the device type picture.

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
| History | `r` `d` | Rename, delete |
| History | `n` `Tab` | New label |
| History | `s` | Printer status |
| New label | `Tab` `↑` `↓` | Next field |
| New label | `←` `→` `Space` | Change the type, icon or a toggle |
| New label | `Enter` | Print (search in the NetBox field) |
| New label | `Esc` | Back to the history |
| Everywhere | `Ctrl-H` `Ctrl-N` | History, new label |
| Everywhere | `Ctrl-P` `Ctrl-S` | Print, printer status |
| Everywhere | `?` | Help |
| Everywhere | `Ctrl-C` `Shift-Alt-Q` | Quit |

The font field takes a file or a fontconfig name, as `--font` does.
