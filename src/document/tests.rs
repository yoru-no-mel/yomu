use super::*;
use egui::{pos2, vec2};
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn request(index: usize, target: Target) -> Request {
    Request {
        index,
        target,
        size: vec2(920.0, 670.0),
        density: 1.0,
        font: 20.0,
        theme: ReadingTheme::Dark,
        pdf_region: None,
        pdf_presentation: Default::default(),
        pdf_previews: 0..0,
    }
}

fn sample(extension: &str) -> PathBuf {
    std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("test_file"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == extension))
        .unwrap()
}

fn receive(worker: &Worker) -> Event {
    worker
        .output
        .recv_timeout(Duration::from_secs(45))
        .expect("document worker timed out")
}

fn ready(worker: &Worker) -> (Info, View) {
    match receive(worker) {
        Event::Ready(info, view) => (info, view),
        Event::Failed(error) => panic!("{error}"),
        Event::View(..) | Event::Copied(..) => panic!("worker responded before opening"),
    }
}

fn seek(worker: &Worker, id: u64, request: Request) -> View {
    worker.input.send(Job::View(id, request)).unwrap();
    loop {
        match receive(worker) {
            Event::View(generation, result) if generation == id => return result.unwrap(),
            Event::View(..) => continue,
            Event::Failed(error) => panic!("{error}"),
            Event::Ready(..) => panic!("worker opened twice"),
            Event::Copied(..) => panic!("unexpected clipboard response"),
        }
    }
}

fn start(path: PathBuf) -> Worker {
    open(
        path,
        request(0, Target::Start),
        BTreeMap::new(),
        egui::Context::default(),
    )
}

#[test]
#[ignore = "uses the user-provided PDF and EPUB in test_file/"]
fn supplied_books() {
    let mut first = request(0, Target::Start);
    first.density = 2.0;
    let pdf = open(
        sample("pdf"),
        first,
        BTreeMap::new(),
        egui::Context::default(),
    );
    let (info, cover) = ready(&pdf);
    assert!(info.kind == Kind::Pdf && info.count > 1);
    assert!(
        cover.fragments.len() > 1,
        "the first view must include sharp tiles"
    );
    let tile = &cover.fragments[1];
    let displayed_pixels = cover.size.x * cover.pdf_region.unwrap().1;
    assert!(tile.image.size[0] as f32 / tile.rect.width() >= displayed_pixels * 1.09);
    assert!(
        cover.fragments[0]
            .image
            .pixels
            .iter()
            .any(|&p| p != egui::Color32::WHITE)
    );

    let mut text_page = None;
    for index in 1..info.count.min(12) {
        let page = seek(&pdf, index as u64, request(index, Target::Start));
        if !page.boxes.is_empty() && page.text.chars().count() > 80 {
            assert!(page.boxes.iter().any(|cell| {
                cell.rect
                    .intersects(Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)))
            }));
            text_page = Some(index);
            break;
        }
    }
    let text_page = text_page.expect("expected an early page with selectable text");
    let mut zoom = request(text_page, Target::Start);
    zoom.pdf_region = Some((Rect::from_min_max(pos2(0.22, 0.31), pos2(0.78, 0.65)), 2.25));
    let tiles = seek(&pdf, 20, zoom);
    assert!(tiles.fragments.len() > 1);
    assert!(
        tiles.fragments[1..]
            .iter()
            .all(|tile| tile.image.size[0] <= 768 && tile.image.size[1] <= 768)
    );
    assert!(
        tiles.fragments[1..]
            .iter()
            .flat_map(|tile| &tile.image.pixels)
            .any(|p| p.r() < 230)
    );
    assert!(
        tiles.fragments[1..]
            .iter()
            .flat_map(|tile| &tile.image.pixels)
            .all(|p| p.a() == 255)
    );
    for n in 0..8 {
        pdf.input
            .send(Job::View(
                100 + n,
                request(usize::try_from(n).unwrap(), Target::Start),
            ))
            .unwrap();
    }
    let last = seek(&pdf, 108, request(info.count - 1, Target::Start));
    assert_eq!(last.index, info.count - 1);

    let mut adjacent = request(text_page - 1, Target::Start);
    adjacent.pdf_previews = text_page..text_page + 1;
    let adjacent = seek(&pdf, 109, adjacent);
    assert_eq!(adjacent.pdf_previews[0].boxes.len(), tiles.boxes.len());
    pdf.input.send(Job::CopyDocument).unwrap();
    let Event::Copied(Ok(text)) = receive(&pdf) else {
        panic!("expected extracted PDF text");
    };
    assert!(text.len() > tiles.text.len());

    let path = sample("epub");
    let epub = start(path.clone());
    let (info, cover) = ready(&epub);
    assert!(info.kind == Kind::Epub && info.count > 1);
    assert!(cover.fragments.len() > 1, "cover illustration missing");
    assert!(cover.fragments[1].image.size.iter().copied().max().unwrap() <= 1024);
    let panned = seek(&epub, 190, request(0, Target::Scroll(20.0)));
    assert!(Arc::ptr_eq(
        &cover.fragments[1].image,
        &panned.fragments[1].image
    ));
    assert!(!info.entries.is_empty());
    let first = info
        .entries
        .iter()
        .find(|entry| entry.index > 1 && entry.index + 1 < info.count)
        .unwrap();
    let mut cursor = 200;
    let mut chapter = seek(
        &epub,
        cursor,
        request(first.index, Target::Stop(first.offset)),
    );
    while chapter.boxes.len() < 100 || chapter.scroll_limits[1].is_some_and(|edge| edge < 500.0) {
        assert!(chapter.index + 1 < info.count, "no text-heavy chapter");
        cursor += 1;
        chapter = seek(&epub, cursor, request(chapter.index + 1, Target::Start));
    }
    assert!(
        chapter.fragments[0]
            .image
            .pixels
            .iter()
            .any(|&p| p != crate::theme::CANVAS)
    );
    let scrolled = seek(&epub, 400, request(chapter.index, Target::Scroll(415.0)));
    assert!(scrolled.stop > 0);
    assert!(
        scrolled.scroll_buffer[0] < scrolled.scroll && scrolled.scroll_buffer[1] > scrolled.scroll
    );
    let saved = scrolled.location.unwrap();
    let mut reflow = request(chapter.index, Target::Restore(saved.clone()));
    reflow.size.x = 710.0;
    reflow.font = 22.0;
    let resized = seek(&epub, 401, reflow);
    assert!(!resized.boxes.is_empty());
    assert!(
        resized.stop.abs_diff(scrolled.stop) < 100,
        "reflow landed on a different passage"
    );
    let dir = tempfile::tempdir().unwrap();
    let renamed = dir.path().join("renamed.epub");
    std::fs::copy(&path, &renamed).unwrap();
    let locations = BTreeMap::from([(info.fingerprint.clone(), saved.clone())]);
    let reopened = open(
        renamed,
        request(0, Target::Start),
        locations,
        egui::Context::default(),
    );
    let (reopened_info, position) = ready(&reopened);
    assert_eq!(reopened_info.fingerprint, info.fingerprint);
    assert_eq!(position.index, chapter.index);
    assert_eq!(position.location, Some(saved));
    let damaged = dir.path().join("damaged.epub");
    std::fs::write(&damaged, b"PK\x03\x04bad").unwrap();
    assert!(matches!(receive(&start(damaged)), Event::Failed(_)));
}

use std::io::{Cursor, Write};

pub(crate) fn make_epub(chapter: &str, extra_metadata: &str, assets: &[(&str, &[u8])]) -> Vec<u8> {
    make_epub_with_chapters(&[chapter], extra_metadata, assets)
}

fn make_epub_with_chapters(
    chapters: &[&str],
    extra_metadata: &str,
    assets: &[(&str, &[u8])],
) -> Vec<u8> {
    use std::fmt::Write as _;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut manifest = String::new();
    let mut spine = String::new();
    for (index, chapter) in chapters.iter().enumerate() {
        let path = format!("text-{index}.xhtml");
        zip.start_file(&path, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(chapter.as_bytes()).unwrap();
        write!(
            manifest,
            r#"<item id="c{index}" href="{path}" media-type="application/xhtml+xml"/>"#
        )
        .unwrap();
        write!(spine, r#"<itemref idref="c{index}"/>"#).unwrap();
    }
    let opf = format!(
        r#"<package><metadata><title>Layout fixture</title>{extra_metadata}</metadata>
        <manifest>{manifest}</manifest>
        <spine page-progression-direction="rtl">{spine}</spine></package>"#
    );
    for (name, data) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
        ),
        ("book.opf", &opf),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    for (name, bytes) in assets {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn typesets_ruby_and_mixed_direction_and_rejects_unsupported_layouts() {
    let text =
        "<html><body><p><ruby>読<rt>よ</rt></ruby>む <em>Hello</em> مرحبًا שלום.</p></body></html>";
    let mut book = epub::Book::load(make_epub(text, "", &[]), "fixture".into(), "fixture".into())
        .ok()
        .unwrap();
    assert!(book.info().rtl);
    let start = Instant::now();
    let view = book.view(&request(0, Target::Start)).unwrap();
    assert!(start.elapsed() < Duration::from_secs(15));
    assert!(!view.text.contains("よ")); // Ruby is painted over the text, but not part of the copied base text.
    assert!(view.boxes.iter().any(|cell| cell.rtl));
    assert!(view.boxes.iter().any(|cell| !cell.rtl));
    let mut no_ruby = epub::Book::load(
        make_epub(&text.replace("<rt>よ</rt>", ""), "", &[]),
        "fixture".into(),
        "fixture".into(),
    )
    .ok()
    .unwrap();
    let without = no_ruby.view(&request(0, Target::Start)).unwrap();
    assert_ne!(view.fragments[0].image, without.fragments[0].image);
    let fixed = make_epub(
        text,
        r#"<meta property="rendition:layout">pre-paginated</meta>"#,
        &[],
    );
    assert!(epub::Book::load(fixed, "fixture".into(), "fixture".into()).is_err());
}

#[test]
fn opens_local_images_and_shapes_japanese_and_special_characters() {
    use cosmic_text::{Attrs, Buffer, FontSystem, Metrics, Shaping};
    use std::fmt::Write as _;
    let png = |rgba| {
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(12, 9, image::Rgba(rgba)))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    };
    let green = png([0, 216, 0, 255]);
    let red = png([238, 0, 0, 255]);
    let blue = png([0, 0, 250, 255]);
    let mut embedded = String::new();
    for byte in blue {
        write!(embedded, "%{byte:02X}").unwrap();
    }
    let markup = format!(
        r#"<html xmlns:xlink="http://www.w3.org/1999/xlink"><body>
        <p>見出し、カタカナ、ひらがな &amp; café&nbsp;&copy; &rarr; ∑ ⛨ 😀</p>
        <picture><source srcset="missing.webp 2x"/><img src="illustration.png" alt="挿絵"/></picture>
        <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40">
            <rect width="100" height="40" fill="purple"/><image xlink:href="inside.png" x="10" width="25" height="30"/>
        </svg>
        <img src="data:image/png,{embedded}" alt="Embedded"/>
        <img src="unavailable.jpg" alt="画像がありません"/>
        </body></html>"#
    );
    let mut book = epub::Book::load(
        make_epub(
            &markup,
            "",
            &[("illustration.png", &green), ("inside.png", &red)],
        ),
        "fixture".into(),
        "fixture".into(),
    )
    .unwrap();
    let mut req = request(0, Target::Start);
    req.size = vec2(280.0, 1200.0);
    let view = book.view(&req).unwrap();
    assert!(
        view.text
            .contains("見出し、カタカナ、ひらがな & café © → ∑ ⛨ 😀")
    );
    assert!(view.text.contains("画像がありません"));
    assert_eq!(view.fragments.len(), 4);
    for color in [
        egui::Color32::from_rgb(0, 216, 0),
        egui::Color32::from_rgb(238, 0, 0),
        egui::Color32::from_rgb(0, 0, 250),
    ] {
        assert!(
            view.fragments[1..]
                .iter()
                .any(|fragment| fragment.image.pixels.contains(&color))
        );
    }

    let mut fonts = FontSystem::new_with_locale_and_db_and_fallback(
        "ja-JP".into(),
        crate::fonts::database().as_ref().clone(),
        crate::fonts::ReaderFallback,
    );
    let mut buffer = Buffer::new_empty(Metrics::relative(24.0, 1.6));
    let text = "見出しカタカナひらがな「？」cafe\u{301}©→∑⛨😀";
    buffer.set_text(
        text,
        &Attrs::new().family(cosmic_text::Family::Serif),
        Shaping::Advanced,
        None,
    );
    buffer.shape_until_scroll(&mut fonts, false);
    let glyphs: Vec<_> = buffer.layout_runs().flat_map(|run| run.glyphs).collect();
    assert!(glyphs.len() >= 18);
    for glyph in glyphs {
        assert_ne!(
            glyph.glyph_id,
            0,
            "missing glyph for {:?}",
            &text[glyph.start..glyph.end]
        );
    }
}

#[test]
fn scrolls_through_an_image_only_spine_item_in_both_directions() {
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        18,
        24,
        image::Rgba([223, 3, 87, 255]),
    ))
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let chapters = [
        "<html><body><p>Text before the illustration.</p></body></html>",
        r#"<html><body><img src="illustration.png" alt="Illustration"/></body></html>"#,
        "<html><body><p>Text after the illustration.</p></body></html>",
    ];
    let mut book = epub::Book::load(
        make_epub_with_chapters(&chapters, "", &[("illustration.png", png.get_ref())]),
        "fixture".into(),
        "fixture".into(),
    )
    .unwrap();

    let mut req = request(0, Target::Start);
    req.size = vec2(380.0, 345.0);
    assert_eq!(
        book.document_text(&AtomicBool::new(false)).unwrap(),
        "Text before the illustration.\n\nIllustration\n\nText after the illustration.\n\n"
    );
    let first = book.view(&req).unwrap();
    let image = &first.fragments[1];
    assert!(image.rect.top() < req.size.y - first.inset);
    assert!(first.text.contains("Text before the illustration."));
    let section_start = image.rect.top() - first.inset;

    req.target = Target::Scroll(section_start + 65.0);
    let scrolled = book.view(&req).unwrap();
    assert_eq!(scrolled.index, 1);
    assert!((scrolled.scroll_origin - section_start).abs() < 0.01);
    assert!((scrolled.scroll - 65.0).abs() < 0.01);
    assert!(Arc::ptr_eq(&image.image, &scrolled.fragments[1].image));
    assert!(scrolled.text.contains("Text after the illustration."));

    let image_end = scrolled.fragments[1].rect.bottom() - scrolled.inset + scrolled.scroll;
    req.index = 1;
    req.target = Target::Scroll(image_end + 30.0);
    let after = book.view(&req).unwrap();
    assert_eq!(after.index, 2);
    assert!(after.text.contains("Text after the illustration."));
    req.index = 2;
    req.target = Target::Scroll(-65.0);
    let previous = book.view(&req).unwrap();
    assert_eq!(previous.index, 1);
    assert!(previous.scroll_origin < 0.0);
    assert!(Arc::ptr_eq(&image.image, &previous.fragments[1].image));
}
