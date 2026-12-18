<div align="center">

<img src="assets/icon/moonlit.png" alt="Moonlit icon" width="160" height="160">

# Moonlit

**A fast, native Markdown editor for macOS.**

Write on the left, read on the right, or go full screen with nothing but the text.

[![Release](https://img.shields.io/github/v/release/michaelmjhhhh/moonlit?style=for-the-badge&color=446DA3&label=release)](https://github.com/michaelmjhhhh/moonlit/releases/latest)
[![macOS 11+](https://img.shields.io/badge/macOS_11+-Apple_Silicon_%7C_Intel-1C1C1E?style=for-the-badge&logo=apple&logoColor=white)](#install)
[![Keystroke to frame](https://img.shields.io/badge/keystroke_→_frame-1.6_ms-16A34A?style=for-the-badge)](#performance)
<br>
[![Rust](https://img.shields.io/badge/Rust-1.99-CE422B?style=for-the-badge&logo=rust&logoColor=white)](rust-toolchain.toml)
[![GPUI](https://img.shields.io/badge/built_with-GPUI-084CCF?style=for-the-badge)](https://github.com/zed-industries/zed/tree/main/crates/gpui)
[![License](https://img.shields.io/badge/license-Apache--2.0-0EA5E9?style=for-the-badge)](Cargo.toml)

[Website](https://michaelmjhhhh.github.io/moonlit/index.html) · [**Download**](https://github.com/michaelmjhhhh/moonlit/releases/latest) · [Shortcuts](#keyboard-shortcuts) · [Build](#build-from-source) · [Changelog](CHANGELOG.md)

</div>

---

Moonlit is built on [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui), the GPU-accelerated UI framework behind the Zed editor. It draws with Metal, parses off the main thread, and stays responsive in files tens of thousands of lines long. The Apple Silicon build is about 16 MB.

## Features

**Writing**

- **Markdown highlighting** in the editor, with line numbers you can hide or count from the cursor, as Vim's `relativenumber`.
- **Lists that continue themselves.** Enter starts the next bullet, number or task; Tab and Shift+Tab indent and outdent the item.
- **Slash commands.** Type `/` on an empty line to insert a list, task list, code block, link, image or table. Add a size or language: `/table 4x5`, `/bullet 5`, `/code rust`.
- **Paste or drop images.** A pasted screenshot, or a file pasted or dropped from Finder, is saved in an `assets` folder beside the note and linked at the cursor.
- **Find and replace** in a compact bar at the editor's corner.
- **Linting.** Rules for spacing, headings, lists, emphasis, tables and Chinese–English spacing mark issues in the editor; <kbd>⌥</kbd> <kbd>⇧</kbd> <kbd>F</kbd> fixes them in one undoable step, and saving can fix spacing. A `.neonlint.toml` sets the rules for a folder and everything in it. See [Linting](docs/linting.md).

**Reading**

- **Live preview** in Charter, a book face, of headings, links, nested and numbered lists, task lists, block quotes, code, tables with alignment, images and footnotes.
- **Outline and table of contents.** The sidebar lists the document's headings and lights the section you are in; click one to go there. Write `[TOC]` for a table of contents in the preview and the exports, and link to any heading with `#anchor` or `[[Note#Heading]]`.
- **Obsidian-style notes:** callouts (`> [!tip]`), `==highlights==`, front matter as properties, and `[[wikilinks]]` that open the linked note in Moonlit.
- **Three layouts:** Editor, Split and Preview. In Split, the preview follows the cursor; in Editor, the text sits in a centered column of readable width.
- **Zen Mode.** The document alone, full screen, in a centered column. The paragraph you are writing stays bright while the rest fades, and the line you type on stays at the middle of the screen.

**Files**

- **Tabs**, each with its own edits, undo history and scroll position.
- **Folder sidebar** for nested Markdown files, with new file and new folder.
- **Search the folder** from the sidebar, with match case, whole word and regular expressions. Unsaved edits are searched as they read, in English and Chinese.
- **Git** for a folder in a Git repository: see what changed since the last commit, word by word, then stage, commit and push from the sidebar, and browse the history as a branch graph.
- **Picks up where you left off:** Moonlit reopens the last folder and file at launch.
- **Export** to HTML, PDF or Word in the preview's font, with local images embedded.

**Look**

- Light and dark themes that follow the system, or a fixed choice in Settings.
- Separate fonts and sizes for the editor and the preview, remembered between launches.

## Install

Moonlit was previously called Neon. The current signed release is still Neon 0.27.3. The app keeps the same settings directory and supports existing `.neonlint.toml` files.

1. Download `Neon-0.27.3-macos.dmg` from the [latest release](https://github.com/michaelmjhhhh/moonlit/releases/latest).
2. Open it and drag **Neon** to Applications.

The published app runs natively on Apple Silicon and Intel with macOS 11 or later. It is signed with an Apple Developer ID and notarized by Apple.

Existing Neon users can keep their installation and use **Neon › Check for Updates…**. The app verifies signed updates before installation.

<details>
<summary>Verify a download</summary>

The 0.27.3 attestation records the original repository name. Verify that release with:

```sh
gh attestation verify Neon-0.27.3-macos.dmg --repo michaelmjhhhh/neon
```

</details>

## Keyboard shortcuts

| Files | | View | |
| --- | --- | --- | --- |
| New file | <kbd>⌘</kbd> <kbd>N</kbd> | Editor / Split / Preview | <kbd>⌘</kbd> <kbd>1</kbd> <kbd>2</kbd> <kbd>3</kbd> |
| New tab | <kbd>⌘</kbd> <kbd>T</kbd> | Zen Mode | <kbd>⌃</kbd> <kbd>⌘</kbd> <kbd>Z</kbd> |
| New folder | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>N</kbd> | Toggle sidebar | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>B</kbd> |
| Open file | <kbd>⌘</kbd> <kbd>O</kbd> | Toggle line numbers | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>L</kbd> |
| Open folder | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>O</kbd> | Settings | <kbd>⌘</kbd> <kbd>,</kbd> |
| Save | <kbd>⌘</kbd> <kbd>S</kbd> | Bigger / smaller / default text | <kbd>⌘</kbd> <kbd>=</kbd> / <kbd>⌘</kbd> <kbd>-</kbd> / <kbd>⌘</kbd> <kbd>0</kbd> |
| Save As | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>S</kbd> | **Editing** | |
| Next / previous tab | <kbd>⌃</kbd> <kbd>Tab</kbd> / <kbd>⌃</kbd> <kbd>⇧</kbd> <kbd>Tab</kbd> | Bold / Italic | <kbd>⌘</kbd> <kbd>B</kbd> / <kbd>⌘</kbd> <kbd>I</kbd> |
| Close tab | <kbd>⌘</kbd> <kbd>W</kbd> | Find | <kbd>⌘</kbd> <kbd>F</kbd> |
| Close window | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>W</kbd> | Find and replace | <kbd>⌥</kbd> <kbd>⌘</kbd> <kbd>F</kbd> |
| Files / Changes in sidebar | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>E</kbd> / <kbd>⌃</kbd> <kbd>⇧</kbd> <kbd>G</kbd> | Indent / outdent list item | <kbd>Tab</kbd> / <kbd>⇧</kbd> <kbd>Tab</kbd> |
| Search in folder | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>F</kbd> | Fix lint issues | <kbd>⌥</kbd> <kbd>⇧</kbd> <kbd>F</kbd> |
| Outline in sidebar | <kbd>⌃</kbd> <kbd>⌘</kbd> <kbd>1</kbd> | | |
| Commit, in the message | <kbd>⌘</kbd> <kbd>↩</kbd> | | |

<kbd>⌘</kbd> <kbd>}</kbd> and <kbd>⌘</kbd> <kbd>{</kbd> also switch tabs. In the search field, <kbd>↩</kbd> or <kbd>↓</kbd> opens the next match and <kbd>⇧</kbd> <kbd>↩</kbd> or <kbd>↑</kbd> the previous one. In the preview, <kbd>Space</kbd> and <kbd>⇧</kbd> <kbd>Space</kbd> page down and up, and <kbd>⌘</kbd> <kbd>↑</kbd> <kbd>↓</kbd> jump to the top and bottom.

## Performance

Each keystroke is drawn and submitted as soon as it is handled, instead of waiting for the next display refresh. Syntax highlighting reparses in the background, and only the editor redraws while you type.

Measured in an 8,600-line document on a 60 Hz display:

| | Mean | p99 |
| --- | ---: | ---: |
| Keystroke → frame submitted | 1.6 ms | 5.2 ms |
| Keystroke → first refresh it can appear on | 10.5 ms | 17.9 ms |

To reproduce, keep the Moonlit window in front and run:

```sh
script/latency-bench my-run 3    # JSON reports go to output/latency/
```

Memory use is covered by a separate [memory benchmark](docs/memory-benchmark.md).

## Build from source

Requires macOS, Xcode with the Metal toolchain, and [rustup](https://rustup.rs). The Rust version is pinned in `rust-toolchain.toml`.

```sh
cargo run --release              # build and launch
cargo test --workspace           # run the tests
script/bundle-mac --native       # package dist/Moonlit.app, .dmg and .zip for this Mac
script/bundle-mac                # universal binary for Apple Silicon and Intel
```

`cargo run` omits the updater. `script/bundle-mac` embeds Sparkle, and `script/appcast` writes the signed update feed. Keep the original bundle ID and signing keys for compatibility with Neon installations.

If the Metal compiler is missing, run `xcodebuild -downloadComponent MetalToolchain`.

| Crate | Purpose |
| --- | --- |
| `crates/moonlit` | App entry point, menus and windows |
| `crates/workspace` | Document window: editor, tabs, sidebar, status bar, file handling |
| `crates/markdown_preview` | Virtualized, incrementally updated preview |
| `crates/markdown` | Markdown parsing into blocks, with source ranges |
| `crates/export` | HTML, PDF and Word export |

## License

[Apache-2.0](Cargo.toml).
