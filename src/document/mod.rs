mod epub;
mod flow;
mod illustration;
mod pdf;
pub use flow::SCROLL_BUFFER;

use crate::config::{Location, PdfPresentation, ReadingTheme};
use crossbeam_channel::{Receiver, Sender, unbounded};
use egui::{ColorImage, Rect, Vec2};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    ops::Range,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_FILE: u64 = 512 * 1024 * 1024;
pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pdf,
    Epub,
}

#[derive(Clone)]
pub struct Entry {
    pub label: String,
    pub index: usize,
    pub offset: usize,
    pub depth: usize,
}

#[derive(Clone)]
pub struct Info {
    pub fingerprint: String,
    pub title: String,
    pub kind: Kind,
    pub rtl: bool,
    pub entries: Vec<Entry>,
    // PDF page count or EPUB cumulative stop offsets (including the terminal offset).
    pub count: usize,
    pub stops: Vec<usize>,
    pub pdf_sizes: Arc<[Vec2]>,
}

impl Info {
    pub fn total(&self) -> usize {
        self.stops.last().copied().unwrap_or(self.count)
    }

    pub fn seek(&self, stop: usize) -> (usize, Target) {
        if self.kind == Kind::Pdf {
            return (stop.min(self.count - 1), Target::Start);
        }
        let stop = stop.min(self.total() - 1);
        let chapter = self.stops.partition_point(|&start| start <= stop) - 1;
        (chapter, Target::Stop(stop - self.stops[chapter]))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Start,
    End,
    Scroll(f32),
    Stop(usize),
    Restore(Location),
}

#[derive(Clone, PartialEq)]
pub struct Request {
    pub index: usize,
    pub target: Target,
    pub size: Vec2,
    pub density: f32,
    pub font: f32,
    pub theme: ReadingTheme,
    // Unrotated page coordinates and desired raster scale in pixels per PDF point.
    pub pdf_region: Option<(Rect, f32)>,
    pub pdf_presentation: PdfPresentation,
    pub pdf_previews: Range<usize>,
}

pub struct Fragment {
    pub rect: Rect,
    pub image: Arc<ColorImage>,
}

#[derive(Clone)]
pub struct TextBox {
    pub rect: Rect,
    pub bytes: Range<usize>,
    pub rtl: bool,
}

pub struct PdfPreview {
    pub index: usize,
    pub image: Arc<ColorImage>,
    pub boxes: Arc<[TextBox]>,
}

pub struct View {
    pub index: usize,
    pub size: Vec2,
    pub fragments: Vec<Fragment>,
    pub text: String,
    pub boxes: Arc<[TextBox]>,
    pub scroll: f32,
    pub scroll_buffer: [f32; 2],
    pub scroll_limits: [Option<f32>; 2],
    pub scroll_origin: f32,
    pub pdf_region: Option<(Rect, f32)>,
    pub pdf_previews: Vec<PdfPreview>,
    pub stop: usize,
    pub location: Option<Location>,
    pub inset: f32,
    pub subtitle: Option<String>,
}

pub enum Event {
    Ready(Info, View),
    View(u64, Result<View>),
    Copied(Result<String>),
    Failed(String),
}

pub enum Job {
    View(u64, Request),
    CopyDocument,
}

pub struct Worker {
    pub input: Sender<Job>,
    pub output: Receiver<Event>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

trait Adapter {
    fn info(&self) -> Info;
    fn view(&mut self, request: &Request) -> Result<View>;
    fn document_text(&self, cancelled: &AtomicBool) -> Result<String>;
    fn prefetch(&mut self, _index: usize) {}
}

pub fn open(
    path: PathBuf,
    mut request: Request,
    locations: BTreeMap<String, Location>,
    ctx: egui::Context,
) -> Worker {
    let (input, requests) = unbounded();
    let (events, output) = crossbeam_channel::bounded(2);
    let report = move |event| {
        let sent = events.send(event).is_ok();
        ctx.request_repaint();
        sent
    };
    let cancelled = Arc::new(AtomicBool::new(false));
    let token = Arc::clone(&cancelled);
    let spawn = std::thread::Builder::new()
        .name("yomu-document".into())
        .spawn(move || {
            let run = || {
                let name = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let metadata = path
                    .metadata()
                    .map_err(|e| format!("Could not open file: {e}"))?;
                if !metadata.is_file() {
                    return Err("Choose a regular PDF or EPUB file.".into());
                }
                if metadata.len() > MAX_FILE {
                    return Err("Document exceeds the 512 MiB file limit.".into());
                }
                let file = File::open(&path).map_err(|e| format!("Could not open file: {e}"))?;
                let mut file = file.take(MAX_FILE + 1);
                let mut bytes = Vec::new();
                let mut chunk = vec![0; 256 * 1024];
                let mut hash = Sha256::new();
                loop {
                    if token.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    let n = file
                        .read(&mut chunk)
                        .map_err(|e| format!("Could not read file: {e}"))?;
                    if n == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&chunk[..n]);
                    hash.update(&chunk[..n]);
                }
                if bytes.len() as u64 > MAX_FILE {
                    return Err("Document exceeds the 512 MiB file limit.".into());
                }
                let fingerprint = format!("{:x}", hash.finalize());
                let saved = locations.get(&fingerprint);
                if bytes.starts_with(b"PK") {
                    let adapter = epub::Book::load_until(bytes, name, fingerprint, &token)?;
                    if let Some(location @ Location::Epub { item, .. }) = saved
                        && let Some(index) = adapter.chapter_index(item)
                    {
                        request.index = index;
                        request.target = Target::Restore(location.clone());
                    }
                    serve(adapter, request, &requests, &report, &token)
                } else if bytes[..bytes.len().min(1024)]
                    .windows(5)
                    .any(|part| part == b"%PDF-")
                {
                    let adapter = pdf::Pdf::load(pdf::engine()?, bytes, name, fingerprint)?;
                    if let Some(location @ Location::Pdf { page, .. }) = saved
                        && *page < adapter.info().count
                    {
                        request.index = *page;
                        request.target = Target::Restore(location.clone());
                    }
                    serve(adapter, request, &requests, &report, &token)
                } else {
                    Err("Unsupported file. Open a PDF or a reflowable EPUB.".into())
                }
            };
            if let Err(error) = run()
                && !token.load(Ordering::Relaxed)
            {
                report(Event::Failed(error));
            }
        });
    if let Err(error) = spawn {
        let (send, output) = unbounded();
        let _ = send.send(Event::Failed(format!("Could not start reader: {error}")));
        return Worker {
            input,
            output,
            cancelled,
        };
    }
    Worker {
        input,
        output,
        cancelled,
    }
}

fn serve(
    mut adapter: impl Adapter,
    request: Request,
    requests: &Receiver<Job>,
    report: &impl Fn(Event) -> bool,
    cancelled: &AtomicBool,
) -> Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        return Ok(());
    }
    let first = adapter.view(&request)?;
    let mut current = first.index;
    if !report(Event::Ready(adapter.info(), first)) {
        return Ok(());
    }
    let mut prefetched = None;
    loop {
        let mut job = if prefetched == Some(current) {
            match requests.recv() {
                Ok(job) => job,
                Err(_) => break,
            }
        } else {
            match requests.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(job) => job,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    if cancelled.load(Ordering::Relaxed) {
                        break;
                    }
                    adapter.prefetch(current);
                    prefetched = Some(current);
                    continue;
                }
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
        };
        // Keep the newest render request, while honoring clipboard requests.
        let mut render = None;
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Ok(());
            }
            match job {
                Job::View(id, request) => render = Some((id, request)),
                Job::CopyDocument => {
                    let text = adapter.document_text(cancelled);
                    if cancelled.load(Ordering::Relaxed) || !report(Event::Copied(text)) {
                        return Ok(());
                    }
                }
            }
            match requests.try_recv() {
                Ok(newer) => job = newer,
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => return Ok(()),
            }
        }
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let Some((id, request)) = render else {
            continue;
        };
        let view = adapter.view(&request);
        if let Ok(view) = &view {
            current = view.index;
        }
        if !report(Event::View(id, view)) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
