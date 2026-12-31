# Contributing to Findling

Thanks for helping. Findling is a desktop app that searches your own documents, PDFs and screenshots, and keeps
everything on your computer. This page takes you from an empty folder to a pull request.

Contributors from open source programs such as SWoC are welcome, and so is everyone else. The same steps apply to all.

## Pick something to work on

1. Look through the [open issues](https://github.com/NikhByte/Findling/issues). Those labelled
   [`good first issue`](https://github.com/NikhByte/Findling/labels/good%20first%20issue) are small and name the files
   to change. [`help wanted`](https://github.com/NikhByte/Findling/labels/help%20wanted) ones need more time.
2. Comment that you would like to take it, with a line on how you plan to do it. **Wait until it is assigned to you**
   before you start, so two people do not build the same thing.
3. Please take one issue at a time. If a week passes without news, it may go to someone else. If you are stuck, say so
   in the issue: that is not a problem.

Have an idea of your own, or found a bug that is not listed? Open an issue first, before writing code.

## Set it up

Findling runs on Linux. It is built and tried on Ubuntu; other distributions may need other package names. On Windows
or macOS, use a Linux virtual machine for now.

You need [Rust](https://rustup.rs) 1.95 or newer and [Node.js](https://nodejs.org) 22. The Rust from your
distribution's packages may be too old, so prefer rustup.

Fork the repository on GitHub, then:

```bash
git clone https://github.com/<your-name>/Findling.git
cd Findling
git remote add upstream https://github.com/NikhByte/Findling.git

sudo apt install build-essential libwebkit2gtk-4.1-dev libxdo-dev libayatana-appindicator3-dev librsvg2-dev poppler-utils
npm --prefix ui ci
```

### Run it

Use two terminals. The first serves the interface, and shows your changes to it as you save:

```bash
npm --prefix ui run dev
```

The second builds and starts the app. The first build takes several minutes:

```bash
FINDLING_DB=/tmp/findling-dev/index.db cargo run -p findling-app
```

`FINDLING_DB` gives you a throwaway index, so your own is left alone. Close an installed Findling first: only one copy
runs at a time, and starting a second just shows the first.

**Work with made-up files.** The app can move files to the trash, so add a folder of samples and not your real documents.

### Text in pictures

Everything else works without the recognition models; the app then says "Words in pictures are not read" in red, which is fine. To work on reading pictures and scans, fetch them (about 200 MB)
and point the app at them:

```bash
scripts/get-models.sh
FINDLING_MODELS="$PWD/src-tauri/models" FINDLING_DB=/tmp/findling-dev/index.db cargo run -p findling-app
```

## Where things are

| Folder | What is in it |
|---|---|
| `crates/core` | Reading files, the index and search. No window code. Most tests are in `src/tests.rs` |
| `crates/cli` | A small command line version, handy for trying the core |
| `src-tauri` | The desktop app: commands the window calls, background reading, tray, clipboard |
| `ui` | The interface: React, TypeScript and Tailwind |
| `docs` | The website |

A search starts in `ui/src/App.tsx`, calls `search` in `src-tauri/src/main.rs`, which uses `Index::search_in` in
`crates/core/src/lib.rs`. What the search box understands is in `crates/core/src/query.rs`.

## Rules that do not bend

- **No network code in the app.** Nothing a person searches or stores may leave their computer.
- **A person's files are never changed.** The only exception is moving one to the trash when they ask for it.
- **Works from the keyboard**, and in both the light and the dark theme.
- **New dependencies need a reason.** Ask in the issue first.

## Make the change

```bash
git fetch upstream
git switch -c short-name-of-the-change upstream/main
```

- Do what the issue asks and nothing else. Other improvements are welcome as their own issue.
- Match the code around you. Comments are short and say why, not what.
- Words in the interface are plain: "Move to trash", not "Delete operation".
- A change in `crates/core` comes with a test that fails without it.

Before you open the pull request, run what applies:

```bash
cargo test --locked                       # the core
npm --prefix ui run build                 # types and the interface
cargo check --locked -p findling-app      # the desktop app
cargo clippy --locked --workspace         # should show nothing new from your change
```

## Open the pull request

- One issue per pull request, against `main`. Write `Closes #12` in the description, with the number of the issue.
- Say what changed, why, and how you tried it. For anything you can see, add a screenshot before and after, made with
  sample files.
- Write commit messages as a plain sentence, such as "Keep the list open when a file is trashed".
- You may use any tool to write code, but you must understand all of it and be able to explain it in review. Pull
  requests that were clearly never run will be closed.

The checks run on every pull request and have to pass. Reviews may ask for changes: push them to the same branch.

## Report a bug

Say what you did, what you expected and what happened, with your Linux distribution and the Findling version. In the app,
**Settings → Copy diagnostics** gives a short report with no file names or contents. Please do not post private files
or screenshots.

If the problem could expose someone's data, do not describe it in public. Open an issue that only says you found a
security problem, and you will be given a private way to send the details.

## License

Findling is under the [MIT License](LICENSE). By contributing, you agree that your work is shared under it too.
