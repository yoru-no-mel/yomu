use super::Target;
use super::{Adapter, Entry, Fragment, Info, Kind, PdfPreview, Request, Result, TextBox, View};
use crate::pdf_view::Camera;
use egui::{ColorImage, Pos2, Rect, vec2};
use pdfium_render::prelude::*;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

const TILE: i32 = 768;
type TileKey = (usize, u32, i32, i32);
type PageText = (usize, String, Arc<[TextBox]>);

pub fn engine() -> Result<&'static Pdfium> {
    static ENGINE: OnceLock<Result<Pdfium>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            let mut folders = Vec::new();
            if let Some(path) = std::env::var_os("YOMU_PDFIUM_DIR") {
                folders.push(PathBuf::from(path));
            }
            if let Some(folder) = std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(PathBuf::from))
            {
                folders.push(folder.clone());
                folders.push(folder.join("../Frameworks"));
            }
            if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                folders.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/pdfium"));
            }
            let mut failure = None;
            for folder in folders {
                let path = Pdfium::pdfium_platform_library_name_at_path(&folder);
                if !path.is_file() {
                    continue;
                }
                match Pdfium::bind_to_library(&path) {
                    Ok(bindings) => return Ok(Pdfium::new(bindings)),
                    Err(error) => failure = Some(format!("{}: {error}", path.display())),
                }
            }
            Err(failure.unwrap_or_else(|| {
                "PDFium renderer is missing. Install the bundled renderer for this platform.".into()
            }))
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub struct Pdf {
    document: PdfDocument<'static>,
    pub info: Info,
    previews: VecDeque<(usize, Arc<ColorImage>)>,
    tiles: VecDeque<(TileKey, Arc<ColorImage>)>,
    text: VecDeque<PageText>,
}

impl Pdf {
    pub fn load(
        engine: &'static Pdfium,
        bytes: Vec<u8>,
        name: String,
        fingerprint: String,
    ) -> Result<Self> {
        let document = engine
            .load_pdf_from_byte_vec(bytes, None)
            .map_err(|error| match error {
                PdfiumError::PdfiumLibraryInternalError(
                    PdfiumInternalError::PasswordError | PdfiumInternalError::SecurityError,
                ) => "Encrypted PDFs are not supported.".into(),
                _ => format!("Could not read PDF: {error}"),
            })?;
        if !matches!(
            document.permissions().security_handler_revision(),
            Ok(PdfSecurityHandlerRevision::Unprotected)
        ) {
            return Err("Encrypted PDFs are not supported.".into());
        }
        let count = document.pages().len().max(0) as usize;
        if count == 0 {
            return Err("PDF contains no readable pages.".into());
        }
        let title = document
            .metadata()
            .get(PdfDocumentMetadataTagType::Title)
            .map(|tag| tag.value().trim().to_owned())
            .filter(|title| !title.is_empty())
            .unwrap_or(name);
        let mut entries = Vec::new();
        if let Some(root) = document.bookmarks().root() {
            outline(root, 0, count, &mut entries, &mut 4096);
        }
        let pages = document.pages();
        let pdf_sizes = pages
            .as_range()
            .map(|index| {
                pages
                    .page_size(index)
                    .ok()
                    .map(|rect| vec2(rect.width().value, rect.height().value))
                    .filter(|size| size.is_finite() && size.min_elem() > 0.0)
                    .unwrap_or(vec2(612.0, 792.0))
            })
            .collect();
        Ok(Self {
            document,
            info: Info {
                fingerprint,
                title,
                kind: Kind::Pdf,
                rtl: false,
                count,
                entries,
                stops: vec![],
                pdf_sizes,
            },
            previews: VecDeque::new(),
            tiles: VecDeque::new(),
            text: VecDeque::new(),
        })
    }
}

impl Adapter for Pdf {
    fn info(&self) -> Info {
        self.info.clone()
    }

    fn document_text(&self, cancelled: &AtomicBool) -> Result<String> {
        let mut text = String::new();
        let pages = self.document.pages();
        for index in pages.as_range() {
            if cancelled.load(Ordering::Relaxed) {
                break;
            }
            let page = pages.get(index).map_err(pdf_error)?;
            let page_text = page.text().map_err(pdf_error)?.all();
            if !page_text.is_empty() {
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(&page_text);
            }
        }
        Ok(text)
    }

    fn view(&mut self, request: &Request) -> Result<View> {
        let index = request.index.min(self.info.count - 1);
        let page = self.document.pages().get(index as i32).map_err(pdf_error)?;
        let size = vec2(page.width().value, page.height().value);
        if !size.is_finite() || size.min_elem() <= 0.0 {
            return Err("PDF page has an invalid size.".into());
        }
        let unit = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));

        // Render the actual visible page at display density before publishing a new page.
        let region = request.pdf_region.unwrap_or_else(|| {
            let viewport = Rect::from_min_size(Pos2::ZERO, request.size);
            let mut camera = Camera::from_presentation(request.pdf_presentation);
            if let Target::Restore(location) = &request.target {
                camera.restore(location, size, viewport);
            } else {
                camera.enter(request.target == Target::End, size, viewport);
            }
            (
                camera.region(size, viewport),
                camera.scale(size, viewport) * request.density,
            )
        });
        let image = preview(&page, size, index, &mut self.previews)?;
        let mut fragments = vec![Fragment { rect: unit, image }];
        {
            let (region, desired) = region;
            let region = region.intersect(unit);
            if region.is_positive() {
                let span = region.size() * size;
                let limit = (4096.0 / span.max_elem()).min(400_000.0 / size.max_elem());
                let desired = desired * 1.12;
                let scale = 2.0_f32.powf((desired.log2() * 4.0).ceil() / 4.0).min(limit);
                let full = size * scale;
                let width = full.x.round().max(1.0) as i32;
                let height = full.y.round().max(1.0) as i32;
                let min_x = (region.min.x * width as f32) as i32 / TILE;
                let min_y = (region.min.y * height as f32) as i32 / TILE;
                let max_x = (((region.max.x * width as f32).ceil() as i32 - 1) / TILE).max(min_x);
                let max_y = (((region.max.y * height as f32).ceil() as i32 - 1) / TILE).max(min_y);
                for row in min_y..=max_y {
                    for column in min_x..=max_x {
                        let x = column * TILE;
                        let y = row * TILE;
                        let w = TILE.min(width - x);
                        let h = TILE.min(height - y);
                        if w <= 0 || h <= 0 {
                            continue;
                        }
                        let key = (index, scale.to_bits(), column, row);
                        let image = if let Some(i) =
                            self.tiles.iter().position(|(cached, _)| *cached == key)
                        {
                            self.tiles.remove(i).unwrap().1
                        } else {
                            render(&page, [width, height], [x, y, w, h])?
                        };
                        fragments.push(Fragment {
                            rect: Rect::from_min_max(
                                egui::pos2(x as f32 / width as f32, y as f32 / height as f32),
                                egui::pos2(
                                    (x + w) as f32 / width as f32,
                                    (y + h) as f32 / height as f32,
                                ),
                            ),
                            image: image.clone(),
                        });
                        self.tiles.push_back((key, image));
                        if self.tiles.len() > 20 {
                            self.tiles.pop_front();
                        }
                    }
                }
            }
        }

        let (_, text, boxes) = page_text(&page, index, &mut self.text);
        let text = text.clone();
        let boxes = Arc::clone(boxes);
        drop(page);
        let pdf_previews = request
            .pdf_previews
            .clone()
            .filter(|&neighbor| neighbor != index && neighbor < self.info.count)
            .filter_map(|neighbor| {
                let page = self.document.pages().get(neighbor as i32).ok()?;
                let size = self.info.pdf_sizes[neighbor];
                let image = preview(&page, size, neighbor, &mut self.previews).ok()?;
                let (_, _, boxes) = page_text(&page, neighbor, &mut self.text);
                Some(PdfPreview {
                    index: neighbor,
                    image,
                    boxes: Arc::clone(boxes),
                })
            })
            .collect();
        Ok(View {
            index,
            size,
            fragments,
            text,
            boxes,
            scroll: 0.0,
            scroll_buffer: [0.0, 0.0],
            scroll_limits: [None, None],
            scroll_origin: 0.0,
            pdf_region: Some(region),
            pdf_previews,
            stop: index,
            location: None,
            inset: 0.0,
            subtitle: None,
        })
    }
    fn prefetch(&mut self, index: usize) {
        for neighbor in [
            index.checked_sub(1),
            (index + 1 < self.info.count).then_some(index + 1),
        ]
        .into_iter()
        .flatten()
        {
            if self.previews.iter().any(|(cached, _)| *cached == neighbor) {
                continue;
            }
            if let Ok(page) = self.document.pages().get(neighbor as i32) {
                let size = vec2(page.width().value, page.height().value);
                if size.is_finite() && size.min_elem() > 0.0 {
                    let _ = preview(&page, size, neighbor, &mut self.previews);
                }
            }
        }
    }
}

fn outline(
    root: PdfBookmark<'_>,
    depth: usize,
    count: usize,
    entries: &mut Vec<Entry>,
    remaining: &mut usize,
) {
    if depth > 24 {
        return;
    }
    for bookmark in root.iter_siblings() {
        if *remaining == 0 {
            return;
        }
        *remaining -= 1;
        let destination = bookmark
            .destination()
            .and_then(|d| d.page_index().ok())
            .or_else(|| {
                let action = bookmark.action()?;
                action
                    .as_local_destination_action()?
                    .destination()
                    .ok()?
                    .page_index()
                    .ok()
            });
        if let Some(index) = destination
            .and_then(|index| usize::try_from(index).ok())
            .filter(|&i| i < count)
            && let Some(label) = bookmark.title().filter(|label| !label.trim().is_empty())
        {
            entries.push(Entry {
                label,
                index,
                offset: 0,
                depth,
            });
        }
        if let Some(child) = bookmark.first_child() {
            outline(child, depth + 1, count, entries, remaining);
        }
    }
}

fn preview(
    page: &PdfPage<'_>,
    size: egui::Vec2,
    index: usize,
    cache: &mut VecDeque<(usize, Arc<ColorImage>)>,
) -> Result<Arc<ColorImage>> {
    if let Some(image) = cached_preview(index, cache) {
        return Ok(image);
    }
    let scaled = size * (1152.0 / size.max_elem());
    let w = scaled.x.round().max(1.0) as i32;
    let h = scaled.y.round().max(1.0) as i32;
    let image = render(page, [w, h], [0, 0, w, h])?;
    cache.push_back((index, image.clone()));
    if cache.len() > 8 {
        cache.pop_front();
    }
    Ok(image)
}

fn cached_preview(
    index: usize,
    cache: &mut VecDeque<(usize, Arc<ColorImage>)>,
) -> Option<Arc<ColorImage>> {
    let i = cache.iter().position(|(cached, _)| index == *cached)?;
    let entry = cache.remove(i)?;
    let image = Arc::clone(&entry.1);
    cache.push_back(entry);
    Some(image)
}

fn render(
    page: &PdfPage<'_>,
    [width, height]: [i32; 2],
    [x, y, w, h]: [i32; 4],
) -> Result<Arc<ColorImage>> {
    let config = PdfRenderConfig::new()
        .set_target_size(width, height)
        .set_origin(-x, -y)
        .set_clear_color(PdfColor::WHITE)
        .render_annotations(true)
        .render_form_data(true);
    let mut bitmap = PdfBitmap::empty(w, h, PdfBitmapFormat::BGRA).map_err(pdf_error)?;
    page.render_into_bitmap_with_config(&mut bitmap, &config)
        .map_err(pdf_error)?;
    Ok(Arc::new(ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        &bitmap.as_rgba_bytes(),
    )))
}

fn extract(page: &PdfPage<'_>) -> (String, Vec<TextBox>) {
    let mut text = String::new();
    let mut boxes = Vec::new();
    let Ok(page_text) = page.text() else {
        return (text, boxes);
    };
    let config = PdfRenderConfig::new().set_target_size(16384, 16384);
    for character in page_text.chars().iter().take(100_000) {
        let Some(c) = character.unicode_char().filter(|&c| c != '\0') else {
            continue;
        };
        let start = text.len();
        text.push(c);
        let Ok(bounds) = character.loose_bounds() else {
            continue;
        };
        let a = page.points_to_pixels(bounds.left(), bounds.top(), &config);
        let b = page.points_to_pixels(bounds.right(), bounds.bottom(), &config);
        if let (Ok((x0, y0)), Ok((x1, y1))) = (a, b) {
            let rect = Rect::from_two_pos(
                egui::pos2(x0 as f32 / 16384.0, y0 as f32 / 16384.0),
                egui::pos2(x1 as f32 / 16384.0, y1 as f32 / 16384.0),
            );
            if rect.is_positive() {
                boxes.push(TextBox {
                    rect,
                    bytes: start..text.len(),
                    rtl: false,
                });
            }
        }
    }
    (text, boxes)
}

fn page_text<'a>(
    page: &PdfPage<'_>,
    index: usize,
    cache: &'a mut VecDeque<PageText>,
) -> &'a PageText {
    let entry = if let Some(i) = cache.iter().position(|(cached, _, _)| *cached == index) {
        cache.remove(i).unwrap()
    } else {
        let (text, boxes) = extract(page);
        (index, text, boxes.into())
    };
    cache.push_back(entry);
    if cache.len() > 8 {
        cache.pop_front();
    }
    cache.back().unwrap()
}

fn pdf_error(error: PdfiumError) -> String {
    format!("Could not render PDF page: {error}")
}
