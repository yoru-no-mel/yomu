# 読 Yomu — UI specification

## Window and identity

Use **読** alone as the app mark: a centered, optically balanced glyph on charcoal, with generous padding. Use an appropriately licensed Japanese glyph outline for exported icons so appearance does not depend on installed fonts. The empty window centers the mark, then one hint: “Drop a PDF or EPUB here, or press ⌘O to open.” Use Ctrl+O outside macOS. Make “open” clickable.

The reading surface fills the window. Independently reveal the titlebar at the top edge and the hotbar at the bottom edge. Keep each visible while its reveal zone or controls are hovered, while it holds keyboard focus, or while its menu is open. Tab reveals and focuses controls; Escape dismisses the topmost menu and returns focus to reading. Chrome overlays the viewport and never changes pagination. Center the document title, preserve a draggable area, and use platform window controls on the conventional side.

## Relationship to Miru

Use the current Miru window as the visual reference: painted action icons, a centered title, a single-row bottom pill and a seekbar beside its position label. For behaviors where Miru’s original docs/UI-SPEC.md differs from the supplied design.md, follow design.md: wheel to read, Ctrl+wheel to inspect a PDF, seek during drag, and reveal each bar from its own edge. Use egui viewport commands for window actions, including F11 fullscreen. The same overlays remain available in fullscreen.

## Reading surface

| | Fixed-page PDF | Reflowable EPUB |
| --- | --- | --- |
| Default | Fit page against charcoal; preserve original page colors. | One centered column, roughly 65 characters wide, 1.6 line height, comfortable inset. Respect emphasis, illustrations, ruby and publication reading order. |
| Bottom hotbar, in order | Zoom out/in, rotate, progress track, “12 / 284”, previous/next. | Text size down/up, progress track, “34%”, previous/next. Tooltip or accessible value adds the chapter title. |
| Context menu | Open…, contents if present, fit page / fit width / fit height / actual size, rotate. | Open…, contents, text size, reading theme and reset typography. |
| Step | Move one source page. | Move one viewport through the laid-out text, then across the chapter boundary. Chapter jumps are explicit actions in contents. |

Contents opens as a dismissible overlay with the current entry marked. A selection jumps to its destination, closes the overlay and returns focus to the passage. A PDF without an outline remains fully navigable by page. For EPUB, use spine entries if the publication supplies no contents.

## Input and feedback

* Wheel or Up/Down reads within the current page or chapter first. At the edge, require fresh, deliberate travel before crossing; a single inertial gesture must not skip several pages. Enter the next item at its beginning or the previous one at its end.
* Left/Right turn directly in publication reading order (Right advances in LTR, Left in RTL). Label buttons “Previous” and “Next” independently of their arrow artwork. Preserve text selection and native control key handling.
* On PDF, Ctrl+wheel or pinch zooms around the pointer; double-click toggles fit page / actual size outside selectable text. EPUB text-size changes retain the first visible passage.
* Clicking or dragging the seekbar requests a location immediately; latest request wins. Keep count beside track. A single PDF page has an inert track even when zoomed; a single EPUB chapter remains seekable if it contains multiple reading stops. Until an EPUB map is ready, show chapter identity and disable absolute seek.
* Dim unavailable arrows. An attempted keyboard or wheel step beyond the book shows “Beginning of book” or “End of book” briefly without moving the view. On open failure, show a specific message with an Open another file action.

## Visual and accessible states

Canvas #1c1c1c; primary text #e8e8e8; secondary labels #9a9a9a. Reserve #e05fa8 for progress and focus, #8c3b68 for selected menu backgrounds. Pair selection color with a checkmark. A 4-point track sits inside a hit area at least 22 points high. Give compact icon buttons generous targets, action labels and shortcut tooltips. Expose slider value and bounds to assistive technology. Keyboard focus must keep otherwise hidden chrome visible. Honor reduced motion. At narrow widths collapse secondary actions into the context/overflow menu before shrinking progress or turn targets.
