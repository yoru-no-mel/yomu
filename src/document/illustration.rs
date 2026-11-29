use super::{
    Result,
    epub::{ImageSource, resolve},
};
use egui::ColorImage;
use image::{DynamicImage, ImageFormat, ImageReader};
use resvg::{tiny_skia, usvg};
use std::{
    io::Cursor,
    sync::{Arc, Mutex},
};

const MAX_SVG_BYTES: usize = 2 * 1024 * 1024;
const MAX_PIXELS: u64 = 32_000_000;

pub type Resource<'a> = dyn Fn(&str, bool) -> Result<Vec<u8>> + Sync + 'a;

pub fn aspect(sources: &[ImageSource], resource: &Resource<'_>) -> Option<f32> {
    sources.iter().find_map(|source| {
        if let ImageSource::Book(path) = source {
            let header = resource(path, true).ok()?;
            if raster(&header).is_some()
                && let Ok(size) = imagesize::blob_size(&header)
                && let (Ok(width), Ok(height)) =
                    (u32::try_from(size.width), u32::try_from(size.height))
            {
                return valid_size(width, height)
                    .then(|| (width as f32 / height as f32).clamp(0.01, 100.0));
            }
        }
        let asset = asset(source, resource)?;
        let (width, height) = match &asset {
            Asset::Raster(bytes) => {
                let (w, h) = raster(bytes)?.into_dimensions().ok()?;
                if !valid_size(w, h) {
                    return None;
                }
                (w as f32, h as f32)
            }
            Asset::Svg(tree) => (tree.size().width(), tree.size().height()),
        };
        Some((width / height).clamp(0.01, 100.0))
    })
}

pub fn render(sources: &[ImageSource], resource: &Resource<'_>, pixels: u32) -> Option<ColorImage> {
    sources
        .iter()
        .find_map(|source| match asset(source, resource)? {
            Asset::Raster(bytes) => {
                let reader = raster(&bytes)?;
                if reader.format() == Some(ImageFormat::Jpeg)
                    && let Some(image) = scaled_jpeg(&bytes, pixels)
                {
                    return Some(image);
                }
                let (w, h) = reader.into_dimensions().ok()?;
                if !valid_size(w, h) {
                    return None;
                }
                let image = raster(&bytes)?.decode().ok()?;
                let image = if w.max(h) > pixels {
                    image.thumbnail(pixels, pixels)
                } else {
                    image
                }
                .into_rgba8();
                Some(ColorImage::from_rgba_unmultiplied(
                    [image.width() as usize, image.height() as usize],
                    image.as_raw(),
                ))
            }
            Asset::Svg(tree) => {
                let source = tree.size();
                let scale = pixels as f32 / source.width().max(source.height());
                let width = (source.width() * scale).round().clamp(1.0, pixels as f32) as u32;
                let height = (source.height() * scale).round().clamp(1.0, pixels as f32) as u32;
                let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
                resvg::render(
                    &tree,
                    tiny_skia::Transform::from_scale(scale, scale),
                    &mut pixmap.as_mut(),
                );
                // Tiny-skia stores premultiplied pixels; the rest of the reader accepts straight RGBA.
                let rgba: Vec<_> = pixmap
                    .pixels()
                    .iter()
                    .flat_map(|pixel| {
                        let color = pixel.demultiply();
                        [color.red(), color.green(), color.blue(), color.alpha()]
                    })
                    .collect();
                Some(ColorImage::from_rgba_unmultiplied(
                    [width as usize, height as usize],
                    &rgba,
                ))
            }
        })
}

fn scaled_jpeg(bytes: &[u8], target: u32) -> Option<ColorImage> {
    use jpeg_decoder::PixelFormat;
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    if !valid_size(width, height) || target > width.max(height) / 2 {
        return None;
    }
    if !matches!(info.pixel_format, PixelFormat::RGB24 | PixelFormat::L8) {
        return None;
    }
    let scale = (target as f32 / width.max(height) as f32).min(1.0);
    let (w, h) = decoder
        .scale(
            (width as f32 * scale).ceil() as u16,
            (height as f32 * scale).ceil() as u16,
        )
        .ok()?;
    let decoded = decoder.decode().ok()?;
    let size = [w as usize, h as usize];
    if info.pixel_format == PixelFormat::RGB24 && u32::from(w.max(h)) <= target + target / 4 {
        return Some(ColorImage::from_rgb(size, &decoded));
    }
    let (w, h) = (u32::from(w), u32::from(h));
    let image = match info.pixel_format {
        PixelFormat::RGB24 => DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, decoded)?),
        PixelFormat::L8 => DynamicImage::ImageLuma8(image::GrayImage::from_raw(w, h, decoded)?),
        _ => return None,
    };
    let image = if w.max(h) > target {
        image.thumbnail(target, target)
    } else {
        image
    }
    .into_rgb8();
    Some(ColorImage::from_rgb(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    ))
}

enum Asset {
    Raster(Vec<u8>),
    Svg(Box<usvg::Tree>),
}

fn asset(source: &ImageSource, resource: &Resource<'_>) -> Option<Asset> {
    let (bytes, base) = match source {
        ImageSource::Book(path) => (resource(path, false).ok()?, Some(path.as_str())),
        ImageSource::Embedded(url) => {
            let url = data_url::DataUrl::process(url).ok()?;
            if url.mime_type().type_ != "image" {
                return None;
            }
            (url.decode_to_vec().ok()?.0, None)
        }
        ImageSource::InlineSvg { markup, base } => {
            return svg(markup, Some(base), resource).map(|tree| Asset::Svg(Box::new(tree)));
        }
    };
    if raster(&bytes).is_some() {
        return Some(Asset::Raster(bytes));
    }
    let markup = std::str::from_utf8(&bytes).ok()?;
    svg(markup, base, resource).map(|tree| Asset::Svg(Box::new(tree)))
}

fn svg(markup: &str, base: Option<&str>, resource: &Resource<'_>) -> Option<usvg::Tree> {
    if markup.len() > MAX_SVG_BYTES {
        return None;
    }
    let allow = Mutex::new(32 * 1024 * 1024_usize);
    let resolver = usvg::ImageHrefResolver {
        resolve_data: Box::new(|_, data, _| svg_raster(data)),
        resolve_string: Box::new(|href, _| {
            let (path, _) = resolve(base?, href)?;
            let mut remaining = allow.lock().ok()?;
            if *remaining == 0 {
                return None;
            }
            let bytes = resource(&path, false).ok()?;
            *remaining = remaining.saturating_sub(bytes.len());
            svg_raster(Arc::new(bytes))
        }),
    };
    let options = usvg::Options {
        font_family: "Noto Sans JP".into(),
        fontdb: crate::fonts::database(),
        image_href_resolver: resolver,
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(markup.trim_start_matches('\u{feff}'), &options).ok()?;
    (!tree.root().children().is_empty()).then_some(tree)
}

fn svg_raster(data: Arc<Vec<u8>>) -> Option<usvg::ImageKind> {
    let reader = raster(&data)?;
    let format = reader.format()?;
    let (w, h) = reader.into_dimensions().ok()?;
    if !valid_size(w, h) {
        return None;
    }
    match format {
        ImageFormat::Png => Some(usvg::ImageKind::PNG(data)),
        ImageFormat::Jpeg => Some(usvg::ImageKind::JPEG(data)),
        ImageFormat::Gif => Some(usvg::ImageKind::GIF(data)),
        ImageFormat::WebP => Some(usvg::ImageKind::WEBP(data)),
        _ => None,
    }
}

fn valid_size(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && w.max(h) <= 16_384 && u64::from(w) * u64::from(h) <= MAX_PIXELS
}

fn raster(bytes: &[u8]) -> Option<ImageReader<Cursor<&[u8]>>> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    Some(reader)
}
