# NetBox

`printlabel --netbox` prints a label for a NetBox device, rack, module or
inventory item: a QR code linking to the object, and its asset tag.
Lookups go through [`nbx`](https://github.com/pschmitt/nbx).

```sh
printlabel --netbox 123              # by id
printlabel --netbox Schmutzi         # by name
printlabel --netbox '#LGE-0001'      # by asset tag
printlabel --netbox 109PNEB0E740     # by serial
printlabel --netbox                  # pick from all objects with fzf
printlabel --netbox Schmutzi --long  # QR code, name, asset tag and serial
printlabel --netbox Schmutzi --vertical
```

Exact matches win; otherwise a broader search runs, and several matches open
`fzf`. The chosen object is shown before printing.

| Option | |
| --- | --- |
| `--long` | Name, asset tag and serial next to the QR code |
| `--vertical` | Rotate the text next to the QR code |
| `--black` | Invert the QR code for black tape |
| `--netbox-url URL` | NetBox base URL, or `NETBOX_URL` |
| `--netbox-token TOKEN` | API token, or `NETBOX_API_TOKEN` |

Device images shown in the preview are cached in
`${XDG_CACHE_HOME:-~/.cache}/printlabel/device-images`.
