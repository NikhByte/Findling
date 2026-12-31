# Findling

Find anything you have read or captured, from one search box. Findling reads your documents, PDFs
and screenshots on your own computer, and nothing is sent anywhere.

![Searching "timeout" finds the words inside a screenshot and in a text note; the match is boxed on the image](docs/media/search-screenshot.png)

Version 0.5.3, in development (see [PLAN.md](PLAN.md)). Linux only for now.

## What it does

- Add folders or single files, by button or by dropping them on the window
- Reads Markdown, text, CSV, PDF (scanned pages too), Word, Excel, PowerPoint, OpenDocument, EPUB and `.eml`
  email files, and images (PNG, JPEG, WebP, BMP), including the text inside screenshots
- Source code, data files such as JSON, HTML and XML, and software project folders are left out unless you
  turn them on in Settings
- Search as you type, with partial words; every word has to match
- Matches are highlighted in the preview. On images and scanned pages the match is boxed
- Open the file or its folder, copy its text
- Click or drag on an image to copy just those lines
- Filters: `type:pdf`, `type:image`, `type:text`, `in:folder`, `date:week`, `before:2026-03`, `after:aug`
- With few exact matches, typos, misread characters and related words are tried, and labelled
- Photos are found by name and, with the picture model, by what they show. Reading the words in camera photos (JPEG) is a choice in Settings
- Files too large to read (text over 5 MB, pictures over 30 MB, PDFs over 100 MB, office files over 200 MB) are found by name only
- Save searches you use often
- Sidebar with every indexed folder, file counts and one-click narrowing; leave any subfolder out
- List or thumbnail grid; sort by best match, date or name
- Copy an image or a path, or move a file to the trash
- Settings: theme, pause, keep running in the tray, start at sign-in, rebuild the index
- `has:link`, `has:email` and `has:secret` filters (secrets are a best guess: known key shapes, private keys, "password = value")
- QR codes in screenshots are read, so their contents are searchable (re-read old images from Settings)
- Results show the part of the picture around the match; small, medium or large results, resizable list, grid size slider
- Several words: chips show each word's file count; All / Any / Exact phrase; `"phrase"`, `a OR b`, `-word`, `near:3`
- Match percentage, a Relevance filter, how often each word appears, a colour per word
- Filter menus: date, category, type, size, pages, contains (link, email, password or key, QR code), folder
- Near-identical screenshots are folded into one result; the View menu turns that off
- Trash has an Undo; "Copy text with source" adds the file name and page
- New and changed files are picked up within moments while the app is open
- Home band before you type: collections (screenshots, camera photos, WhatsApp, bills and receipts, tickets, documents, downloads and your folders with the most files) and a timeline by month
- Search box suggests words from your own files (Tab completes) and remembers recent searches
- Ctrl or Shift click picks several results to copy paths, open or trash together; Space is a quick look
- "Found in this file" lists links, emails, amounts, dates and order numbers, each with Copy
- Results can be dragged out into a file manager or another app
- Quick-open window: `findling-app --quick` shows a small search window, Enter opens the file
- Press Super and type: results appear in the GNOME overview (installed with the `.deb`)

![Searching "4,800" finds the amount on a scanned invoice PDF and boxes it on the page](docs/media/search-scanned-pdf.png)

The screenshots above use made-up sample files.
[Watch the 50-second demo] 

https://github.com/user-attachments/assets/06a9712d-864e-45d0-b1af-bd9a50aacd99


## Install

Download the `.deb` from the [releases page](https://github.com/NikhByte/Findling/releases), then:

```bash
sudo apt install ./Findling_<version>_amd64.deb
```

It includes the text recognition and picture models and pulls in `poppler-utils`.

I have built and run it on Ubuntu 26.04 (kernel 7.0). I haven't tried other distributions yet.

## Using it

Press the shortcut you bind (see below), type, and use the arrow keys to move through the results.

| Key | Does |
|---|---|
| Up, Down | Move through results |
| Enter | Open the file |
| Ctrl+C | Copy the text of the file |
| Esc | Clear the search, then close the window |

Bind `findling-app` to a key in your desktop's keyboard settings. Running it while the window is
in front minimizes it. Bind `findling-app --quick` to a second key for the small quick-open window.

| In the quick-open window | Does |
|---|---|
| Up, Down | Move through results |
| Enter, Ctrl+Enter | Open the file, show its folder |
| Alt+Enter | Open the full window |
| Esc | Hide |

| In the main window | Does |
|---|---|
| Ctrl or Shift click | Pick several results |
| Ctrl+A | Select every matching file |
| Space (empty search box), Ctrl+Space | Quick look at the selected file |
| Tab | Complete the word being typed |
| Ctrl+, | Settings |

## How it works

Findling reads each file's text: plain text directly, PDFs through `pdftotext`, and scanned pages
and images through text recognition models (PaddleOCR, as ONNX files) that run on your computer.
The text goes into a SQLite database using FTS5 with the trigram tokenizer, which is what makes
partial words work. Watched folders are followed as files change, with a slower full check as a safety net.

The app has no network code. The text recognition and picture models ship inside the installer, and the only
download is `scripts/get-models.sh`, which you run when building the package.

It never changes your files. A file is moved to the trash only when you ask for that.

### Where things are kept

| What | Where |
|---|---|
| Index | `~/.local/share/findling/index.db` |
| Text recognition models | `~/.local/share/findling/models/` (plain builds only) |

To stop searching a folder, open **Folders** and remove it. That deletes its entries from the
index and leaves the files alone. To start over, close the app and delete `index.db`.

## Not yet

Only the first 100 pages of a PDF are read. HTML files are searched with their tags included.

## Building

Needs Rust 1.95 or newer. Some Linux packages of Rust are older; [rustup](https://rustup.rs) has the current one.

```bash
# system packages
sudo apt install libwebkit2gtk-4.1-dev libxdo-dev libayatana-appindicator3-dev librsvg2-dev poppler-utils

# interface, then the app
npm --prefix ui install && npm --prefix ui run build
cargo build --release -p findling-app --features custom-protocol

# optional: fetch the models and build the .deb
scripts/get-models.sh
cargo install tauri-cli --version "^2" --locked
cargo tauri build --config src-tauri/tauri.package.json                      # .deb
cargo tauri build --config src-tauri/tauri.package.json --bundles appimage   # AppImage
```

The AppImage runs anywhere but cannot register the GNOME overview search provider, which needs files in
`/usr/share`. Use the `.deb` for that.

When running a plain build, put `det.onnx`, `rec.onnx` and `dict.txt` in
`~/.local/share/findling/models/`.

Search by meaning (`kettle` finding a file that says `teapot`) is switched off in this version. Its model is not
packaged, and `scripts/get-models.sh` fetches it only when run with `--meaning`.

For picture search (typing `red car` to find photos with no text), the same script fetches a CLIP model into a
`pictures` folder (`vision.onnx`, `text.onnx`, `tokenizer.json`). Pictures are looked at in the background after
everything else, and results that look like your words are added after the text matches. This includes camera photos whose
words are not read. Without the model, pictures are found by their name and text only.

## Tests

```bash
cargo test
```

## License

MIT. See [LICENSE](LICENSE). Third-party components are listed in [THIRD_PARTY.md](THIRD_PARTY.md).
