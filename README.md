# Findling

Find anything you have read or captured, from one search box. Documents, PDFs and screenshots
are read on your own computer; nothing is sent anywhere.

First release, v0.1.0 (see [PLAN.md](PLAN.md)). Linux only for now.

## What works

- Add folders or single files, by button or by dropping them on the window
- Markdown, text, HTML, JSON, CSV, PDF (scanned pages too) and images
- Search as you type, with partial words; matches are highlighted in the preview
- Open the file or its folder, copy its text
- Click or drag on an image to copy just those lines
- Filters: `type:pdf`, `type:image`, `type:text`, `in:folder`, `date:week`, `before:2026-03`, `after:aug`
- With few exact matches, typos, misread characters and related words are tried, and labelled
- Save searches you use often
- Sidebar with every indexed folder, file counts and one-click narrowing; leave any subfolder out
- List or thumbnail grid; sort by best match, date or name
- Copy an image or a path, or move a file to the trash
- Settings: theme, pause, keep running in the tray, start at sign-in, rebuild the index
- `has:link`, `has:email` and `has:secret` filters (secrets are a best guess: known key shapes, private keys, "password = value")
- QR codes in screenshots are read, so their contents are searchable (re-read old images from Settings)
- Results show the part of the picture around the match; S/M/L sizes, resizable list, grid size slider
- Several words: all must match. Chips show each word's file count; All / Any / Exact phrase; `"phrase"`, `a OR b`, `-word`, `near:3`
- Match percentage, a Relevance filter, how often each word appears, a colour per word
- Filters menu: date, type, size, pages, contains (link, email, key, QR), folder
- Near-identical screenshots are folded into one result; "≈ Group" turns it off
- Trash has an Undo; "With source" copies text followed by the file name and page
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
