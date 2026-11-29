use super::{
    Fragment, Request, Result, Target, TextBox, View,
    epub::{BlockContent, Chapter, Style},
    illustration::{self, Resource},
};
use crate::config::Location;
use cosmic_text::{Attrs, Buffer, FontSystem, Metrics, Shaping, SwashCache, Weight};
use egui::{Color32, ColorImage, Rect, pos2, vec2};
use std::{collections::VecDeque, sync::Arc};

pub const SCROLL_BUFFER: f32 = 256.0;

struct BlockLayout {
    top: f32,
    height: f32,
    bytes: usize,
    lines: Vec<(usize, f32)>,
    text: Option<Buffer>,
    aspect: f32,
    ruby: Vec<(Buffer, f32, f32)>,
}

struct Layout {
    index: usize,
    blocks: Vec<BlockLayout>,
    text: String,
    height: f32,
}

pub struct Flow {
    fonts: FontSystem,
    swash: SwashCache,
    settings: Option<LayoutSettings>,
    layouts: VecDeque<Arc<Layout>>,
    illustrations: VecDeque<CachedImage>,
}

struct CachedImage {
    key: (usize, usize),
    pixels: u32,
    image: Option<Arc<ColorImage>>,
}

#[derive(Clone, Copy, PartialEq)]
struct LayoutSettings {
    width: f32,
    density: f32,
    font: f32,
}

impl LayoutSettings {
    fn gap(self) -> f32 {
        (self.font * 0.75).max(12.0)
    }
}

impl Flow {
    pub fn new() -> Self {
        let fonts = FontSystem::new_with_locale_and_db_and_fallback(
            "ja-JP".into(),
            crate::fonts::database().as_ref().clone(),
            crate::fonts::ReaderFallback,
        );
        Self {
            fonts,
            swash: SwashCache::new(),
            settings: None,
            layouts: VecDeque::new(),
            illustrations: VecDeque::new(),
        }
    }

    fn measure(
        &mut self,
        chapters: &[Chapter],
        index: usize,
        resource: &Resource<'_>,
    ) -> Arc<Layout> {
        let layout =
            if let Some(cached) = self.layouts.iter().position(|layout| layout.index == index) {
                self.layouts.remove(cached).unwrap()
            } else {
                Arc::new(layout(
                    &chapters[index],
                    index,
                    self.settings.unwrap(),
                    &mut self.fonts,
                    resource,
                ))
            };
        self.layouts.push_back(Arc::clone(&layout));
        if self.layouts.len() > 8 {
            self.layouts.pop_front();
        }
        layout
    }

    pub fn render(
        &mut self,
        chapters: &[Chapter],
        mut index: usize,
        request: &Request,
        resource: impl Fn(&str, bool) -> Result<Vec<u8>> + Sync,
    ) -> Result<View> {
        let density = request.density.clamp(0.5, 3.0).min(
            4096.0
                / request
                    .size
                    .x
                    .max(request.size.y + SCROLL_BUFFER * 2.0)
                    .max(1.0),
        );
        let inset = (request.size.x * 0.075).clamp(12.0, 56.0);
        let width = (request.size.x - inset * 2.0)
            .max(40.0)
            .min(request.font * 33.0);
        let settings = LayoutSettings {
            width,
            density,
            font: request.font,
        };
        if self.settings != Some(settings) {
            self.swash = SwashCache::new();
            self.layouts.clear();
            self.settings = Some(settings);
        }
        let gap = settings.gap();
        let padding = 35.0_f32.min(request.size.y / 8.0);
        let visible = (request.size.y - padding * 2.0).max(1.0);
        let mut active = self.measure(chapters, index, &resource);
        let mut scroll = match &request.target {
            Target::Start => 0.0,
            Target::End if index + 1 < chapters.len() => (active.height + gap - visible).max(0.0),
            Target::End => (active.height - visible).max(0.0),
            Target::Scroll(value) => *value,
            Target::Stop(stop) => top_at_stop(&chapters[index], &active, *stop),
            Target::Restore(Location::Epub { node, offset, .. }) => top_at_stop(
                &chapters[index],
                &active,
                restore_stop(&chapters[index], node, *offset),
            ),
            Target::Restore(_) => 0.0,
        };
        // Rebase the continuous scroll coordinate to the spine item crossing the viewport top.
        let mut origin = 0.0;
        while scroll < 0.0 && index > 0 {
            index -= 1;
            active = self.measure(chapters, index, &resource);
            let distance = active.height + gap;
            scroll += distance;
            origin -= distance;
        }
        while index + 1 < chapters.len() && scroll >= active.height + gap {
            let distance = active.height + gap;
            index += 1;
            scroll -= distance;
            origin += distance;
            active = self.measure(chapters, index, &resource);
        }
        let max_scroll = if index + 1 < chapters.len() {
            active.height + gap
        } else {
            (active.height - visible).max(0.0)
        };
        let scroll = scroll.clamp(0.0, max_scroll);
        let first = active
            .blocks
            .partition_point(|block| block.top + block.height <= scroll);
        let (stop, location) = location(&chapters[index], &active, first, scroll);

        let mut raster_top = scroll - SCROLL_BUFFER;
        let mut raster_bottom = scroll + visible + SCROLL_BUFFER;
        let mut scroll_limits = [None, None];
        let mut sections = VecDeque::from([(0.0, Arc::clone(&active))]);
        let mut top = 0.0;
        let mut previous = index;
        while top > raster_top && previous > 0 {
            previous -= 1;
            let chapter = self.measure(chapters, previous, &resource);
            top -= chapter.height + gap;
            sections.push_front((top, chapter));
        }
        if previous == 0 {
            raster_top = raster_top.max(top);
            scroll_limits[0] = Some(top);
        }
        let mut bottom = active.height;
        let mut following = index;
        while bottom < raster_bottom && following + 1 < chapters.len() {
            following += 1;
            let chapter = self.measure(chapters, following, &resource);
            let start = bottom + gap;
            bottom = start + chapter.height;
            sections.push_back((start, chapter));
        }
        if following + 1 == chapters.len() {
            let (start, _) = sections.back().unwrap();
            let end = (*start).max(bottom - visible);
            scroll_limits[1] = Some(end);
            raster_bottom = raster_bottom.min(end + visible);
        }
        let raster_offset = raster_top - scroll + padding;
        let left = (request.size.x - width) * 0.5;
        let (background, foreground) = request.theme.colors();
        let color = cosmic_text::Color::rgb(foreground.r(), foreground.g(), foreground.b());
        let mut fragments = Vec::new();
        let mut boxes = Vec::new();
        let mut text = String::new();
        let dimensions = [
            (width * density).ceil() as usize,
            ((raster_bottom - raster_top) * density).ceil().max(1.0) as usize,
        ];
        let mut pixels = ColorImage::filled(dimensions, background);
        // Bound the glyph cache even during repeated scrolling through long chapters.
        if self.swash.image_cache.len() > 4096 {
            self.swash.image_cache.clear();
        }
        for (section_top, layout) in sections {
            let text_start = text.len();
            text.push_str(&layout.text);
            let first = layout
                .blocks
                .partition_point(|block| section_top + block.top + block.height <= raster_top);
            for (block_index, block) in layout.blocks.iter().enumerate().skip(first) {
                let block_top = section_top + block.top;
                if block_top >= raster_bottom {
                    break;
                }
                let top = block_top - raster_top;
                if let Some(buffer) = &block.text {
                    let min_y = raster_top - block_top;
                    let max_y = raster_bottom - block_top;
                    for run in buffer
                        .layout_runs()
                        .skip_while(|run| (run.line_top + run.line_height) / density < min_y)
                        .take_while(|run| run.line_top / density <= max_y)
                    {
                        paint_run(
                            &run,
                            0.0,
                            top * density,
                            color,
                            &mut self.fonts,
                            &mut self.swash,
                            &mut pixels,
                        );
                        text_boxes(
                            &mut boxes,
                            &run,
                            pos2(left, top + raster_offset),
                            density,
                            text_start + block.bytes,
                        );
                    }
                    for (annotation, x, baseline) in &block.ruby {
                        let y = top * density + baseline;
                        if y < -100.0 || y > dimensions[1] as f32 {
                            continue;
                        }
                        for run in annotation.layout_runs() {
                            paint_run(
                                &run,
                                *x,
                                y,
                                color,
                                &mut self.fonts,
                                &mut self.swash,
                                &mut pixels,
                            );
                        }
                    }
                } else if let BlockContent::Image { sources, alt, .. } =
                    &chapters[layout.index].blocks[block_index].content
                {
                    let image_width = if block.aspect > 0.0 {
                        width.min(width * block.aspect)
                    } else {
                        width
                    };
                    let bounds = Rect::from_min_size(
                        pos2((request.size.x - image_width) / 2.0, top + raster_offset),
                        vec2(image_width, block.height),
                    );
                    let key = (layout.index, block_index);
                    let pixels_wanted = (bounds.size().max_elem() * request.density)
                        .ceil()
                        .clamp(1.0, 2048.0) as u32;
                    let pixels_wanted = pixels_wanted.div_ceil(128) * 128;
                    let existing = self.illustrations.iter().position(|entry| entry.key == key);
                    let cached = match existing.and_then(|i| self.illustrations.remove(i)) {
                        Some(cached)
                            if cached.pixels >= pixels_wanted || cached.image.is_none() =>
                        {
                            cached
                        }
                        _ => CachedImage {
                            key,
                            pixels: pixels_wanted,
                            image: if block.aspect > 0.0 {
                                illustration::render(sources, &resource, pixels_wanted)
                                    .map(Arc::new)
                            } else {
                                None
                            },
                        },
                    };
                    if let Some(image) = &cached.image {
                        let image_size = vec2(image.size[0] as f32, image.size[1] as f32);
                        let scale = (bounds.size() / image_size).min_elem();
                        let rect = Rect::from_center_size(bounds.center(), image_size * scale);
                        fragments.push(Fragment {
                            rect,
                            image: Arc::clone(image),
                        });
                    } else {
                        let mut fallback =
                            Buffer::new_empty(Metrics::relative(request.font * density, 1.4));
                        fallback.set_size(Some(width * density), None);
                        let label = if alt.is_empty() {
                            "Illustration unavailable".into()
                        } else {
                            alt.replace(['\r', '\n'], " ")
                        };
                        fallback.set_text(
                            &label,
                            &Attrs::new().family(cosmic_text::Family::Serif),
                            Shaping::Advanced,
                            Some(cosmic_text::Align::Center),
                        );
                        fallback.shape_until_scroll(&mut self.fonts, false);
                        for run in fallback.layout_runs().take(2) {
                            paint_run(
                                &run,
                                0.0,
                                top * density,
                                color,
                                &mut self.fonts,
                                &mut self.swash,
                                &mut pixels,
                            );
                            if !alt.is_empty() {
                                text_boxes(
                                    &mut boxes,
                                    &run,
                                    pos2(left, top + raster_offset),
                                    density,
                                    text_start + block.bytes,
                                );
                            }
                        }
                    }
                    self.illustrations.push_back(cached);
                    if self.illustrations.len() > 8 {
                        self.illustrations.pop_front();
                    }
                }
            }
        }
        fragments.insert(
            0,
            Fragment {
                rect: Rect::from_min_size(
                    pos2(left, raster_offset),
                    vec2(dimensions[0] as f32, dimensions[1] as f32) / density,
                ),
                image: Arc::new(pixels),
            },
        );
        Ok(View {
            index,
            size: request.size,
            fragments,
            text,
            boxes: boxes.into(),
            scroll,
            scroll_buffer: [raster_top, (raster_bottom - visible).max(raster_top)],
            scroll_limits,
            scroll_origin: origin,
            pdf_region: None,
            pdf_previews: Vec::new(),
            stop,
            location: Some(location),
            inset: padding,
            subtitle: Some(chapters[index].title.clone()),
        })
    }
}

fn layout(
    chapter: &Chapter,
    index: usize,
    settings: LayoutSettings,
    fonts: &mut FontSystem,
    resource: &Resource<'_>,
) -> Layout {
    let LayoutSettings {
        width,
        density,
        font,
    } = settings;
    let mut blocks = Vec::with_capacity(chapter.blocks.len());
    let mut text = String::new();
    let mut height = 0.0;
    let metrics = Metrics::relative(font * density, 1.6);
    for block in &chapter.blocks {
        let bytes = text.len();
        text.push_str(block.plain_text());
        let mut lines = Vec::new();
        let mut annotations = Vec::new();
        let (block_height, buffer, aspect) = match &block.content {
            BlockContent::Text {
                text: paragraph,
                spans,
                ruby,
            } => {
                let mut buffer = Buffer::new_empty(metrics);
                buffer.set_size(Some(width * density), None);
                buffer.set_rich_text(
                    spans
                        .iter()
                        .map(|span| (&paragraph[span.bytes.clone()], attrs(span.style, metrics))),
                    &attrs(block.style, metrics),
                    Shaping::Advanced,
                    block.style.align,
                );
                buffer.shape_until_scroll(fonts, false);
                let mut bottom: f32 = 0.0;
                let mut ruby_start = 0;
                for run in buffer.layout_runs() {
                    let start = run.glyphs.iter().map(|g| g.start).min().unwrap_or(0);
                    let end = run.glyphs.iter().map(|g| g.end).max().unwrap_or(0);
                    lines.push((start, run.line_top / density));
                    bottom = bottom.max((run.line_top + run.line_height) / density);
                    while ruby
                        .get(ruby_start)
                        .is_some_and(|ruby| ruby.bytes.end <= start)
                    {
                        ruby_start += 1;
                    }
                    for annotation in ruby[ruby_start..]
                        .iter()
                        .take_while(|ruby| ruby.bytes.start < end)
                    {
                        if annotation.bytes.start < start {
                            continue;
                        }
                        let (left, right) = run
                            .glyphs
                            .iter()
                            .filter(|g| {
                                g.end > annotation.bytes.start && g.start < annotation.bytes.end
                            })
                            .fold((f32::INFINITY, 0.0_f32), |(min, max), g| {
                                (min.min(g.x), max.max(g.x + g.w))
                            });
                        if !left.is_finite() {
                            continue;
                        }
                        let mut note =
                            Buffer::new_empty(Metrics::relative(font * density * 0.48, 1.0));
                        note.set_text(
                            &annotation.label,
                            &attrs(Style::default(), metrics),
                            Shaping::Advanced,
                            None,
                        );
                        note.shape_until_scroll(fonts, false);
                        if let Some(row) = note.layout_runs().next() {
                            let x = ((left + right - row.line_w) * 0.5)
                                .clamp(0.0, (width * density - row.line_w).max(0.0));
                            let y = run.line_y - font * density * 0.84 - row.line_y;
                            annotations.push((note, x, y));
                        }
                    }
                }
                (bottom, Some(buffer), 0.0)
            }
            BlockContent::Image {
                sources, aspect, ..
            } => {
                let aspect = *aspect.get_or_init(|| illustration::aspect(sources, resource));
                lines.push((0, 0.0));
                (
                    aspect.map_or(font * 3.0, |aspect| width / aspect.max(1.0)),
                    None,
                    aspect.unwrap_or(0.0),
                )
            }
        };
        text.push_str("\n\n");
        blocks.push(BlockLayout {
            top: height,
            height: block_height,
            bytes,
            lines,
            text: buffer,
            aspect,
            ruby: annotations,
        });
        height += block_height + font * 0.75;
    }
    if !blocks.is_empty() {
        height -= font * 0.75;
    }
    Layout {
        index,
        blocks,
        text,
        height,
    }
}

fn attrs(style: Style, metrics: Metrics) -> Attrs<'static> {
    let mut attrs = Attrs::new().family(cosmic_text::Family::Serif);
    if style.bold {
        attrs = attrs.weight(Weight::BOLD);
    }
    if style.italic {
        attrs = attrs.style(cosmic_text::Style::Italic);
    }
    if style.underline {
        attrs = attrs.underline(cosmic_text::UnderlineStyle::Single);
    }
    if let Some(scale) = style.scale {
        attrs = attrs.metrics(metrics.scale(scale));
    }
    attrs
}

fn text_boxes(
    boxes: &mut Vec<TextBox>,
    run: &cosmic_text::LayoutRun<'_>,
    origin: egui::Pos2,
    density: f32,
    bytes: usize,
) {
    for glyph in run.glyphs {
        let rect = Rect::from_min_size(
            origin + vec2(glyph.x, run.line_top) / density,
            vec2(glyph.w, run.line_height) / density,
        );
        if rect.is_positive() {
            boxes.push(TextBox {
                rect,
                bytes: bytes + glyph.start..bytes + glyph.end,
                rtl: glyph.level.is_rtl(),
            });
        }
    }
}

fn paint_run(
    run: &cosmic_text::LayoutRun<'_>,
    x: f32,
    y: f32,
    color: cosmic_text::Color,
    fonts: &mut FontSystem,
    cache: &mut SwashCache,
    image: &mut ColorImage,
) {
    let [width, height] = image.size;
    let mut pixel = |x: i32, y: i32, c: cosmic_text::Color| {
        if x < 0 || y < 0 || x as usize >= width || y as usize >= height {
            return;
        }
        let i = y as usize * width + x as usize;
        let previous = image.pixels[i];
        let alpha = u16::from(c.a());
        let mix = |a, b| ((u16::from(a) * alpha + u16::from(b) * (255 - alpha) + 127) / 255) as u8;
        image.pixels[i] = Color32::from_rgb(
            mix(c.r(), previous.r()),
            mix(c.g(), previous.g()),
            mix(c.b(), previous.b()),
        );
    };
    for glyph in run.glyphs {
        let physical = glyph.physical((x, y + run.line_y), 1.0);
        cache.with_pixels(fonts, physical.cache_key, color, |dx, dy, c| {
            pixel(physical.x + dx, physical.y + dy, c)
        });
    }
    for span in run.decorations {
        let segment = &run.glyphs[span.glyph_range.clone()];
        if segment.is_empty() {
            continue;
        }
        let left = segment.iter().map(|g| g.x).fold(f32::INFINITY, f32::min);
        let right = segment
            .iter()
            .map(|g| g.x + g.w)
            .fold(f32::NEG_INFINITY, f32::max);
        for px in (x + left).round() as i32..(x + right).round() as i32 {
            pixel(px, (y + run.line_y + 2.0).round() as i32, color);
        }
    }
}

fn restore_stop(chapter: &Chapter, node: &str, offset: usize) -> usize {
    for block in &chapter.blocks {
        match &block.content {
            BlockContent::Text { spans, .. } => {
                if let Some(span) = spans.iter().find(|span| span.node == node) {
                    return block.start + span.rendered_at(offset);
                }
            }
            BlockContent::Image {
                node: image_node, ..
            } if node == image_node => return block.start,
            _ => {}
        }
    }
    0
}

fn top_at_stop(chapter: &Chapter, layout: &Layout, stop: usize) -> f32 {
    if chapter.blocks.is_empty() {
        return 0.0;
    }
    let index = chapter
        .blocks
        .partition_point(|block| block.start <= stop)
        .saturating_sub(1);
    let local = stop.saturating_sub(chapter.blocks[index].start);
    let block = &layout.blocks[index];
    let line = block
        .lines
        .partition_point(|(at, _)| *at <= local)
        .saturating_sub(1);
    block.top + block.lines.get(line).map_or(0.0, |(_, y)| *y)
}

fn location(chapter: &Chapter, layout: &Layout, first: usize, scroll: f32) -> (usize, Location) {
    let make = |node, offset| Location::Epub {
        item: chapter.id.clone(),
        node,
        offset,
    };
    let first = first.min(chapter.blocks.len().saturating_sub(1));
    let Some(block) = chapter.blocks.get(first) else {
        return (0, make(String::new(), 0));
    };
    let measured = &layout.blocks[first];
    let local = scroll - measured.top;
    let line = measured
        .lines
        .partition_point(|(_, top)| *top <= local + 0.01)
        .saturating_sub(1);
    let at = measured.lines.get(line).map_or(0, |(at, _)| *at);
    let (node, offset) = match &block.content {
        BlockContent::Text { spans, .. } => {
            let span = &spans[spans
                .partition_point(|span| span.bytes.end <= at)
                .min(spans.len() - 1)];
            (span.node.clone(), span.source_at(at))
        }
        BlockContent::Image { node, .. } => (node.clone(), 0),
    };
    (block.start + at, make(node, offset))
}
