# Contributing

Thanks for helping. OpenG15 is small on purpose: keep changes focused and the service light.

## Build and check

Use Rust 1.95 or newer. On Windows, install the MSVC C++ build tools and Windows SDK.

```sh
# Debian/Ubuntu build dependencies for the Slint UI
sudo apt install libfontconfig1-dev libxkbcommon-dev libxcb-shape0-dev libxcb-xfixes0-dev libwayland-dev
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
python3 crates/openg15/check_translations.py
```

`openg15 --demo` runs the UI with made-up readings, so UI work does not need a Dell laptop.
The [isolated dry-run command](README.md#command-line) runs the controller without hardware writes.
Real sensor readings still need a supported Dell thermal interface. To regenerate demo screenshots:

```sh
OPENG15_SNAPSHOT_DIR=target/snapshots cargo test -p openg15 --locked tests::snapshots -- --ignored --exact
```

Copy the selected English screenshots to `docs/img/`; other generated snapshots are ignored.

## Rules

- **Hardware safety first.** Only documented kernel and vendor interfaces. No direct EC writes, no
  kernel drivers on Windows. Restore temporary fan settings on orderly service shutdown; preserve
  explicitly persistent user settings.
- `openg15-core` has no I/O in its logic modules; put decisions there and test them.
- No new dependency without a reason in the PR.
- Commits follow [Conventional Commits](https://www.conventionalcommits.org/)
  (`feat(ui): add fan page`, `fix(core): …`).

## Translations

UI strings live in `crates/openg15/ui/*.slint` inside `@tr("…")`. Translations are `.po` files in
`crates/openg15/lang/<code>/LC_MESSAGES/`. To add a language, copy an existing `.po` file, translate it
and update the language lists in the UI and preferences, plus the translation checker.
Run `python3 crates/openg15/check_translations.py` to check translations and placeholders.

## Releasing

Release Please maintains the version in the workspace manifest and lockfile. Before the first
release, the release manifest uses `0.0.0` to represent no published version and the config
sets the initial version to `0.1.0`. After the release PR is merged, the release workflow
creates a draft and builds the Linux and Windows archives, checksums and attestations. Review
the generated changelog and publish the draft only after both platform builds succeed.

## Reporting hardware

Use the "Hardware report" issue form; it helps us mark models as tested.
