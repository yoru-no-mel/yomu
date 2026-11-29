# 読 Yomu — Architecture

Yomu is a local-first desktop reader for light novels and documents. Opening a novel should land on its text; reopening it should land on the passage you left. No library import is required.

## Proposed implementation

Rust is a project requirement. Implement the desktop shell, UI, input handling, reader session and format adapters in Rust. Proposed baseline: egui/eframe for the desktop window and overlays, with PDFium accessed through Rust bindings for PDF rendering and text extraction. PDFium is a bundled native dependency; it does not require a JavaScript UI. For EPUB, use Rust ZIP and XML/XHTML parsing and spike a Rust text-layout stack against the typography fixtures before selecting it. Ruby, bidirectional text, illustrations, selection and source-to-layout mapping are acceptance criteria for that choice. Ship fonts and renderer dependencies locally.

| Component | Owns |
| --- | --- |
| Desktop shell | File picker, file associations, drag and drop, window decorations, recent session storage. All open actions enter the same open-document path. |
| Document loader | Identify content, validate the container, build metadata and an ordered reading sequence, expose only resources belonging to the open document. |
| Format adapters | PDF: page boxes, rendered page tiles and positioned text for selection where available. EPUB: spine, navigation document, supported publication styles and chapter layout. A later plain-text adapter can reuse the flow layout. |
| Reader session | One active document, current location, settings, navigation bounds, and commands such as step, seek, and restore. Ask the adapter what it supports before exposing a control. |
| Reader window | Page surface, input routing, overlays and native-accessible controls. Labels and enabled states derive from the same session snapshot. |

## Miru compatibility baseline

Follow Miru’s Cargo manifest and module boundaries for the desktop layer. Use one Rust application crate, an undecorated eframe/egui 0.32 viewport, rfd 0.15 for the native file picker, serde 1 + toml 0.8 for Yomu’s own configuration, and zip 2 for EPUB containers. Keep document work off the egui thread using std::thread and crossbeam-channel 0.5; no async runtime is required. Workers return CPU-side page tiles or chapter layout results and request a repaint. The UI thread owns texture creation, input and painting. Keep PDFium document handles on their owning worker.

Use Miru’s src/main.rs, src/app.rs, src/chrome/, src/input.rs, src/theme.rs and src/config.rs as the reference for window setup, event routing, overlays, keyboard commands, colors and settings. Adapt src/loader.rs’s current-first loading and bounded cache to document requests. Replace the image playlist and image source layer with a document session and PDF/EPUB adapters: an EPUB spine entry is a chapter, not a screen. Miru’s CJK font handling is relevant to the 読 mark and Japanese UI labels; body text still needs the EPUB typography checks. Keep Yomu’s preferences and reading history under its own application ID.

## Position is format-specific

* PDF: store the zero-based page index and an unrotated, normalized point on the page with its viewport alignment. Display one-based page numbers. On resize or zoom, map the point into the new viewport.
* EPUB: store a spine item identifier and source locator (XHTML node path and text offset) for the first visible passage. Capture before changing font, margins or window size; restore after the Rust layout engine resolves fonts and line breaks. Fall back to the chapter start if the passage disappeared.
* EPUB progress is an estimate across the spine. Build a location map from text offsets in reading order, giving image-only items a stop. Seeking and display use the same map. Never persist a percentage or a generated screen number as the primary bookmark.

## Lifecycle and boundaries

Opening starts a candidate session. Keep the current document until the candidate’s first view is ready; on failure keep the current place and report the reason. Tag asynchronous loads, seeks and renders with a session and request generation so stale results cannot replace a newer view. Release old render jobs, textures and page buffers after switching. Render the visible PDF region first and retain a bounded neighbor cache; lay out only the EPUB sections needed for the current view.

Store versioned preferences and last locations in app-local storage, keyed by a document fingerprint rather than title. Debounce writes, flush the latest settled position on close, and replace records atomically. Missing or obsolete records should open at the beginning.

Treat document contents as untrusted: parse publication markup as data, ignore embedded scripts and resolve only book-local resources, restrict archive paths and decompressed sizes, and keep external links behind an explicit user action. V1 covers unencrypted PDF and DRM-free reflowable EPUB. Report encrypted, malformed and unsupported layouts explicitly; do not silently render a broken book.
