# Agent guidance

`printlabel` is a Python utility for preparing and sending label-printing jobs. The repository includes a Nix flake and a Pipenv environment.

## Development

- Keep CLI behavior aligned with `README.md` and the existing scripts.
- Use the flake development environment for Python tooling; review the `Pipfile` when changing dependencies.
- Validate formatting/encoding with synthetic input. Do not use real inventory records or send jobs to a physical printer while testing.

## CI

- Before changing CI, inspect the current guidance in `pschmitt/ci-workflows`. Pin shared reusable workflow and action references to `@main`.
