# Version

`telar --version` prints the binary's name and the `telar-cli` crate version. Guild pins a telar binary partly on this line.

## Sub-features

- `version-print` prints `telar <version>` and exits 0.
- `version-strict` accepts `--version` only as the sole argument.

## How to get to it (user POV)

- Run `telar --version`.

## Driving it with verify.sh

Preconditions: baseline.

- **Print.** Run `verify.sh run "$RUN" version --version`. Stdout is exactly `telar 0.1.0` (the version in `crates/telar-cli/Cargo.toml`) and `exit=0`.
- **Strict.** Run `verify.sh run "$RUN" version-extra --version extra`. Stderr starts with `error: usage:` and `exit=1`.

## Gotchas

- The version string does not identify a build. Use `doctor.txt` and `head` in `RUN` to name the commit.
