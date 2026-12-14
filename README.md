# Findling

Find anything you have read or captured, from one search box. Documents, PDFs and screenshots
are read on your own computer; nothing is sent anywhere.

First release, v0.1.0 (see [PLAN.md](PLAN.md)). Linux only for now.

## What works

- Add folders or single files, by button or by dropping them on the window
- Markdown, text, HTML, JSON, CSV, PDF (scanned pages too) and images
- Search as you type, with partial words; matches are highlighted in the preview
- Open the file or its folder, copy its text
- New and changed files are picked up within about 20 seconds while the app is open

## Not yet

AppImage, tray icon, start at login, and filters. Only the first 100 pages of a PDF are read.
HTML files are searched with their tags included.

## Install

Download the `.deb` from the [releases page](https://github.com/NikhByte/Findling/releases), then:

```bash
sudo apt install ./Findling_0.1.0_amd64.deb
```

It includes the text recognition models and pulls in `poppler-utils`.

## Building

```bash
sudo apt install libwebkit2gtk-4.1-dev libxdo-dev libayatana-appindicator3-dev librsvg2-dev poppler-utils
```

```bash
npm --prefix ui install && npm --prefix ui run build
```

```bash
cargo build --release -p findling-app --features custom-protocol
```

To fetch the text recognition models and build the package:

```bash
scripts/get-models.sh
```

```bash
cargo install tauri-cli --version "^2" --locked
```

```bash
cargo tauri build --config src-tauri/tauri.package.json
```

When running a plain build, put `det.onnx`, `rec.onnx` and `dict.txt` in
`~/.local/share/findling/models/`.

## Shortcut

Bind `findling-app` to a key in your desktop's keyboard settings. Running it while
the window is in front minimizes it.

## Tests

```bash
cargo test
```
