# Findling

Find anything you have read or captured, from one search box. Everything stays on your machine.

Early work towards v0.1.0 (see [PLAN.md](PLAN.md)). Text files can be indexed and searched
from the command line. PDFs, images and folder watching are not built yet.

## Try the search core

```bash
cargo run -- index ~/Documents
```

```bash
cargo run -- search invoice march
```

Set `FINDLING_DB=/tmp/trial.db` to try it without touching your real index.

## Desktop window

Needs system packages first:

```bash
sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev
```

Then:

```bash
npm --prefix ui install
```

```bash
cargo install tauri-cli --version "^2" --locked
```

```bash
cargo tauri dev
```

## Tests

```bash
cargo test
```
