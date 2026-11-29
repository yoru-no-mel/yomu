# 読 Yomu — Delivery plan

Deliver a desktop reading loop first: open → read → move → close → resume. PDF and reflowable EPUB are the release formats. Plain text is the first follow-on; fixed-layout EPUB, additional ebook containers, OCR and annotations are separate scope.

| Stage | Deliverable | Exit check |
| --- | --- | --- |
| 1. Prove rendering | Rust desktop prototype with a text PDF, scanned PDF, illustrated light novel and RTL/ruby EPUB. Verify PDFium packaging and prototype EPUB shaping, ruby, selection and source-offset mapping in Rust on intended desktop platforms. | Offline opening, legible rendering, reading order and text selection work where the source provides text. Record unsupported layout cases before promising support. |
| 2. Establish the reader shell | 読 identity, empty state, unified picker/drop/OS-open route, candidate session switching and error messages. | All three open routes show the same document. A failed open preserves the old view; rapid A→B opens end on B. |
| 3. Finish PDF reading | Fit modes, pan, pointer-centered zoom, rotation, seek, page count and outline. | Last page cannot overshoot. A tall page pans before turning. Seeking quickly never paints a stale page. |
| 4. Finish EPUB reading | Layout and typography, contents, chapter crossing, book-wide seek and stable passage anchors. | Resize and change type size mid-paragraph, cross chapters in both directions, and seek near an illustration; position remains intelligible and recoverable. |
| 5. Persist and polish | Resume records, independent overlays, keyboard access, platform window controls and reduced motion. | Relaunch restores the passage. Revealing either bar leaves the page rectangle and top visible text unchanged. Complete open, seek, contents and close using only the keyboard. |
| 6. Release verification | Package local assets and verify offline builds, bounded rendering, failure handling and icon rendering. | Test long books, large scans, missing fonts, damaged containers, encrypted files and replaced documents. Verify document content cannot invoke desktop commands or fetch remote assets. |

## Miru parity check

At stage 2, compare Yomu side by side with Miru on the same desktop: open a file through the native picker, drag the titlebar, toggle fullscreen, and move the pointer from the bottom edge onto the seekbar. Check the titlebar placement, hit targets and overlay behavior before adding document-specific actions. At stages 3 and 4, run rapid seeking with a large PDF and repeated resizing with an illustrated EPUB. Verify that worker results never move the reader back to an older request.

## Acceptance walkthrough

Open a PDF from the empty window, zoom into a tall page, read to its bottom and turn once. Reveal only the bottom bar; the page stays put. Open an EPUB by dropping it over the PDF, jump to a chapter, enlarge the text and close. Reopen the same book under a different filename: the same passage should be visible. Finally drop a damaged file; the working book and reading position should survive.

After the two adapters pass this walkthrough, add UTF-8 TXT via the reflowable layout, using a source-text offset for resume. Update the empty-state hint and supported-file filters only when the adapter ships.
