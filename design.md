# Miru design principles

Miru is a desktop image viewer built around a reader turning pages. Opening a folder of scans and opening an archive should lead to the same experience: a page, a way to move through it, and a clear sense of where it sits in the sequence.

## Give the page the whole window

The canvas owns the layout. The titlebar overlays its top edge, and the hotbar floats at the bottom center. Revealing either may briefly cover part of an image, but should never resize the page or move the line someone is reading.

Each bar has its own reveal zone. A reader can move to the bottom edge to find the next-page control without bringing back the titlebar. Keep the control visible as the pointer travels from the edge onto it. The empty canvas follows the same economy: one hint explains what can be dropped and gives the shortcut for opening a file.

## Put controls where the reader needs them

| Surface | What belongs there |
| --- | --- |
| Titlebar | Window identity and window operations. Keep the title centered and the empty area available for dragging. Respect desktop conventions: traffic lights on the left on macOS, window buttons on the right elsewhere. |
| Bottom hotbar | Actions used repeatedly while reading. One row groups zoom and rotation, then the seekbar and page count, then previous and next. Keep the count beside the track it explains. |
| Image context menu | Choices that benefit from names and visible state, such as fit mode and scaling filter. Show the current choice and align shortcut keys beside their labels. |

Use painted icons for compact actions and tooltips to teach their shortcuts. A new fit option belongs beside the other fit modes in the context menu; it does not need another permanent hotbar button.

## Let scrolling follow the page

On a tall page, the wheel pans through the image first. Continued scrolling beyond the bottom advances to the next image; scrolling past the top goes back. The extra travel at the edge gives the reader room to finish the page before turning it. Up and Down offer the same reading direction from the keyboard, while Left and Right turn pages directly.

Keep inspection distinct from reading: Ctrl+wheel or a pinch zooms around the pointer, so the detail under inspection stays in place. Double-click switches between fitting the page and viewing it at actual size.

## Make position and limits visible

The seekbar represents an image index in the current playlist, including when the image itself is an animated GIF. Clicking or dragging requests a page immediately; the adjacent one-based count gives an exact position. At either end, dim the unavailable arrow and stop there. With zero or one image, keep the track in place but make it inert. For an attempted step past the last page, a brief message explains why the page stayed put.

## Spend contrast on information

The dark canvas (`#1c1c1c`) gives images a neutral surround. Controls use closely related charcoal surfaces; primary text (`#e8e8e8`) stands above secondary labels (`#9a9a9a`). Reserve pink for information the reader can act on: the seekbar fill (`#e05fa8`) shows progress and the softer pink (`#8c3b68`) marks the selected menu row. A hovered hotbar button needs only a subtle disc and a brighter icon.

Keep quiet controls easy to hit. The seekbar draws a 4-point track inside a 22-point interaction area: its visual weight stays low without requiring a precise click.

## Implementation references

The [UI specification](docs/UI-SPEC.md) records the original Honeyview-inspired design. For current behavior, consult the [window and canvas interactions](src/app.rs), [chrome components](src/chrome/), [keyboard mappings](src/input.rs), and [theme tokens](src/theme.rs).
