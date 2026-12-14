# Findling (working name): release plan

A small desktop app that finds anything you have read or captured: documents, PDFs and
screenshots, from one search box. Everything stays on your machine.

"Findling" is German for foundling. No app of that name turned up in a quick web search,
and the name was unused on crates.io, npm and Ubuntu's package list on 2026-12-14.
This is not a trademark check.

## Why this and not Gyotaku or Locus

| | Gyotaku | Locus today | Findling |
|---|---|---|---|
| Screenshots and images | yes | no | yes |
| Documents and PDFs | no | yes | yes |
| Jump to the line or PDF page | image highlights | yes | yes |
| Desktop app with a shortcut | yes | no (browser) | yes |
| Indexes new files by itself | yes | no | yes |

Gyotaku is the inspiration only. It is GPL-3.0, so we copy none of its code, assets or design.

## Design: minimal

One window: a search box, a result list, a preview. Opened by a shortcut, closed with Esc.
No Library or OCR pages; folders and options live in one settings panel.
Light and dark themes. Every action works from the keyboard.

## Technology

| Part | Choice | Reason |
|---|---|---|
| Shell | Tauri 2 | Native window, small download, keeps our React UI |
| UI | React, TypeScript, Tailwind | Reuses Locus components |
| Core | Rust | Indexing and OCR off the UI thread |
| Index | SQLite FTS5, trigram tokenizer | Partial-word search, survives restarts, no full load into memory |
| OCR | PaddleOCR mobile models on ONNX Runtime | Much better on screenshots than Tesseract is expected to be; test in step 2 |
| PDF | PDFium for text and page images | One engine for indexing and preview |
| Watching | `notify` crate | New files become searchable without a rescan |

Models ship inside the installer, so the app never needs the network.

## Releases

### v0.1.0: first release (Linux, `.deb` and AppImage)
- Pick folders; suggested defaults: `~/Pictures/Screenshots`, `~/Documents`
- Index md, txt, html, pdf (including scanned pages), png, jpg, webp
- Watch folders: add, change, rename and delete are all picked up
- Search as you type, partial words, all words must match
- Preview with highlights on images and PDF pages, line jump in text
- Open file, show in folder, copy text, copy image
- Shortcut opens and closes the window; tray icon; start at login
- Pause indexing

Never changes or deletes your files.

### v0.2.0: smarter search
- Filters: `type:`, `in:`, `date:`, `before:`, `after:`
- Typo tolerance and near matches for OCR misreads
- Related-word search, showing which word matched
- Select lines on an image and copy them
- Saved searches

### v0.3.0: tidy up
- Group near-identical screenshots
- Move to trash with undo
- `has:link`, `has:email`, `has:secret`; QR codes
- Copy a passage with its source (file and page)

### Later
Windows and macOS builds, Word files, Hindi and other scripts, search by picture content.

## Build order for v0.1.0

Each step ends in something you can run.

1. New repo `~/DevByte/findling`, Tauri shell showing an empty search window.
2. OCR trial on 30 of your screenshots and a scanned PDF. Decide the OCR engine here.
3. Rust core: scan folders, extract text, store in SQLite, search from a command line.
4. UI: search box, results, previews with highlights.
5. Background watcher, settings, first-run folder choice.
6. Shortcut, tray, start at login.
7. Tests, CI, packaging, README, tag `v0.1.0`.

## Release checklist for v0.1.0

Targets, to be measured before release:

- [ ] Search under 50 ms with 5,000 files indexed
- [ ] New screenshot searchable within 3 s
- [ ] Window appears within 300 ms after the first launch
- [ ] Under 200 MB memory while hidden
- [ ] Works with networking switched off
- [ ] Clean install and uninstall of the `.deb`

## Known constraints on your laptop (Ubuntu 26.04, GNOME, Wayland)

- Apps generally cannot grab a global shortcut here. We add a GNOME custom shortcut that
  runs the app, and a second run toggles the window.
- Wayland may decide where the window appears.
- Tauri needs system packages that are not all installed (`webkit2gtk-4.1` development
  files are missing). You would run:

```bash
sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev
```

## Before publishing

Choose a license (MIT is the simple choice) and check the licenses of the OCR models and PDFium.
