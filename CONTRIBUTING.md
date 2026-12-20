# Contributing

Thanks for helping. OpenG15 is small on purpose: keep changes focused and the service light.

## Build and check

```sh
# Debian/Ubuntu build dependencies for the Slint UI
sudo apt install libfontconfig1-dev libxkbcommon-dev libxcb-shape0-dev libxcb-xfixes0-dev libwayland-dev
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`openg15 --demo` runs the UI with made-up readings, so UI work does not need a Dell laptop.
`openg15d run --dry-run --socket /tmp/og.sock --state /tmp/og-state` runs the service without
writing to the hardware (it still needs the `alienware-wmi` driver to read sensors).

## Rules

- **Hardware safety first.** Only documented kernel and vendor interfaces. No direct EC writes, no
  kernel drivers on Windows. Every change must be undone when the service stops.
- `openg15-core` has no I/O in its logic modules; put decisions there and test them.
- No new dependency without a reason in the PR.
- Commits follow [Conventional Commits](https://www.conventionalcommits.org/)
  (`feat(ui): add fan page`, `fix(core): …`).

## Translations

UI strings live in `crates/openg15/ui/*.slint` inside `@tr("…")`. Translations are `.po` files in
`crates/openg15/lang/<code>/LC_MESSAGES/`. To add a language, copy an existing `.po` file, translate it
and add the code to the language list in the UI. A test fails when a string has no translation.

## Reporting hardware

Use the "Hardware report" issue form; it helps us mark models as tested.
