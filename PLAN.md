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

### v0.4.0: search you can see and steer (built; page thumbnails for PDFs and drag-to-pan were left out)

Findings from using 0.3.0 on real files: results are small, image previews are cropped or tiny,
relevance is invisible, and there are no controls for combining words. Multiple words already
need to all match (checked: a file must contain every word), but nothing says so.

**A. Results that show what matched**
- Match crop: for an image or PDF page, the result shows the region around the first match,
  with the word highlighted, instead of a 48 px thumbnail of the whole page.
- Three densities (compact, comfortable, large) and a draggable divider between list and preview.
- Grid shows whole pictures (no cropping), with a tile size slider and the match crop on hover.
- Preview opens fitted to width, with fit height, zoom, drag to pan, next/previous match
  (n and N), and page thumbnails for PDFs.

**B. Relevance you can read**
- A match percentage on every result, scaled against the best hit, with a tooltip saying why.
- Filter chips: Strong (70% and up), Good (40% and up), Any.
- "Why it matched" line: each word with its count in that file, for example `invoice x3, kettle x1`.

**C. Several keywords**
- Words become chips, each with its own count, plus the overlap: `invoice 312, kettle 40, both 12`.
- Mode control: All words (default), Any word, Exact phrase.
- Operators: `"exact phrase"`, `a OR b`, `-excluded`, `near:3` (words within 3 of each other).
- "Also show files with some of the words", ranked by how many matched (2 of 3 words).
- Each word gets its own highlight colour in list and preview.

**D. A real filter bar**
- Controls instead of typed filters: type, date range, folder, size, page count, and
  has link / email / secret / QR. Active filters show as removable chips; typed ones still work.

**E. Polish**
- Result count and time, loading placeholders, better empty states ("no match, try these"),
  remembered window layout, first-run tips.

Order: A, then C and B together (they share the matching code), then D, then E.
Each ends in an installed build to try before moving on.

### v0.5.0: complete on Linux (then Windows and macOS)

Decisions: finish and polish on Linux first; mostly English content, so Indian scripts wait;
meaning search is in. Honest starting point: 0.4.0 is a good keyword search, and keyword
search is a commodity. This release is about finding things you can only describe.

**A. Index what you meant to index (first, small)**
- Documents by default. Source code and config files (`.rs .py .js .ts .json .toml .yml` and similar)
  are skipped unless "Include code files" is on in Settings.
- Folders that are code projects (hold `.git`, `package.json`, `Cargo.toml`, `pyproject.toml`) are skipped
  unless added on purpose.
- One-click "Remove code files from the index" for what is already there; a "Skipped" list that says what
  was left out and why.
- Indexing control: time left estimate, per-folder progress, a CPU limit, pause on battery.
- Watch folders with inotify instead of looking every 20 seconds; reuse the text of a renamed or moved
  file by its content hash instead of reading it again.

**B. Meaning search**
- Local models only, no network after setup. A small text model for what the words mean and an
  image model for what a picture shows.
- Hybrid: keyword and meaning results are merged, and results found only by meaning are labelled.
- Each typed word is matched on its own, by exact text or by meaning, and a file must match every
  word (the intersection). "kettle receipt" does not need those exact words together.
- Built in the background at low priority; search works at once and gets better as it finishes.
- A switch to turn it off; measured on a copy of real files before it ships.

**C. Fast to reach**
- Quick-open: a small centred window from the keyboard shortcut. Type, arrows, Enter.
- GNOME search provider: press Super, type, and Findling results appear in the Activities overview.

**D. A screen that helps before you type**
- Home: recent files, smart collections (Receipts, Tickets, Chats, Documents), a timeline by month.
- Extracted info beside the preview: links, emails, amounts, dates, order and tracking numbers, each with Copy.
- Quick Look (Space), multi-select for copy, trash and open, drag a result out into another app.
- Search box: suggestions from your own words, recent searches, a short operator help.

**E. More file types**: Word, Excel, PowerPoint, OpenDocument, EPUB, web pages, email files.

**F. Ready to hand to others**: AppImage and Flatpak, a clean install test, CI, a local diagnostics page,
a note on privacy (nothing leaves the machine).

Order: A, B, C, D, E, F. Each ends in an installed build.

### Smaller index (built)

Measured on a copy of a real index with 27,941 files: 3,180 MB became 309 MB, with the same files, the same
stored text and the same exact matches. Nearly all of the waste came from files removed long ago: the search
index keeps a note of each removed text until its pieces are joined, and the largest pieces were never joined.

- "Shrink the index" also forgets words that are in no file any more, and picture data of removed files.
- After that first shrink, or from the start in a new index, the background worker tidies up by itself once many
  files were removed or changed: short steps, and searching keeps working.
- Reading a file again with the same outcome no longer writes to the search index, and "Rebuild index" starts
  from an empty search index instead of deleting row by row.
- A changed or removed picture no longer leaves its old picture data behind.

### Later
Windows and macOS builds, Word files, Hindi and other scripts, search by picture content.

### Next goal: better ranking, easier clean-up, proof it survives a crash

Ideas taken from a comparison with a hybrid search engine proposal. No change to the index layout.

- [x] Search quality test: fixed files, about 30 searches, the file each should find. Run before any ranking change.
- [x] Reciprocal Rank Fusion on the desktop: one ranking for text matches and look-alike pictures.
      The phone has only text matches, so there is nothing to merge there.
- [x] Similar photos on desktop and phone: keep one of a set, or delete a single file.
- [x] Crash test: stop the app while it reads, start again, nothing lost or broken.
- [ ] Phone screens checked on the laptop with a stand-in for the app underneath; then on the phone.

Later: meaning search over whole passages (costs reading time, heat and index size).
Not planned: gRPC, own write-ahead log, own file format, HNSW. SQLite covers storage.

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
