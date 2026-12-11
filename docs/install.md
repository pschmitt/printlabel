# Install

## Nix

```sh
nix run github:pschmitt/printlabel -- --help
nix profile install github:pschmitt/printlabel
```

As a flake input:

```nix
{
  inputs.printlabel.url = "github:pschmitt/printlabel";

  outputs = { nixpkgs, printlabel, ... }: {
    nixosConfigurations.example = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        {
          environment.systemPackages = [
            printlabel.packages.x86_64-linux.default
          ];
        }
      ];
    };
  };
}
```

The package wraps the binary with `bluez`, `fontconfig`, `fzf` and `nbx` on
its `PATH` and points `PRINTLABEL_FONT_DIR` at DejaVu.

## Cargo

```sh
cargo install --git https://github.com/pschmitt/printlabel
```

Runtime tools, found on `PATH`:

- `bluetoothctl` (BlueZ) to discover and connect the printer.
- `fc-match` and `fc-list` (fontconfig) for fonts by name.
- `fzf` to pick history entries and NetBox objects.
- `nbx` for NetBox labels.
- `kitten` (kitty) for kitty graphics previews outside the TUI.

Without `PRINTLABEL_FONT_DIR`, the DejaVu fonts are looked up through
fontconfig.

## Shell completions

The Nix package installs completions for bash, zsh and fish. They ask the
binary for candidates as you type: history entries with their names,
installed font families, paired printers, icons and files. Without Nix,
load them from the shell's rc file:

```sh
source <(COMPLETE=bash printlabel)      # ~/.bashrc
source <(COMPLETE=zsh printlabel)       # ~/.zshrc
COMPLETE=fish printlabel | source       # ~/.config/fish/config.fish
```

## Development

```sh
nix develop
cargo test
cargo clippy --all-targets -- -D warnings
```
