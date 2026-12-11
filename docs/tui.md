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
them, else in half blocks.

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
| Everywhere | `F1` `F2` | Switch tabs |
| Everywhere | `Ctrl-P` `Ctrl-S` | Print, printer status |
| Everywhere | `?` `Ctrl-C` | Help, quit |

The font field takes a file or a fontconfig name, as `--font` does.
