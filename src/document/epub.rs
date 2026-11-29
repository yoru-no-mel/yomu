use super::{Adapter, Entry, Info, Kind, Request, Result, View, flow::Flow};
use percent_encoding::percent_decode_str;
use roxmltree::{Document, Node};
use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
    ops::Range,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
use zip::ZipArchive;

type Archive = ZipArchive<Cursor<Vec<u8>>>;
const XML_LIMIT: u64 = 8 * 1024 * 1024;
const IMAGE_LIMIT: u64 = 32 * 1024 * 1024;
const BOOK_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub scale: Option<f32>,
    pub align: Option<cosmic_text::Align>,
    pub hidden: bool,
    pub vertical: bool,
}

pub struct Span {
    pub bytes: Range<usize>,
    pub node: String,
    // Contiguous runs share a source/layout offset; store only the start of each run.
    offsets: Vec<(usize, usize)>,
    pub style: Style,
}

impl Span {
    pub fn source_at(&self, byte: usize) -> usize {
        let i = self
            .offsets
            .partition_point(|(rendered, _)| *rendered <= byte)
            .saturating_sub(1);
        let (rendered, source) = self.offsets[i];
        source + byte.saturating_sub(rendered)
    }

    pub fn rendered_at(&self, source_byte: usize) -> usize {
        let i = self
            .offsets
            .partition_point(|(_, source)| *source <= source_byte)
            .saturating_sub(1);
        let (rendered, source) = self.offsets[i];
        let limit = self
            .offsets
            .get(i + 1)
            .map_or(self.bytes.end - 1, |(next, _)| *next);
        rendered
            .saturating_add(source_byte.saturating_sub(source))
            .min(limit)
    }
}

pub struct Ruby {
    pub bytes: Range<usize>,
    pub label: String,
}

pub enum ImageSource {
    Book(String),
    Embedded(String),
    InlineSvg { markup: String, base: String },
}

pub enum BlockContent {
    Text {
        text: String,
        spans: Vec<Span>,
        ruby: Vec<Ruby>,
    },
    Image {
        sources: Vec<ImageSource>,
        aspect: OnceLock<Option<f32>>,
        alt: String,
        node: String,
    },
}

pub struct Block {
    pub start: usize,
    pub style: Style,
    pub content: BlockContent,
}

impl Block {
    pub fn plain_text(&self) -> &str {
        match &self.content {
            BlockContent::Text { text, .. } => text,
            BlockContent::Image { alt, .. } => alt,
        }
    }

    pub fn stops(&self) -> usize {
        match &self.content {
            BlockContent::Text { text, .. } => text.len().max(1),
            BlockContent::Image { .. } => 1,
        }
    }
}

pub struct Chapter {
    pub id: String,
    pub title: String,
    pub blocks: Vec<Block>,
    anchors: HashMap<String, usize>,
}

pub struct Book {
    archive: Archive,
    info: Info,
    chapters: Vec<Chapter>,
    flow: Option<Flow>,
}

#[derive(Clone)]
struct ManifestItem {
    path: String,
    media: String,
    properties: String,
}

impl Book {
    #[cfg(test)]
    pub fn load(bytes: Vec<u8>, name: String, fingerprint: String) -> Result<Self> {
        Self::load_until(bytes, name, fingerprint, &AtomicBool::new(false))
    }

    pub fn load_until(
        bytes: Vec<u8>,
        name: String,
        fingerprint: String,
        cancelled: &AtomicBool,
    ) -> Result<Self> {
        let mut archive = ZipArchive::new(Cursor::new(bytes))
            .map_err(|e| format!("Damaged EPUB archive: {e}"))?;
        validate_archive(&mut archive)?;
        if read(&mut archive, "mimetype", 64)? != b"application/epub+zip" {
            return Err("This ZIP archive is not an EPUB.".into());
        }
        check_encryption(&mut archive)?;
        let container = xml(&mut archive, "META-INF/container.xml")?;
        let container = parse(&container, "EPUB container")?;
        let opf_path = container
            .descendants()
            .find(|n| tag(*n, "rootfile"))
            .and_then(|node| node.attribute("full-path"))
            .and_then(|path| resolve("", path))
            .map(|(path, _)| path)
            .ok_or("EPUB has no valid package path.")?;
        let package = xml(&mut archive, &opf_path)?;
        let package = parse(&package, "EPUB package")?;
        let root = package.root_element();
        if !tag(root, "package") {
            return Err("Invalid EPUB package.".into());
        }
        let metadata = root
            .children()
            .find(|n| tag(*n, "metadata"))
            .ok_or("EPUB package has no metadata.")?;
        if metadata.children().any(|n| {
            (n.attribute("property") == Some("rendition:layout")
                && n.text().is_some_and(|t| t.trim() == "pre-paginated"))
                || (n.attribute("name") == Some("fixed-layout")
                    && n.attribute("content") == Some("true"))
        }) {
            return Err("Fixed-layout EPUB is not supported.".into());
        }
        let title = metadata
            .children()
            .find(|n| tag(*n, "title"))
            .map(label)
            .filter(|t| !t.is_empty())
            .unwrap_or(name);
        let mut manifest = HashMap::new();
        let items = root
            .children()
            .find(|n| tag(*n, "manifest"))
            .ok_or("EPUB package has no manifest.")?;
        for node in items.children().filter(|n| tag(*n, "item")) {
            let id = node
                .attribute("id")
                .ok_or("EPUB manifest item has no ID.")?;
            let href = node
                .attribute("href")
                .ok_or("EPUB manifest item has no path.")?;
            let Some((path, _)) = resolve(&opf_path, href) else {
                continue;
            };
            let item = ManifestItem {
                path,
                media: node.attribute("media-type").unwrap_or("").into(),
                properties: node.attribute("properties").unwrap_or("").into(),
            };
            if manifest.insert(id, item).is_some() {
                return Err("EPUB has duplicate manifest IDs.".into());
            }
        }

        let spine = root
            .children()
            .find(|n| tag(*n, "spine"))
            .ok_or("EPUB package has no spine.")?;
        let rtl = spine.attribute("page-progression-direction") == Some("rtl");
        let mut chapters = Vec::new();
        let mut paths = HashMap::new();
        let mut stops = vec![0];
        let mut text_budget = BOOK_LIMIT;
        let mut styles = HashMap::new();
        let mut item_occurrences = HashMap::new();
        let mut manifest_order = items
            .children()
            .filter_map(|n| n.attribute("id"))
            .filter_map(|id| manifest.get(id));
        for reference in spine.children().filter(|n| tag(*n, "itemref")) {
            if cancelled.load(Ordering::Relaxed) {
                return Err("Opening was cancelled.".into());
            }
            let id = reference
                .attribute("idref")
                .ok_or("Invalid EPUB spine item.")?;
            if has_word(
                reference.attribute("properties"),
                "rendition:layout-pre-paginated",
            ) {
                return Err("Fixed-layout EPUB chapters are not supported.".into());
            }
            if chapters.len() >= 4096 {
                return Err("EPUB has too many spine items.".into());
            }
            let item = manifest
                .get(id)
                .ok_or_else(|| format!("Missing EPUB spine item: {id}"))?;
            let mut chapter = match item.media.as_str() {
                "application/xhtml+xml" | "text/html" => {
                    let markup = xml(&mut archive, &item.path)?;
                    text_budget = text_budget
                        .checked_sub(markup.len() as u64)
                        .ok_or("EPUB spine exceeds the text limit.")?;
                    parse_chapter(&markup, &item.path, &mut archive, &mut styles)?
                }
                "image/svg+xml" | "image/png" | "image/jpeg" | "image/gif" | "image/webp" => {
                    Chapter {
                        id: String::new(),
                        title: String::new(),
                        anchors: HashMap::new(),
                        blocks: vec![Block {
                            start: 0,
                            style: Style::default(),
                            content: BlockContent::Image {
                                sources: vec![ImageSource::Book(item.path.clone())],
                                aspect: OnceLock::new(),
                                alt: String::new(),
                                node: "image".into(),
                            },
                        }],
                    }
                }
                _ => return Err(format!("Unsupported EPUB spine media type: {}", item.media)),
            };
            let occurrence = item_occurrences.entry(id).or_insert(0);
            chapter.id = if *occurrence == 0 {
                id.to_owned()
            } else {
                format!("{id}#{}", *occurrence + 1)
            };
            *occurrence += 1;
            if chapter.title.is_empty() {
                chapter.title = format!("Chapter {}", chapters.len() + 1);
            }
            paths.entry(item.path.as_str()).or_insert(chapters.len());
            let length = chapter.blocks.last().map_or(1, |b| b.start + b.stops());
            stops.push(stops.last().unwrap() + length);
            chapters.push(chapter);
        }
        if chapters.is_empty() || chapters.iter().all(|c| c.blocks.is_empty()) {
            return Err("EPUB contains no supported text or illustrations.".into());
        }

        let navigation = manifest_order.find(|item| has_word(Some(&item.properties), "nav"));
        let ncx = spine.attribute("toc").and_then(|id| manifest.get(id));
        let mut entries = Vec::new();
        if let Some(item) = navigation {
            entries = read_contents(&mut archive, item, &paths, &chapters, false)?;
        }
        if entries.is_empty()
            && let Some(item) = ncx
        {
            entries = read_contents(&mut archive, item, &paths, &chapters, true)?;
        }
        if entries.is_empty() {
            entries.extend(chapters.iter().enumerate().map(|(index, c)| Entry {
                label: c.title.clone(),
                index,
                offset: 0,
                depth: 0,
            }));
        }
        let count = chapters.len();
        Ok(Self {
            archive,
            chapters,
            flow: None,
            info: Info {
                fingerprint,
                title,
                kind: Kind::Epub,
                rtl,
                entries,
                count,
                stops,
                pdf_sizes: Default::default(),
            },
        })
    }

    pub fn chapter_index(&self, item: &str) -> Option<usize> {
        self.chapters.iter().position(|chapter| chapter.id == item)
    }
}
impl Adapter for Book {
    fn info(&self) -> Info {
        self.info.clone()
    }

    fn document_text(&self, cancelled: &AtomicBool) -> Result<String> {
        let mut text = String::new();
        for chapter in &self.chapters {
            if cancelled.load(Ordering::Relaxed) {
                break;
            }
            for block in &chapter.blocks {
                text.push_str(block.plain_text());
                text.push_str("\n\n");
            }
        }
        Ok(text)
    }

    fn view(&mut self, request: &Request) -> Result<View> {
        let index = request.index.min(self.chapters.len() - 1);
        let flow = self.flow.get_or_insert_with(Flow::new);
        let archive = Mutex::new(&mut self.archive);
        flow.render(&self.chapters, index, request, |path, header| {
            read_resource(
                *archive
                    .lock()
                    .map_err(|_| "Could not access EPUB resources.")?,
                path,
                IMAGE_LIMIT,
                header,
            )
        })
    }
}

fn validate_archive(archive: &mut Archive) -> Result<()> {
    if archive.len() > 20_000 {
        return Err("EPUB contains too many archive entries.".into());
    }
    let mut names = HashSet::new();
    let mut expanded = 0u64;
    for i in 0..archive.len() {
        let file = archive
            .by_index_raw(i)
            .map_err(|e| format!("Invalid EPUB archive: {e}"))?;
        if file.encrypted() {
            return Err("Encrypted EPUB archives are not supported.".into());
        }
        if file.enclosed_name().is_none()
            || file.name().contains(['\\', '\0', ':'])
            || file
                .name()
                .split('/')
                .any(|part| matches!(part, "." | ".."))
            || !names.insert(file.name().to_owned())
            || file.is_symlink()
        {
            return Err("EPUB has unsafe or ambiguous archive paths.".into());
        }
        expanded = expanded.saturating_add(file.size());
    }
    if expanded > 512 * 1024 * 1024 {
        return Err("Expanded EPUB exceeds the 512 MiB limit.".into());
    }
    Ok(())
}

fn check_encryption(archive: &mut Archive) -> Result<()> {
    if !archive
        .file_names()
        .any(|name| name == "META-INF/encryption.xml")
    {
        return Ok(());
    }
    let source = xml(archive, "META-INF/encryption.xml")?;
    let document = parse(&source, "EPUB encryption information")?;
    for node in document.descendants().filter(|n| tag(*n, "EncryptedData")) {
        let algorithm = node
            .children()
            .find(|n| tag(*n, "EncryptionMethod"))
            .and_then(|n| n.attribute("Algorithm"));
        let font = node
            .descendants()
            .find(|n| tag(*n, "CipherReference"))
            .and_then(|n| n.attribute("URI"))
            .and_then(|path| resolve("", path))
            .is_some_and(|(path, _)| {
                path.rsplit('.').next().is_some_and(|ext| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "otf" | "ttf" | "woff" | "woff2"
                    )
                })
            });
        if !(font
            && matches!(
                algorithm,
                Some("http://www.idpf.org/2008/embedding" | "http://ns.adobe.com/pdf/enc#RC")
            ))
        {
            return Err("DRM-protected or encrypted EPUBs are not supported.".into());
        }
    }
    Ok(())
}

// Interpret references only inside the archive; never read the filesystem or a URL.
pub(super) fn resolve(base: &str, href: &str) -> Option<(String, String)> {
    let (href, fragment) = href.split_once('#').unwrap_or((href, ""));
    let raw = percent_decode_str(href).decode_utf8().ok()?;
    let fragment = percent_decode_str(fragment)
        .decode_utf8()
        .ok()?
        .into_owned();
    if raw.starts_with('/') || raw.contains([':', '\\', '\0', '?']) {
        return None;
    }
    if raw.is_empty() {
        return Some((base.into(), fragment));
    }
    let mut parts: Vec<_> = base
        .rsplit_once('/')
        .map_or("", |(parent, _)| parent)
        .split('/')
        .filter(|p| !p.is_empty())
        .collect();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| (parts.join("/"), fragment))
}

fn read(archive: &mut Archive, path: &str, limit: u64) -> Result<Vec<u8>> {
    read_resource(archive, path, limit, false)
}

fn read_resource(archive: &mut Archive, path: &str, limit: u64, header: bool) -> Result<Vec<u8>> {
    let file = archive
        .by_name(path)
        .map_err(|e| format!("Could not read EPUB resource {path}: {e}"))?;
    if file.size() > limit {
        return Err(format!("EPUB resource is too large: {path}"));
    }
    let amount = if header {
        file.size().min(64 * 1024)
    } else {
        limit + 1
    };
    let mut bytes = Vec::new();
    file.take(amount)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Could not decompress {path}: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("EPUB resource is too large: {path}"));
    }
    Ok(bytes)
}

fn xml(archive: &mut Archive, path: &str) -> Result<String> {
    let bytes = read(archive, path, XML_LIMIT)?;
    let invalid = || format!("EPUB markup has an unsupported or invalid text encoding: {path}");
    let source = match bytes.as_slice() {
        [0xff, 0xfe, utf16 @ ..] => decode_utf16(utf16, u16::from_le_bytes).ok_or_else(invalid)?,
        [0xfe, 0xff, utf16 @ ..] => decode_utf16(utf16, u16::from_be_bytes).ok_or_else(invalid)?,
        [b'<', 0, ..] => decode_utf16(&bytes, u16::from_le_bytes).ok_or_else(invalid)?,
        [0, b'<', ..] => decode_utf16(&bytes, u16::from_be_bytes).ok_or_else(invalid)?,
        _ => String::from_utf8(bytes).map_err(|_| invalid())?,
    };
    match xhtml_entities(&source) {
        std::borrow::Cow::Borrowed(_) => Ok(source),
        std::borrow::Cow::Owned(decoded) => Ok(decoded),
    }
}

fn decode_utf16(bytes: &[u8], endian: fn([u8; 2]) -> u16) -> Option<String> {
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    char::decode_utf16(pairs.iter().copied().map(endian))
        .collect::<std::result::Result<String, _>>()
        .ok()
}

// Convert named XHTML entities to XML numeric references, keeping XML escapes and
// literal CDATA intact. No DTD or externally defined entities are used.
fn xhtml_entities(source: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    use std::fmt::Write;
    let mut result = None;
    let mut copied = 0;
    let mut rest = source;
    while let Some(index) = rest.find(['<', '&']) {
        let tail = &rest[index..];
        if let Some(end) = if tail.starts_with("<![CDATA[") {
            Some("]]>")
        } else if tail.starts_with("<!--") {
            Some("-->")
        } else {
            None
        } {
            let Some(end_index) = tail.find(end) else {
                break;
            };
            rest = &tail[end_index + end.len()..];
            continue;
        }
        rest = &tail[1..];
        if !tail.starts_with('&') {
            continue;
        }
        let name_len = rest
            .bytes()
            .take(64)
            .take_while(u8::is_ascii_alphanumeric)
            .count();
        if name_len == 0
            || rest.as_bytes().get(name_len) != Some(&b';')
            || matches!(&rest[..name_len], "amp" | "lt" | "gt" | "apos" | "quot")
        {
            continue;
        }
        let entity = &tail[..name_len + 2];
        let decoded = html_escape::decode_html_entities(entity);
        if decoded == entity {
            continue;
        }
        let start = source.len() - tail.len();
        let output = result.get_or_insert_with(|| String::with_capacity(source.len()));
        output.push_str(&source[copied..start]);
        for c in decoded.chars() {
            let _ = write!(output, "&#{};", u32::from(c));
        }
        copied = start + entity.len();
        rest = &source[copied..];
    }
    match result {
        Some(mut output) => {
            output.push_str(&source[copied..]);
            Cow::Owned(output)
        }
        None => Cow::Borrowed(source),
    }
}

fn parse<'a>(source: &'a str, name: &str) -> Result<Document<'a>> {
    let options = roxmltree::ParsingOptions {
        nodes_limit: 350_000,
        ..Default::default()
    };
    // Permit common XHTML doctype declarations without enabling DTDs or entity expansion.
    let source = source.trim_start_matches('\u{feff}');
    let source = match source.find("<!DOCTYPE") {
        Some(start)
            if source[..start].trim_start().starts_with("<?xml")
                || source[..start].trim().is_empty() =>
        {
            let tail = &source[start..];
            if let Some((decl, rest)) = tail.split_once('>') {
                if decl.contains('[') {
                    return Err(format!("Unsupported DTD in {name}."));
                }
                rest
            } else {
                source
            }
        }
        _ => source,
    };
    Document::parse_with_options(source, options).map_err(|e| format!("Invalid {name}: {e}"))
}

fn tag(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name
}

fn has_word(value: Option<&str>, word: &str) -> bool {
    value.is_some_and(|value| value.split_ascii_whitespace().any(|part| part == word))
}

fn label(node: Node<'_, '_>) -> String {
    node.descendants()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn read_contents(
    archive: &mut Archive,
    item: &ManifestItem,
    paths: &HashMap<&str, usize>,
    chapters: &[Chapter],
    ncx: bool,
) -> Result<Vec<Entry>> {
    let source = xml(archive, &item.path)?;
    let document = parse(&source, "EPUB contents")?;
    let mut entries = Vec::new();
    let root = if ncx {
        document.descendants().find(|n| tag(*n, "navMap"))
    } else {
        document.descendants().find(|n| {
            tag(*n, "nav")
                && n.attributes()
                    .any(|a| a.name() == "type" && has_word(Some(a.value()), "toc"))
        })
    };
    let Some(root) = root else {
        return Ok(entries);
    };
    for node in root
        .descendants()
        .filter(|n| tag(*n, if ncx { "navPoint" } else { "a" }))
        .take(8192)
    {
        let (href, title) = if ncx {
            let href = node
                .children()
                .find(|n| tag(*n, "content"))
                .and_then(|n| n.attribute("src"));
            let title = node
                .children()
                .find(|n| tag(*n, "navLabel"))
                .map(label)
                .unwrap_or_default();
            (href, title)
        } else {
            (node.attribute("href"), label(node))
        };
        let Some((path, fragment)) = href.and_then(|href| resolve(&item.path, href)) else {
            continue;
        };
        let Some(&index) = paths.get(path.as_str()) else {
            continue;
        };
        let depth = node
            .ancestors()
            .take_while(|n| *n != root)
            .filter(|n| tag(*n, if ncx { "navPoint" } else { "li" }))
            .count()
            .saturating_sub(1);
        let offset = chapters[index].anchors.get(&fragment).copied().unwrap_or(0);
        if !title.is_empty() {
            entries.push(Entry {
                label: title,
                index,
                offset,
                depth,
            });
        }
    }
    Ok(entries)
}

struct Rule {
    selector: String,
    declarations: String,
}

fn rules(source: &str) -> Vec<Rule> {
    source
        .split('}')
        .filter_map(|rule| rule.split_once('{'))
        .flat_map(|(selectors, body)| {
            selectors
                .split(',')
                .map(move |selector| (selector.trim(), body.trim()))
        })
        .filter(|(selector, _)| {
            !selector.is_empty()
                && selector
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".#_-".contains(c))
        })
        .take(256)
        .map(|(selector, declarations)| Rule {
            selector: selector.into(),
            declarations: declarations.into(),
        })
        .collect()
}

fn matches_rule(node: Node<'_, '_>, selector: &str) -> bool {
    let prefix_len = selector.find(['.', '#']).unwrap_or(selector.len());
    if prefix_len > 0 && !tag(node, &selector[..prefix_len]) {
        return false;
    }
    let mut remainder = &selector[prefix_len..];
    while let Some(kind) = remainder.chars().next() {
        let value = &remainder[1..];
        let end = value.find(['.', '#']).unwrap_or(value.len());
        if end == 0
            || match kind {
                '.' => !has_word(node.attribute("class"), &value[..end]),
                '#' => node.attribute("id") != Some(&value[..end]),
                _ => true,
            }
        {
            return false;
        }
        remainder = &value[end..];
    }
    true
}

fn styled(mut style: Style, declarations: &str) -> Style {
    for (key, value) in declarations
        .split(';')
        .filter_map(|pair| pair.split_once(':'))
    {
        let value = value.trim().trim_end_matches("!important").trim();
        match key.trim() {
            "font-style" => style.italic = matches!(value, "italic" | "oblique"),
            "font-weight" => {
                style.bold = matches!(value, "bold" | "bolder")
                    || value.parse::<u16>().is_ok_and(|weight| weight >= 600)
            }
            "text-decoration" => style.underline = has_word(Some(value), "underline"),
            "display" if value == "none" => style.hidden = true,
            "writing-mode" | "-epub-writing-mode" | "-webkit-writing-mode" => {
                style.vertical = value.starts_with("vertical-")
                    || value.starts_with("sideways-")
                    || matches!(value, "tb" | "tb-rl");
            }
            "direction" if value == "rtl" => {
                style.align.get_or_insert(cosmic_text::Align::Right);
            }
            "direction" if value == "ltr" => {
                style.align.get_or_insert(cosmic_text::Align::Left);
            }
            "text-align" => {
                style.align = match value {
                    "center" => Some(cosmic_text::Align::Center),
                    "left" => Some(cosmic_text::Align::Left),
                    "right" => Some(cosmic_text::Align::Right),
                    "justify" => Some(cosmic_text::Align::Justified),
                    _ => style.align,
                }
            }
            "font-size" => {
                let scale = value
                    .strip_suffix("em")
                    .and_then(|n| n.parse::<f32>().ok())
                    .or_else(|| {
                        value
                            .strip_suffix('%')
                            .and_then(|n| n.parse::<f32>().ok())
                            .map(|n| n / 100.0)
                    });
                if let Some(scale) = scale.filter(|n| n.is_finite()) {
                    style.scale = Some(scale.clamp(0.7, 2.0));
                }
            }
            _ => {}
        }
    }
    style
}

fn parse_chapter(
    source: &str,
    path: &str,
    archive: &mut Archive,
    cached: &mut HashMap<String, Vec<Rule>>,
) -> Result<Chapter> {
    let document = parse(source, path)?;
    let body = document
        .descendants()
        .find(|n| tag(*n, "body"))
        .ok_or_else(|| format!("EPUB chapter has no body: {path}"))?;
    let mut title = document
        .descendants()
        .find(|n| tag(*n, "title"))
        .map(label)
        .unwrap_or_default();
    if title.is_empty() {
        title = body
            .descendants()
            .find(|n| tag(*n, "h1") || tag(*n, "h2"))
            .map(label)
            .unwrap_or_default();
    }
    let mut inline = Vec::new();
    let mut stylesheets = Vec::new();
    if let Some(head) = document.descendants().find(|n| tag(*n, "head")) {
        for node in head.children().take(256) {
            if tag(node, "style") {
                inline.extend(rules(node.text().unwrap_or("")));
            }
            if !tag(node, "link") || !has_word(node.attribute("rel"), "stylesheet") {
                continue;
            }
            let Some((css, _)) = node.attribute("href").and_then(|href| resolve(path, href)) else {
                continue;
            };
            if !cached.contains_key(&css) && cached.len() < 128 {
                let sheet = read(archive, &css, 256 * 1024)
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok());
                cached.insert(css.clone(), sheet.as_deref().map(rules).unwrap_or_default());
            }
            stylesheets.push(css);
        }
    }
    let rules = stylesheets
        .iter()
        .filter_map(|path| cached.get(path))
        .flatten()
        .chain(&inline)
        .take(256)
        .collect();
    let chapter = Chapter {
        id: String::new(),
        title,
        blocks: Vec::new(),
        anchors: HashMap::new(),
    };
    let mut writer = Writer {
        chapter,
        path,
        rules,
        text: String::new(),
        spans: Vec::new(),
        ruby: Vec::new(),
        next: 0,
        block_style: Style::default(),
        space: false,
    };
    writer.walk(body, Style::default(), "body", 0)?;
    writer.flush();
    Ok(writer.chapter)
}

fn image_sources(node: Node<'_, '_>, base: &str) -> (Vec<ImageSource>, String) {
    let mut candidates = Vec::new();
    let name = node.tag_name().name();
    let fallback = if name == "picture" {
        node.children()
            .find(|child| tag(*child, "img"))
            .unwrap_or(node)
    } else {
        node
    };
    let alt = fallback
        .attribute("alt")
        .or_else(|| node.attribute("aria-label"))
        .map(str::to_owned)
        .or_else(|| {
            node.children()
                .find(|child| tag(*child, "title"))
                .map(label)
        })
        .unwrap_or_default();
    if name == "svg" {
        let source = &node.document().input_text()[node.range()];
        if let Some(end_name) = source.find(|c: char| c.is_whitespace() || matches!(c, '/' | '>')) {
            let open = source.split_once('>').map_or(source, |(tag, _)| tag);
            let mut namespaces = String::new();
            // Inline SVG may inherit these declarations from its XHTML ancestors.
            for ns in node
                .namespaces()
                .filter(|ns| ns.uri() != "http://www.w3.org/1999/xhtml")
            {
                let attr = ns
                    .name()
                    .map_or_else(|| "xmlns".into(), |prefix| format!("xmlns:{prefix}"));
                if !open
                    .match_indices(&attr)
                    .any(|(at, _)| open[at + attr.len()..].trim_start().starts_with('='))
                {
                    namespaces.push_str(&format!(
                        r#" {attr}="{}""#,
                        html_escape::encode_double_quoted_attribute(ns.uri())
                    ));
                }
            }
            if node.tag_name().namespace().is_none() && !open.contains("xmlns") {
                namespaces.push_str(r#" xmlns="http://www.w3.org/2000/svg""#);
            }
            let markup = format!(
                "{}{}{}",
                &source[..end_name],
                namespaces,
                &source[end_name..]
            );
            candidates.push(ImageSource::InlineSvg {
                markup,
                base: base.to_owned(),
            });
        }
    }

    let mut add = |href: &str| {
        let href = href.trim();
        if href.starts_with("data:") {
            candidates.push(ImageSource::Embedded(href.into()));
        } else if let Some((path, _)) = resolve(base, href).filter(|(path, _)| path != base) {
            candidates.push(ImageSource::Book(path));
        }
    };
    if name == "picture" {
        for source in node
            .children()
            .filter(|child| tag(*child, "source"))
            .take(8)
        {
            for href in srcset(source.attribute("srcset")) {
                add(href);
            }
        }
    }
    for href in srcset(fallback.attribute("srcset")) {
        add(href);
    }
    if let Some(src) = fallback.attribute("src").or_else(|| {
        fallback
            .attributes()
            .find(|attr| attr.name() == "href")
            .map(|attr| attr.value())
    }) {
        add(src);
    }
    if name == "svg"
        && let Some(href) = node
            .descendants()
            .find(|child| tag(*child, "image"))
            .and_then(|image| {
                image
                    .attributes()
                    .find(|attr| attr.name() == "href")
                    .map(|attr| attr.value())
            })
    {
        add(href);
    }
    (candidates, alt)
}

fn srcset(value: Option<&str>) -> Vec<&str> {
    let Some(value) = value else {
        return Vec::new();
    };
    // A comma inside a data URL is part of its payload.
    if value.trim_start().starts_with("data:") {
        return value.split_ascii_whitespace().take(1).collect();
    }
    value
        .split(',')
        .take(8)
        .filter_map(|candidate| candidate.split_ascii_whitespace().next())
        .collect()
}

struct Writer<'a> {
    chapter: Chapter,
    path: &'a str,
    rules: Vec<&'a Rule>,
    text: String,
    spans: Vec<Span>,
    ruby: Vec<Ruby>,
    next: usize,
    block_style: Style,
    space: bool,
}

impl Writer<'_> {
    fn flush(&mut self) {
        self.space = false;
        if self.text.is_empty() {
            return;
        }
        let content = BlockContent::Text {
            text: std::mem::take(&mut self.text),
            spans: std::mem::take(&mut self.spans),
            ruby: std::mem::take(&mut self.ruby),
        };
        self.push(content);
    }

    fn push(&mut self, content: BlockContent) {
        let block = Block {
            start: self.next,
            style: self.block_style,
            content,
        };
        self.next += block.stops();
        self.chapter.blocks.push(block);
    }

    fn walk(
        &mut self,
        node: Node<'_, '_>,
        mut style: Style,
        path: &str,
        depth: usize,
    ) -> Result<()> {
        if depth > 96 {
            return Err("EPUB markup is nested too deeply.".into());
        }
        if node.is_text() {
            self.write_text(node.text().unwrap_or(""), path, style);
            return Ok(());
        }
        if !node.is_element() {
            return Ok(());
        }
        let name = node.tag_name().name();
        if matches!(
            name,
            "script" | "style" | "iframe" | "object" | "form" | "audio" | "video" | "rt" | "rp"
        ) || node.attribute("hidden").is_some()
        {
            return Ok(());
        }
        match name {
            "b" | "strong" => style.bold = true,
            "i" | "em" | "cite" => style.italic = true,
            "u" => style.underline = true,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                style.bold = true;
                style.scale = Some(if name == "h1" { 1.55 } else { 1.25 });
            }
            _ => {}
        }
        match node.attribute("dir") {
            Some("rtl") => {
                style.align.get_or_insert(cosmic_text::Align::Right);
            }
            Some("ltr") => {
                style.align.get_or_insert(cosmic_text::Align::Left);
            }
            _ => {}
        }
        for rule in &self.rules {
            if matches_rule(node, &rule.selector) {
                style = styled(style, &rule.declarations);
            }
        }
        if let Some(css) = node.attribute("style") {
            style = styled(style, css);
        }
        if style.hidden {
            return Ok(());
        }
        if style.vertical {
            return Err("Vertical EPUB layout is not supported.".into());
        }

        let block = matches!(
            name,
            "p" | "div"
                | "section"
                | "article"
                | "li"
                | "blockquote"
                | "pre"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "br"
                | "hr"
                | "figure"
                | "figcaption"
                | "table"
                | "tr"
        );
        let previous = self.block_style;
        if block {
            self.flush();
            self.block_style = style;
        }
        if let Some(id) = node
            .attribute("id")
            .or_else(|| (name == "a").then(|| node.attribute("name")).flatten())
        {
            self.chapter
                .anchors
                .entry(id.into())
                .or_insert(self.next + self.text.len());
        }

        if matches!(name, "img" | "image" | "picture" | "svg") {
            let (sources, alt) = image_sources(node, self.path);
            self.flush();
            self.push(BlockContent::Image {
                sources,
                aspect: OnceLock::new(),
                alt,
                node: path.into(),
            });
        } else {
            let mut ruby_start = self.text.len();
            for (i, child) in node.children().enumerate() {
                if name == "ruby" && tag(child, "rt") {
                    let label = label(child);
                    if !label.is_empty() && ruby_start < self.text.len() {
                        self.ruby.push(Ruby {
                            bytes: ruby_start..self.text.len(),
                            label,
                        });
                    }
                    ruby_start = self.text.len();
                } else {
                    self.walk(child, style, &format!("{path}/{i}"), depth + 1)?;
                }
            }
        }
        if block {
            self.flush();
            self.block_style = previous;
        }
        Ok(())
    }

    fn write_text(&mut self, text: &str, node: &str, style: Style) {
        let start = self.text.len();
        let mut offsets: Vec<(usize, usize)> = Vec::new();
        let record = |offsets: &mut Vec<(usize, usize)>, rendered: usize, source: usize| {
            if offsets
                .last()
                .is_none_or(|&(a, b)| b + (rendered - a) != source)
            {
                offsets.push((rendered, source));
            }
        };
        for (offset, c) in text.char_indices() {
            if matches!(c, ' ' | '\n' | '\r' | '\t' | '\u{c}') {
                self.space = !self.text.is_empty();
                continue;
            }
            if std::mem::take(&mut self.space) {
                record(&mut offsets, self.text.len(), offset.saturating_sub(1));
                self.text.push(' ');
            }
            record(&mut offsets, self.text.len(), offset);
            self.text.push(c);
        }
        if self.text.len() > start {
            self.spans.push(Span {
                bytes: start..self.text.len(),
                node: node.into(),
                offsets,
                style,
            });
        }
    }
}
