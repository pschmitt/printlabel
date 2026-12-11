<p align="center">
  <img src=".github/logo.svg" width="160" alt="printlabel logo: a label printer with a printed label">
</p>

<h1 align="center">printlabel</h1>

<p align="center">
  Print text, cable, QR code, image and NetBox labels on a Brother P-touch
  Cube from Linux, over Bluetooth.
</p>

<p align="center">
  <a href="https://build.brkn.lol/badge/printlabel"><img src="https://build.brkn.lol/badge/printlabel.svg" alt="circus"></a>
</p>

## Features

- **Text, cable, QR code and image labels** rendered for 12 mm tape at
  180 dpi, in DejaVu Sans or any font file or fontconfig name (`--font`).
  See [docs/labels.md](docs/labels.md).
- **Cable flag labels** with a USB, network, power or Xiaomi icon, printed
  twice around a wrap zone.
- **NetBox labels** for devices, racks, modules and inventory items, found by
  id, name, serial or asset tag through [`nbx`](https://github.com/pschmitt/nbx).
  See [docs/netbox.md](docs/netbox.md).
- **History**: every printed label is kept as a PNG, to list, rename, delete
  and reprint. See [docs/history.md](docs/history.md).
- **Terminal UI** to browse the history and compose labels with a live
  preview, in kitty graphics, sixel, iTerm or half blocks. See
  [docs/tui.md](docs/tui.md).
- **Direct printing** over Bluetooth RFCOMM in the PTCBP raster protocol, with
  printer discovery and status. See [docs/printer.md](docs/printer.md).

## Install

```sh
nix run github:pschmitt/printlabel -- --help
```

To build it without Nix, or to use it as a flake input, see
[docs/install.md](docs/install.md).

## Quick start

```sh
bluetoothctl pair XX:XX:XX:XX:XX:XX        # once: pair the printer
printlabel status                          # model, tape and errors
printlabel 'USB HUB'                       # a text label
printlabel --cable --icon network 'NAS'    # a cable flag label
printlabel --qr https://example.com test   # a QR code with text
printlabel -o label.png 'USB HUB'          # save it instead of printing
printlabel reprint                         # pick a printed label with fzf
printlabel tui                             # the terminal UI
```

`printlabel --help` lists every option.

## Documentation

| Topic | |
| --- | --- |
| [Install](docs/install.md) | Nix, flake input, cargo, runtime tools, shell completions |
| [Labels](docs/labels.md) | Text, cable, QR code and image labels, fonts |
| [NetBox](docs/netbox.md) | NetBox object labels and lookup |
| [History](docs/history.md) | Listing, renaming and reprinting labels |
| [Terminal UI](docs/tui.md) | The `tui` subcommand and its keys |
| [Printer](docs/printer.md) | Pairing, discovery, status, protocol |
