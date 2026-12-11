# Agent guidance

`printlabel` is a Rust CLI and TUI that renders labels and prints them on a
Brother P-touch Cube over Bluetooth. The repository includes a Nix flake.

## Development

- Keep `README.md`, `docs/` and `--help` in step with the CLI.
- Build and test in `nix develop` (`cargo test`, `cargo clippy --all-targets
  -- -D warnings`, `cargo fmt`).
- Validate rendering with `-o FILE` and synthetic input. Do not use real
  inventory records or send jobs to a physical printer while testing.
- The history format (`<name>_<id>.png` plus `key=value` `.meta`) is shared
  with existing history directories; keep it readable.
- `.github/logo.svg` is the project logo (README, Circus dashboard).

## CI

- Before changing CI, inspect the current guidance in `pschmitt/ci-workflows`. Pin shared reusable workflow and action references to `@main`.
