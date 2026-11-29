use crate::{
    chrome::{self, Action},
    config::{Config, DEFAULT_FONT, Location, ReadingTheme},
    document::{self, Event, Info, Job, Kind, Request, Target, View, Worker},
    input::{self, Command, Wheel, WheelPhase},
    pdf_view::{Camera, Continuous},
    theme,
};
use egui::{
    Align2, Color32, Context, FontId, Id, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2,
    ViewportCommand, pos2, vec2,
};
use std::{
    ops::Range,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

struct Session {
    info: Info,
    window_title: String,
    worker: Worker,
    view: View,
    textures: Vec<TextureHandle>,
    generation: u64,
    wanted: Option<Request>,
    applied: Request,
    camera: Camera,
    continuous: Option<Continuous>,
    preview_textures: Vec<TextureHandle>,
    selection: Option<Selection>,
    copy_pending: bool,
    visual_scroll: f32,
    scroll_goal: Option<(f32, Instant)>,
}

enum Selection {
    Range { origin: usize, end: usize },
    Document,
}

impl Selection {
    fn range(&self, len: usize) -> Range<usize> {
        match *self {
            Self::Range { origin, end } => origin.min(end)..origin.max(end),
            Self::Document => 0..len,
        }
    }
}

impl Session {
    fn textures(ctx: &Context, view: &View, previous: Option<&Self>) -> Vec<TextureHandle> {
        view.fragments
            .iter()
            .map(|fragment| Self::texture(ctx, &fragment.image, previous))
            .collect()
    }

    fn texture(
        ctx: &Context,
        image: &Arc<egui::ColorImage>,
        previous: Option<&Self>,
    ) -> TextureHandle {
        previous
            .and_then(|session| {
                session
                    .view
                    .fragments
                    .iter()
                    .map(|fragment| &fragment.image)
                    .zip(&session.textures)
                    .chain(
                        session
                            .view
                            .pdf_previews
                            .iter()
                            .map(|preview| &preview.image)
                            .zip(&session.preview_textures),
                    )
                    .find(|(old, _)| Arc::ptr_eq(old, image))
            })
            .map(|(_, texture)| texture.clone())
            .unwrap_or_else(|| {
                ctx.load_texture("Reading surface", Arc::clone(image), TextureOptions::LINEAR)
            })
    }

    fn request(&mut self, request: Request) {
        if self.wanted.as_ref() == Some(&request)
            || (self.wanted.is_none() && self.applied == request)
        {
            return;
        }
        self.generation += 1;
        if self
            .worker
            .input
            .send(Job::View(self.generation, request.clone()))
            .is_ok()
        {
            self.wanted = Some(request);
        }
    }

    fn preview_textures(&self, ctx: &Context, view: &View) -> Vec<TextureHandle> {
        view.pdf_previews
            .iter()
            .map(|preview| Self::texture(ctx, &preview.image, Some(self)))
            .collect()
    }

    fn index(&self) -> usize {
        self.continuous
            .as_ref()
            .map_or(self.view.index, Continuous::index)
    }

    fn pdf_viewport(&self, index: usize, viewport: Rect) -> Rect {
        self.continuous
            .as_ref()
            .map_or(viewport, |layout| layout.viewport(index, viewport))
    }

    fn layout_continuous(&mut self, index: usize, point: Pos2, at: Pos2, viewport: Rect) {
        self.camera.center_vertically();
        let mut layout = Continuous::new(&self.camera, &self.info.pdf_sizes, viewport);
        layout.jump(index, false, viewport.height());
        let size = self.info.pdf_sizes[index];
        let current = self
            .camera
            .to_screen(point, size, layout.viewport(index, viewport));
        layout.shift(current.y - at.y);
        self.camera.pan(vec2(at.x - current.x, 0.0), size, viewport);
        self.continuous = Some(layout);
    }

    fn enable_continuous(&mut self, location: &Location, viewport: Rect) {
        let Location::Pdf {
            page,
            point: [x, y],
            alignment: [u, v],
            ..
        } = *location
        else {
            return;
        };
        let (point, at) = if [x, y, u, v].iter().all(|n| n.is_finite()) {
            let unit = |n: f32| n.clamp(0.0, 1.0);
            (
                pos2(unit(x), unit(y)),
                viewport.min + vec2(unit(u), unit(v)) * viewport.size(),
            )
        } else {
            (pos2(0.5, 0.5), viewport.center())
        };
        self.layout_continuous(page.min(self.info.count - 1), point, at, viewport);
    }

    fn change_pdf_camera(
        &mut self,
        viewport: Rect,
        at: Pos2,
        change: impl FnOnce(&mut Camera, Vec2, Rect),
    ) {
        if let Some(layout) = &self.continuous {
            let index = layout.index_at_y(at.y, viewport);
            let size = self.info.pdf_sizes[index];
            let point = self
                .camera
                .to_page(at, size, layout.viewport(index, viewport));
            change(&mut self.camera, size, viewport);
            self.layout_continuous(index, point, at, viewport);
        } else {
            change(&mut self.camera, self.view.size, viewport);
        }
    }

    fn has_pdf_tiles(&self, region: Rect, density: f32) -> bool {
        let mut tiles = self.view.fragments.iter().zip(&self.textures).skip(1);
        let Some((first, texture)) = tiles.next() else {
            return false;
        };
        let raster_width = texture.size()[0] as f32 / first.rect.width();
        if raster_width < self.view.size.x * density {
            return false;
        }
        let coverage = tiles.fold(first.rect, |region, (tile, _)| region.union(tile.rect));
        let page = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        coverage
            .expand(0.00001)
            .contains_rect(region.intersect(page))
    }

    fn pdf_pending(&self) -> bool {
        self.info.kind == Kind::Pdf && self.wanted.as_ref().is_some_and(|r| r.pdf_region.is_none())
    }

    fn bookmark(&self, viewport: Rect) -> Option<Location> {
        match self.info.kind {
            Kind::Pdf => {
                let index = self.index();
                Some(self.camera.bookmark(
                    index,
                    self.info.pdf_sizes[index],
                    self.pdf_viewport(index, viewport),
                    viewport,
                ))
            }
            Kind::Epub => self.view.location.clone(),
        }
    }

    fn limit(&self, direction: i8) -> bool {
        if self.info.kind == Kind::Epub {
            let bound = self.view.scroll_limits[usize::from(direction > 0)];
            return bound.is_some_and(|edge| (self.visual_scroll - edge).abs() < 0.51);
        }
        if direction < 0 {
            self.index() == 0
        } else {
            self.index() + 1 >= self.info.count
        }
    }

    fn clamp_epub_scroll(&self, target: f32) -> f32 {
        let [min, max] = self.view.scroll_limits;
        target.clamp(
            min.unwrap_or(f32::NEG_INFINITY),
            max.unwrap_or(f32::INFINITY),
        )
    }

    fn hit(&self, pos: Pos2, viewport: Rect, nearest: bool) -> Option<usize> {
        if !nearest && !viewport.shrink2(vec2(0.0, self.view.inset)).contains(pos) {
            return None;
        }
        let p = if self.info.kind == Kind::Pdf {
            self.camera.to_page(
                pos,
                self.view.size,
                self.pdf_viewport(self.view.index, viewport),
            )
        } else {
            pos - self.flow_translation(viewport)
        };
        let mut best = None;
        for cell in self.view.boxes.iter() {
            if cell.rect.contains(p) {
                let trailing = (p.x >= cell.rect.center().x) != cell.rtl;
                return Some(if trailing {
                    cell.bytes.end
                } else {
                    cell.bytes.start
                });
            }
            if nearest {
                let distance = (cell.rect.clamp(p) - p).length_sq();
                if best.is_none_or(|(current, _)| distance < current) {
                    let trailing = (p.x >= cell.rect.center().x) != cell.rtl;
                    best = Some((
                        distance,
                        if trailing {
                            cell.bytes.end
                        } else {
                            cell.bytes.start
                        },
                    ));
                }
            }
        }
        best.map(|(_, at)| at)
    }

    fn flow_translation(&self, viewport: Rect) -> Vec2 {
        viewport.min.to_vec2() + vec2(0.0, self.view.scroll - self.visual_scroll)
    }

    fn select_all(&mut self) {
        self.selection = if self.info.kind == Kind::Epub || self.continuous.is_some() {
            Some(Selection::Document)
        } else if self.view.text.is_empty() {
            None
        } else {
            Some(Selection::Range {
                origin: 0,
                end: self.view.text.len(),
            })
        };
    }

    fn clear_view_selection(&mut self) {
        if matches!(self.selection, Some(Selection::Range { .. })) {
            self.selection = None;
        }
    }

    fn copy_selection(&mut self, ctx: &Context) {
        match &self.selection {
            Some(Selection::Document) => {
                if !self.copy_pending {
                    self.copy_pending = self.worker.input.send(Job::CopyDocument).is_ok();
                }
            }
            Some(selection) => {
                if let Some(text) = self
                    .view
                    .text
                    .get(selection.range(self.view.text.len()))
                    .filter(|text| !text.is_empty())
                {
                    self.copy_pending = false;
                    ctx.copy_text(text.into());
                }
            }
            None => {}
        }
    }

    fn paint(&self, ui: &egui::Ui, viewport: Rect) {
        let painter = ui
            .painter()
            .with_clip_rect(viewport.shrink2(vec2(0.0, self.view.inset)));
        let unit = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        let highlight = Color32::from_rgba_unmultiplied(224, 95, 168, 100);
        if let Some(layout) = &self.continuous {
            for (preview, texture) in self.view.pdf_previews.iter().zip(&self.preview_textures) {
                let page_viewport = layout.viewport(preview.index, viewport);
                let size = self.info.pdf_sizes[preview.index];
                if self.camera.rect(size, page_viewport).intersects(viewport) {
                    self.camera
                        .paint(&painter, texture.id(), unit, size, page_viewport);
                    if matches!(self.selection, Some(Selection::Document)) {
                        for cell in preview.boxes.iter() {
                            let rect = self.camera.screen_rect(cell.rect, size, page_viewport);
                            painter.rect_filled(rect, 0, highlight);
                        }
                    }
                }
            }
        }
        let page_viewport = self.pdf_viewport(self.view.index, viewport);
        if self.info.kind == Kind::Pdf
            && !self
                .camera
                .rect(self.view.size, page_viewport)
                .intersects(viewport)
        {
            return;
        }
        for (fragment, texture) in self.view.fragments.iter().zip(&self.textures) {
            if self.info.kind == Kind::Pdf {
                self.camera.paint(
                    &painter,
                    texture.id(),
                    fragment.rect,
                    self.view.size,
                    page_viewport,
                );
            } else {
                painter.image(
                    texture.id(),
                    fragment.rect.translate(self.flow_translation(viewport)),
                    Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        }
        if let Some(range) = self
            .selection
            .as_ref()
            .map(|selection| selection.range(self.view.text.len()))
            .filter(|range| !range.is_empty())
        {
            for cell in self.view.boxes.iter() {
                if cell.bytes.start >= range.end || cell.bytes.end <= range.start {
                    continue;
                }
                let rect = if self.info.kind == Kind::Pdf {
                    self.camera
                        .screen_rect(cell.rect, self.view.size, page_viewport)
                } else {
                    cell.rect.translate(self.flow_translation(viewport))
                };
                painter.rect_filled(rect, 0, highlight);
            }
        }
    }
}

struct Candidate {
    worker: Worker,
    request: Request,
    name: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Overlay {
    Options,
    Contents,
}

enum ReadInput {
    Wheel { time: f64, wheel: Wheel },
    Key { repeated: bool },
}

struct Notice {
    message: String,
    until: Option<Instant>,
}

#[derive(Default)]
struct EdgeGesture {
    last: Option<f64>,
    distance: f32,
    turned: bool,
    direction: f32,
}

impl EdgeGesture {
    fn travel(&mut self, time: f64, to_edge: f32, wheel: Wheel) -> bool {
        if wheel.phase == WheelPhase::Began {
            *self = Self::default();
        }
        let distance = wheel.delta.y;
        if distance == 0.0 {
            return false;
        }
        if wheel.discrete {
            // A mouse-wheel notch is deliberate; trackpad inertia is handled as a gesture.
            *self = Self::default();
            return to_edge <= 0.01;
        }
        let direction = distance.signum();
        if (wheel.phase != WheelPhase::Unphased && self.last.is_none_or(|last| time - last > 0.19))
            || (self.direction != direction && distance.abs() >= 8.0)
            || (wheel.phase == WheelPhase::Unphased && self.turned)
        {
            self.turned = false;
            self.distance = 0.0;
        }
        self.last = Some(time);
        self.direction = direction;
        if self.turned {
            return false;
        }
        if to_edge > 0.01 || self.distance.signum() != direction {
            self.distance = 0.0;
        }
        // A single wheel event can finish panning and also push past the edge.
        self.distance += direction * (distance.abs() - to_edge).max(0.0);
        if self.distance.abs() < 52.0 {
            return false;
        }
        self.distance = 0.0;
        self.turned = wheel.phase != WheelPhase::Unphased;
        true
    }
}

pub struct App {
    session: Option<Session>,
    candidate: Option<Candidate>,
    config: Config,
    storage: Option<PathBuf>,
    dirty_at: Option<Instant>,
    save_error: bool,
    viewport: Rect,
    density: f32,
    overlay: Option<Overlay>,
    focus_overlay: bool,
    overlay_from_hotbar: bool,
    keyboard_chrome: bool,
    notice: Option<Notice>,
    startup: Option<PathBuf>,
    gesture: EdgeGesture,
    frame: chrome::frame::Frame,
}

impl App {
    pub fn new(
        ctx: &Context,
        startup: Option<PathBuf>,
        config: Config,
        storage: Option<PathBuf>,
    ) -> Self {
        theme::install(ctx);
        Self {
            session: None,
            candidate: None,
            config,
            storage,
            dirty_at: None,
            save_error: false,
            viewport: ctx.screen_rect(),
            density: ctx.pixels_per_point(),
            overlay: None,
            focus_overlay: false,
            overlay_from_hotbar: false,
            keyboard_chrome: false,
            notice: None,
            startup,
            gesture: EdgeGesture::default(),
            frame: chrome::frame::Frame::default(),
        }
    }

    fn request(&self, index: usize, target: Target) -> Request {
        Request {
            index,
            target,
            size: self.viewport.size().max(Vec2::splat(1.0)),
            density: self.density,
            font: self.config.font,
            theme: self.config.theme,
            pdf_region: None,
            pdf_previews: 0..0,
            pdf_presentation: self
                .session
                .as_ref()
                .map_or_else(Default::default, |s| s.camera.presentation()),
        }
    }

    fn open(&mut self, path: PathBuf, ctx: &Context) {
        let mut request = self.request(0, Target::Start);
        request.pdf_presentation = Default::default();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let worker = document::open(
            path,
            request.clone(),
            self.config.locations.clone(),
            ctx.clone(),
        );
        self.candidate = Some(Candidate {
            worker,
            request,
            name,
        });
        self.notice = None;
        self.close_overlay(ctx);
    }

    fn pick(&mut self, ctx: &Context) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("PDF and EPUB", &["pdf", "epub"])
            .pick_file()
        {
            self.open(path, ctx);
        }
    }

    fn events(&mut self, ctx: &Context) {
        if let Some(event) = self
            .candidate
            .as_ref()
            .and_then(|candidate| candidate.worker.output.try_recv().ok())
        {
            match event {
                Event::Ready(info, view) => {
                    self.remember();
                    let candidate = self.candidate.take().unwrap();
                    let mut camera = Camera::default();
                    if info.kind == Kind::Pdf
                        && let Some(location) = self.config.locations.get(&info.fingerprint)
                    {
                        camera.restore(location, view.size, self.viewport);
                    }
                    let textures = Session::textures(ctx, &view, None);
                    let applied = Request {
                        index: view.index,
                        target: if info.kind == Kind::Epub {
                            Target::Scroll(view.scroll)
                        } else {
                            Target::Start
                        },
                        pdf_region: view.pdf_region,
                        ..candidate.request
                    };
                    let window_title = format!("yomu - {}", candidate.name);
                    ctx.send_viewport_cmd(ViewportCommand::Title(window_title.clone()));
                    let mut session = Session {
                        window_title,
                        visual_scroll: view.scroll,
                        scroll_goal: None,
                        info,
                        view,
                        textures,
                        worker: candidate.worker,
                        camera,
                        continuous: None,
                        preview_textures: Vec::new(),
                        generation: 0,
                        wanted: None,
                        applied,
                        selection: None,
                        copy_pending: false,
                    };
                    if self.config.pdf_continuous && session.info.kind == Kind::Pdf {
                        let location = self.config.locations.get(&session.info.fingerprint)
                            .filter(|location| matches!(location, Location::Pdf { page, .. } if *page == session.view.index))
                            .cloned()
                            .or_else(|| session.bookmark(self.viewport))
                            .unwrap();
                        session.enable_continuous(&location, self.viewport);
                    }
                    self.session = Some(session);
                    self.notice = None;
                    self.gesture = EdgeGesture::default();
                }
                Event::Failed(error) => {
                    let name = self.candidate.take().unwrap().name;
                    self.error(format!("Could not open {name}: {error}"));
                }
                Event::View(_, _) | Event::Copied(_) => {}
            }
        }
        let mut settled = false;
        let mut failure = None;
        if let Some(session) = &mut self.session {
            while let Ok(event) = session.worker.output.try_recv() {
                let (id, result) = match event {
                    Event::View(id, result) => (id, result),
                    Event::Copied(result) if session.copy_pending => {
                        session.copy_pending = false;
                        match result {
                            Ok(text) if !text.is_empty() => ctx.copy_text(text),
                            Ok(_) => {}
                            Err(error) => failure = Some(error),
                        }
                        continue;
                    }
                    _ => continue,
                };
                if id != session.generation {
                    continue;
                }
                let Some(request) = session.wanted.take() else {
                    continue;
                };
                match result {
                    Ok(view) => {
                        let same = session.view.index == view.index;
                        if session.info.kind == Kind::Pdf && request.pdf_region.is_none() {
                            if let Target::Restore(location) = &request.target {
                                session.camera.restore(location, view.size, self.viewport);
                            } else {
                                session.camera.enter(
                                    request.target == Target::End,
                                    view.size,
                                    self.viewport,
                                );
                            }
                            session.clear_view_selection();
                        } else if !same || session.view.text != view.text {
                            session.clear_view_selection();
                        }
                        let previews = session.preview_textures(ctx, &view);
                        session.textures = Session::textures(ctx, &view, Some(session));
                        session.preview_textures = previews;
                        if let Some((goal, time)) = session.scroll_goal {
                            let [min, max] = view.scroll_limits;
                            let goal = (goal - view.scroll_origin).clamp(
                                min.unwrap_or(f32::NEG_INFINITY),
                                max.unwrap_or(f32::INFINITY),
                            );
                            session.scroll_goal = Some((goal, time));
                            session.visual_scroll = (session.visual_scroll - view.scroll_origin)
                                .clamp(view.scroll_buffer[0], view.scroll_buffer[1]);
                        } else {
                            session.visual_scroll = view.scroll;
                        }
                        session.applied = if session.info.kind == Kind::Epub {
                            Request {
                                index: view.index,
                                target: Target::Scroll(view.scroll),
                                ..request
                            }
                        } else if request.pdf_region.is_none() && view.pdf_region.is_some() {
                            Request {
                                target: Target::Start,
                                pdf_region: view.pdf_region,
                                ..request
                            }
                        } else {
                            request
                        };
                        session.view = view;
                        settled = true;
                    }
                    Err(error) => {
                        // Mark this raster request as attempted; the next change can retry it.
                        if request.pdf_region.is_some() {
                            session.applied = request;
                        }
                        failure = Some(error);
                    }
                }
            }
        }
        if let Some(error) = failure {
            self.error(error);
        }
        if settled {
            self.remember();
        }
    }

    fn remember(&mut self) {
        let Some(session) = &self.session else {
            return;
        };
        let Some(location) = session.bookmark(self.viewport) else {
            return;
        };
        let key = &session.info.fingerprint;
        if self.config.locations.get(key) != Some(&location) {
            self.config.locations.insert(key.clone(), location);
            self.dirty_at = Some(Instant::now());
        }
    }

    fn flush(&mut self) {
        if self.dirty_at.take().is_some()
            && let Some(path) = self.storage.as_deref()
            && let Err(error) = self.config.save(path)
        {
            eprintln!("Could not save reader state: {error}");
            self.save_error = true;
        }
    }

    fn error(&mut self, message: String) {
        self.notice = Some(Notice {
            message,
            until: None,
        });
    }

    fn boundary(&mut self, direction: i8, ctx: &Context) {
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.until.is_none())
        {
            return;
        }
        let duration = Duration::from_millis(1450);
        self.notice = Some(Notice {
            message: if direction > 0 {
                "End of book"
            } else {
                "Beginning of book"
            }
            .into(),
            until: Some(Instant::now() + duration),
        });
        ctx.request_repaint_after(duration);
    }

    fn jump(&mut self, index: usize, target: Target) {
        let request = self.request(index, target.clone());
        if let Some(session) = &mut self.session {
            session.clear_view_selection();
            session.scroll_goal = None;
            if let Some(layout) = &mut session.continuous {
                layout.jump(index, target == Target::End, self.viewport.height());
                session
                    .camera
                    .enter(false, session.info.pdf_sizes[index], self.viewport);
                session.camera.center_vertically();
            } else {
                session.request(request);
            }
        }
    }

    fn seek(&mut self, stop: usize) {
        let Some(session) = &self.session else {
            return;
        };
        let (index, target) = session.info.seek(stop);
        if index == session.index() && session.info.kind == Kind::Pdf && !session.pdf_pending() {
            return;
        }
        self.jump(index, target);
    }

    fn step(&mut self, direction: i8, ctx: &Context) {
        let Some(session) = &self.session else {
            return;
        };
        let index = if session.continuous.is_some() {
            session.index()
        } else {
            session
                .wanted
                .as_ref()
                .map_or(session.view.index, |request| request.index)
        };
        let entering = if direction < 0 {
            Target::End
        } else {
            Target::Start
        };
        if session.info.kind == Kind::Epub && index == session.view.index {
            let current = session.scroll_goal.map_or_else(
                || match session.wanted.as_ref().map(|r| &r.target) {
                    Some(Target::Scroll(scroll)) => *scroll,
                    _ => session.visual_scroll,
                },
                |(goal, _)| goal,
            );
            let target = session.clamp_epub_scroll(
                current + f32::from(direction) * (self.viewport.height() - 48.0).max(48.0),
            );
            if (current - target).abs() > 0.01 {
                self.jump(index, Target::Scroll(target));
            } else {
                self.boundary(direction, ctx);
            }
            return;
        }
        if let Some(next) = index
            .checked_add_signed(direction.into())
            .filter(|next| *next < session.info.count)
        {
            self.jump(next, entering);
        } else {
            self.boundary(direction, ctx);
        }
    }

    fn scroll_epub(&mut self, distance: f32, ctx: &Context) {
        let Some(session) = &mut self.session else {
            return;
        };
        if distance == 0.0
            || session
                .wanted
                .as_ref()
                .is_some_and(|r| !matches!(r.target, Target::Scroll(_)))
        {
            return;
        }
        let current = session
            .scroll_goal
            .map_or(session.visual_scroll, |(goal, _)| goal);
        let stride = self.viewport.height() * 3.0;
        let requested =
            (current + distance).clamp(session.view.scroll - stride, session.view.scroll + stride);
        let goal = session.clamp_epub_scroll(requested);
        let direction = if distance < 0.0 { -1 } else { 1 };
        if goal != current {
            session.scroll_goal = Some((goal, Instant::now()));
            ctx.request_repaint();
        } else if session.limit(direction) {
            self.boundary(direction, ctx);
        }
    }

    fn read(&mut self, delta: Vec2, source: ReadInput, ctx: &Context) {
        let Some(session) = &mut self.session else {
            return;
        };
        if session.info.kind == Kind::Epub {
            self.scroll_epub(delta.y, ctx);
            return;
        }
        let direction = if delta.y < 0.0 { -1 } else { 1 };
        if let Some(layout) = &mut session.continuous {
            let moved = layout.scroll(delta.y);
            session.camera.pan(
                vec2(-delta.x, 0.0),
                session.info.pdf_sizes[layout.index()],
                self.viewport,
            );
            if !moved && delta.y != 0.0 {
                self.boundary(direction, ctx);
            }
            return;
        }
        if session.pdf_pending() {
            if let ReadInput::Wheel { time, wheel } = source {
                if session.camera.is_fit(crate::pdf_view::Fit::Page)
                    && wheel.discrete
                    && wheel.delta.y != 0.0
                {
                    self.step(direction, ctx);
                } else {
                    if wheel.phase == WheelPhase::Began {
                        self.gesture = EdgeGesture::default();
                    }
                    if wheel.delta.y != 0.0 && !wheel.discrete {
                        self.gesture.last = Some(time);
                    }
                }
            }
            return;
        }
        let to_edge = session
            .camera
            .distance_to_edge(direction, session.view.size, self.viewport);
        let mut turn = delta.y != 0.0
            && to_edge <= 0.01
            && matches!(source, ReadInput::Key { repeated: false });
        if let ReadInput::Wheel { time, wheel } = source {
            turn = self.gesture.travel(time, to_edge, wheel);
            if self.gesture.turned && !turn {
                return;
            }
        }
        if turn {
            self.step(direction, ctx);
            return;
        }
        session.camera.pan(-delta, session.view.size, self.viewport);
        self.remember();
    }

    fn advance_epub_scroll(&mut self, ctx: &Context) {
        let Some(session) = &mut self.session else {
            return;
        };
        let Some((goal, input_at)) = session.scroll_goal else {
            return;
        };
        let dt = ctx
            .input(|input| input.unstable_dt)
            .clamp(1.0 / 120.0, 1.0 / 30.0);
        let visual_target =
            goal.clamp(session.view.scroll_buffer[0], session.view.scroll_buffer[1]);
        let remainder = visual_target - session.visual_scroll;
        if remainder.abs() > 0.5 {
            session.visual_scroll += remainder * (1.0 - (-28.0 * dt).exp());
            ctx.request_repaint_after(Duration::from_millis(12));
        } else {
            session.visual_scroll = visual_target;
        }

        let quiet = Duration::from_millis(55);
        if session.wanted.is_none() && (goal - session.view.scroll).abs() > 0.01 {
            if (goal - session.view.scroll).abs() > document::SCROLL_BUFFER * 0.55
                || goal != visual_target
                || input_at.elapsed() >= quiet
            {
                let request = Request {
                    target: Target::Scroll(goal),
                    ..session.applied.clone()
                };
                session.request(request);
            } else {
                ctx.request_repaint_after(quiet.saturating_sub(input_at.elapsed()));
            }
        } else if session.wanted.is_none() && (goal - session.visual_scroll).abs() < 0.01 {
            session.scroll_goal = None;
        }
    }

    fn zoom(&mut self, amount: f32, at: Pos2) {
        let Some(session) = &mut self.session else {
            return;
        };
        if session.info.kind == Kind::Pdf {
            session.change_pdf_camera(self.viewport, at, |camera, size, viewport| {
                camera.zoom(amount, at, size, viewport);
            });
            self.remember();
        }
    }

    fn reflow(&mut self) {
        let Some(session) = self.session.as_ref().filter(|s| s.info.kind == Kind::Epub) else {
            return;
        };
        let (index, target) = if let Some(wanted) = session
            .wanted
            .as_ref()
            .filter(|r| r.index != session.view.index || !matches!(r.target, Target::Scroll(_)))
        {
            (wanted.index, wanted.target.clone())
        } else {
            (
                session.view.index,
                session
                    .view
                    .location
                    .clone()
                    .map_or(Target::Start, Target::Restore),
            )
        };
        let request = self.request(index, target);
        let session = self.session.as_mut().unwrap();
        session.scroll_goal = None;
        session.request(request);
    }

    fn refresh_visible(&mut self) {
        let Some(session) = &self.session else {
            return;
        };
        let last = session.wanted.as_ref().unwrap_or(&session.applied);
        if session.info.kind == Kind::Epub {
            if last.size != self.viewport.size()
                || last.font != self.config.font
                || last.theme != self.config.theme
                || last.density != self.density
            {
                self.reflow();
            }
            return;
        }
        // Let a continuous raster request finish so scrolling cannot starve page uploads.
        if session.pdf_pending() || (session.continuous.is_some() && session.wanted.is_some()) {
            return;
        }
        let index = session.index();
        let size = session.info.pdf_sizes[index];
        let mut request = self.request(index, Target::Start);
        if let Some(layout) = &session.continuous {
            request.pdf_previews = layout.visible(self.viewport.height());
        }
        let region = session.camera.region_in(
            size,
            session.pdf_viewport(index, self.viewport),
            self.viewport,
        );
        let density = session.camera.scale(size, self.viewport) * self.density;
        if session.view.index != index
            || last.pdf_previews != request.pdf_previews
            || !session.has_pdf_tiles(region, density)
        {
            request.pdf_region = Some((region, density));
            self.session.as_mut().unwrap().request(request);
        }
    }

    fn show_overlay(&mut self, open: Overlay) {
        self.overlay = Some(open);
        self.focus_overlay = true;
    }

    fn close_overlay(&mut self, ctx: &Context) {
        self.overlay = None;
        self.focus_overlay = false;
        self.overlay_from_hotbar = false;
        self.keyboard_chrome = false;
        if let Some(id) = ctx.memory(|memory| memory.focused()) {
            ctx.memory_mut(|memory| memory.surrender_focus(id));
        }
    }

    fn toggle_continuous(&mut self, ctx: &Context) {
        let Some(session) = self.session.as_mut().filter(|s| s.info.kind == Kind::Pdf) else {
            return;
        };
        let location = session.bookmark(self.viewport).unwrap();
        let index = session.index();
        let enable = session.continuous.is_none();
        session.wanted = None;
        if enable {
            session.enable_continuous(&location, self.viewport);
        } else {
            session.continuous = None;
            if matches!(session.selection, Some(Selection::Document)) {
                session.selection = None;
            }
            session.view.pdf_previews.clear();
            session.preview_textures.clear();
            if index == session.view.index {
                session
                    .camera
                    .restore(&location, session.view.size, self.viewport);
            } else {
                self.jump(index, Target::Restore(location));
            }
        }
        self.config.pdf_continuous = enable;
        self.dirty_at = Some(Instant::now());
        self.gesture = EdgeGesture::default();
        ctx.request_repaint();
    }

    fn action(&mut self, action: Action, ctx: &Context) {
        match action {
            Action::Open => self.pick(ctx),
            Action::Contents => {
                if self
                    .session
                    .as_ref()
                    .is_some_and(|s| !s.info.entries.is_empty())
                {
                    self.show_overlay(Overlay::Contents);
                }
            }
            Action::Overflow => {
                self.show_overlay(Overlay::Options);
                self.overlay_from_hotbar = true;
            }
            Action::Step(direction) => self.step(direction, ctx),
            Action::Seek(stop) => self.seek(stop),
            Action::ToggleContinuous => self.toggle_continuous(ctx),
            Action::Zoom(direction) => {
                if self
                    .session
                    .as_ref()
                    .is_some_and(|s| s.info.kind == Kind::Epub)
                {
                    self.config.font = (self.config.font + 2.0 * direction).clamp(12.0, 48.0);
                    self.dirty_at = Some(Instant::now());
                    self.reflow();
                } else {
                    self.zoom(1.24_f32.powf(direction), self.viewport.center());
                }
            }
            Action::Rotate | Action::Fit(_) => {
                if let Some(session) = self.session.as_mut().filter(|s| s.info.kind == Kind::Pdf) {
                    session.change_pdf_camera(
                        self.viewport,
                        self.viewport.center(),
                        |camera, size, viewport| match action {
                            Action::Rotate => camera.rotate(size, viewport),
                            Action::Fit(fit) => camera.set_fit(fit, size, viewport),
                            _ => unreachable!(),
                        },
                    );
                    self.remember();
                }
            }
            Action::Theme(theme) => {
                self.config.theme = theme;
                self.dirty_at = Some(Instant::now());
                self.reflow();
            }
            Action::Reset => {
                self.config.font = DEFAULT_FONT;
                self.config.theme = ReadingTheme::Dark;
                self.dirty_at = Some(Instant::now());
                self.reflow();
            }
        }
    }

    fn surface(&mut self, ui: &mut egui::Ui, blocked: bool) {
        let viewport = self.viewport;
        let ctx = ui.ctx().clone();
        let movable = ctx.input(|input| {
            !input.viewport().maximized.unwrap_or(false)
                && !input.viewport().fullscreen.unwrap_or(false)
        });
        let response = ui.interact(
            viewport,
            Id::new("reading_surface"),
            Sense::click_and_drag(),
        );
        let Some(session) = &mut self.session else {
            if movable
                && !blocked
                && self.overlay.is_none()
                && response.drag_started_by(egui::PointerButton::Primary)
            {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            let center = viewport.center();
            let painter = ui.painter();
            painter.text(
                center - vec2(0.0, 33.0),
                Align2::CENTER_CENTER,
                "読",
                FontId::proportional(65.0),
                theme::TEXT,
            );
            let hint = format!(
                "Drop a PDF or EPUB here, or press {} to open.",
                input::primary_shortcut("O")
            );
            let label =
                egui::Label::new(egui::RichText::new(hint).color(theme::DIM)).sense(Sense::click());
            let rect = Rect::from_center_size(
                center + vec2(0.0, 31.0),
                vec2((viewport.width() - 20.0).min(460.0), 36.0),
            );
            if ui
                .put(rect, label)
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                self.pick(&ctx);
            }
            return;
        };
        if session.info.kind == Kind::Epub {
            ui.painter()
                .rect_filled(viewport, 0, session.applied.theme.colors().0);
        }
        session.paint(ui, viewport);
        if self.overlay.is_some() {
            if response.clicked() || response.secondary_clicked() {
                self.close_overlay(&ctx);
            }
            return;
        }
        if blocked {
            return;
        }
        if response.secondary_clicked() {
            self.show_overlay(Overlay::Options);
            return;
        }
        let at = response
            .interact_pointer_pos()
            .or_else(|| ctx.pointer_interact_pos());
        let press = ctx.input(|i| {
            i.pointer
                .button_pressed(egui::PointerButton::Primary)
                .then(|| i.pointer.press_origin())
                .flatten()
        });
        if response.is_pointer_button_down_on()
            && let Some(origin) = press
        {
            session.selection =
                session
                    .hit(origin, viewport, false)
                    .map(|origin| Selection::Range {
                        origin,
                        end: origin,
                    });
        }
        if response.dragged_by(egui::PointerButton::Primary) {
            if let Some(Selection::Range { origin, .. }) = session.selection {
                if let Some(end) = at.and_then(|point| session.hit(point, viewport, true)) {
                    session.selection = Some(Selection::Range { origin, end });
                }
            } else if session.selection.is_none()
                && movable
                && response.drag_started_by(egui::PointerButton::Primary)
            {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
        }
        if session.info.kind == Kind::Pdf
            && !session.pdf_pending()
            && response.dragged_by(egui::PointerButton::Middle)
        {
            let delta = response.drag_delta();
            if let Some(layout) = &mut session.continuous {
                layout.scroll(-delta.y);
                session.camera.pan(
                    vec2(delta.x, 0.0),
                    session.info.pdf_sizes[layout.index()],
                    viewport,
                );
            } else {
                session.camera.pan(delta, session.view.size, viewport);
            }
        }
        if response.double_clicked()
            && let Some(at) = at
        {
            if let Some(position) = session.hit(at, viewport, false) {
                if session.info.kind == Kind::Epub {
                    let prefix = &session.view.text[..position];
                    let suffix = &session.view.text[position..];
                    let start = prefix.rfind(char::is_whitespace).map_or(0, |idx| {
                        idx + prefix[idx..].chars().next().map_or(0, char::len_utf8)
                    });
                    let end = suffix
                        .find(char::is_whitespace)
                        .map_or(session.view.text.len(), |idx| position + idx);
                    session.selection = Some(Selection::Range { origin: start, end });
                }
            } else if session.info.kind == Kind::Pdf {
                session.change_pdf_camera(viewport, viewport.center(), Camera::toggle_fit);
            }
        }
    }

    fn overlay_ui(&mut self, ctx: &Context) {
        let Some(overlay) = self.overlay else {
            return;
        };
        let focus = std::mem::take(&mut self.focus_overlay);
        let mut close = false;
        let mut action = None;
        let mut destination = None;
        let width = (self.viewport.width() - 44.0).clamp(
            240.0,
            if overlay == Overlay::Contents {
                500.0
            } else {
                300.0
            },
        );
        egui::Area::new(Id::new("reader menu"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .default_width(width)
            .movable(false)
            .fade_in(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(theme::CHROME)
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        let session = self.session.as_ref();
                        if overlay == Overlay::Contents {
                            ui.horizontal(|ui| {
                                ui.heading("Contents");
                                if ui.button("Close (Esc)").clicked() {
                                    close = true;
                                }
                            });
                            if let Some(session) = session {
                                let current = session
                                    .info
                                    .entries
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, entry)| {
                                        (entry.index, entry.offset)
                                            <= (session.index(), session.view.stop)
                                    })
                                    .max_by_key(|(_, entry)| (entry.index, entry.offset))
                                    .map(|(i, _)| i);
                                egui::ScrollArea::vertical()
                                    .max_height(self.viewport.height() * 0.65)
                                    .show(ui, |ui| {
                                        for (i, entry) in session.info.entries.iter().enumerate() {
                                            let response = chrome::menu_row(
                                                ui,
                                                &format!(
                                                    "{}{}",
                                                    "  ".repeat(entry.depth.min(8)),
                                                    entry.label
                                                ),
                                                "",
                                                current == Some(i),
                                            );
                                            if focus
                                                && (current == Some(i)
                                                    || (current.is_none() && i == 0))
                                            {
                                                response.request_focus();
                                                response.scroll_to_me(Some(egui::Align::Center));
                                            }
                                            if response.clicked() {
                                                destination = Some((
                                                    entry.index,
                                                    if session.info.kind == Kind::Pdf {
                                                        Target::Start
                                                    } else {
                                                        Target::Stop(entry.offset)
                                                    },
                                                ));
                                            }
                                        }
                                    });
                            }
                        } else {
                            egui::ScrollArea::vertical()
                                .max_height(self.viewport.height() - 44.0)
                                .show(ui, |ui| {
                                    let response = chrome::menu_row(
                                        ui,
                                        "Open…",
                                        &input::primary_shortcut("O"),
                                        false,
                                    );
                                    if focus {
                                        response.request_focus();
                                        response.scroll_to_me(None);
                                    }
                                    if response.clicked() {
                                        action = Some(Action::Open);
                                    }
                                    if let Some(session) = session {
                                        if !session.info.entries.is_empty()
                                            && chrome::menu_row(
                                                ui,
                                                "Contents",
                                                &input::primary_shortcut("T"),
                                                false,
                                            )
                                            .clicked()
                                        {
                                            action = Some(Action::Contents);
                                        }
                                        ui.separator();
                                        for (label, shortcut, item, selected) in
                                            self.menu_items(session)
                                        {
                                            if chrome::menu_row(ui, label, shortcut, selected)
                                                .clicked()
                                            {
                                                action = Some(item);
                                            }
                                        }
                                    }
                                });
                        }
                    });
            });
        if close || destination.is_some() || action.is_some() {
            self.close_overlay(ctx);
        }
        if let Some(action) = action {
            self.action(action, ctx);
        }
        if let Some((index, target)) = destination {
            self.jump(index, target);
        }
    }

    fn menu_items(&self, session: &Session) -> Vec<(&'static str, &'static str, Action, bool)> {
        use crate::pdf_view::Fit;
        if session.info.kind == Kind::Pdf {
            vec![
                (
                    "Continuous scroll",
                    "",
                    Action::ToggleContinuous,
                    session.continuous.is_some(),
                ),
                (
                    "Fit page",
                    "",
                    Action::Fit(Fit::Page),
                    session.camera.is_fit(Fit::Page),
                ),
                (
                    "Fit width",
                    "",
                    Action::Fit(Fit::Width),
                    session.camera.is_fit(Fit::Width),
                ),
                (
                    "Fit height",
                    "",
                    Action::Fit(Fit::Height),
                    session.camera.is_fit(Fit::Height),
                ),
                (
                    "Actual size",
                    "",
                    Action::Fit(Fit::Actual),
                    session.camera.is_fit(Fit::Actual),
                ),
                ("Zoom out", "−", Action::Zoom(-1.0), false),
                ("Zoom in", "+", Action::Zoom(1.0), false),
                ("Rotate clockwise", "R", Action::Rotate, false),
            ]
        } else {
            vec![
                ("Decrease text size", "−", Action::Zoom(-1.0), false),
                ("Increase text size", "+", Action::Zoom(1.0), false),
                (
                    "Dark",
                    "",
                    Action::Theme(ReadingTheme::Dark),
                    self.config.theme == ReadingTheme::Dark,
                ),
                (
                    "Paper",
                    "",
                    Action::Theme(ReadingTheme::Paper),
                    self.config.theme == ReadingTheme::Paper,
                ),
                (
                    "Sepia",
                    "",
                    Action::Theme(ReadingTheme::Sepia),
                    self.config.theme == ReadingTheme::Sepia,
                ),
                ("Reset typography", "", Action::Reset, false),
            ]
        }
    }

    fn commands(&mut self, commands: Vec<Command>, ctx: &Context) -> bool {
        let mut focus = false;
        for command in commands {
            match command {
                Command::Open => self.pick(ctx),
                Command::Contents => self.action(Action::Contents, ctx),
                Command::Menu => self.show_overlay(Overlay::Options),
                Command::Fullscreen => {
                    let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
                }
                Command::Escape => {
                    let overlay_open = self.overlay.is_some();
                    self.close_overlay(ctx);
                    if !overlay_open && let Some(session) = &mut self.session {
                        session.selection = None;
                    }
                }
                Command::Focus => {
                    if self.overlay.is_none() && !self.keyboard_chrome {
                        self.keyboard_chrome = true;
                        focus = true;
                    }
                }
                Command::SelectAll => {
                    if let Some(session) = &mut self.session {
                        session.select_all();
                    }
                }
                Command::Copy => {
                    if let Some(session) = &mut self.session {
                        session.copy_selection(ctx);
                    }
                }
                Command::Step(direction) => self.step(direction, ctx),
                Command::Read { distance, repeated } => {
                    self.read(vec2(0.0, distance), ReadInput::Key { repeated }, ctx)
                }
                Command::Zoom(amount) => self.action(Action::Zoom(amount), ctx),
                Command::Rotate => self.action(Action::Rotate, ctx),
            }
        }
        focus
    }

    fn notice_ui(&mut self, ctx: &Context) {
        if self
            .notice
            .as_ref()
            .and_then(|notice| notice.until)
            .is_some_and(|until| Instant::now() >= until)
        {
            self.notice = None;
        }
        let mut open = false;
        let mut dismiss = false;
        if let Some(notice) = &self.notice {
            egui::Area::new(Id::new("reader notice"))
                .order(egui::Order::Foreground)
                .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -65.0))
                .fade_in(false)
                .movable(false)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .fill(theme::CHROME)
                        .show(ui, |ui| {
                            ui.set_max_width((self.viewport.width() - 40.0).min(530.0));
                            ui.label(&notice.message);
                            if notice.until.is_none() {
                                ui.horizontal(|ui| {
                                    open = ui.button("Open another file…").clicked();
                                    dismiss = ui.button("Dismiss").clicked();
                                });
                            }
                        });
                });
        } else if self.candidate.is_some() {
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                Id::new("loading"),
            ))
            .text(
                self.viewport.center_bottom() - vec2(0.0, 70.0),
                Align2::CENTER_CENTER,
                "Opening…",
                FontId::proportional(14.0),
                theme::DIM,
            );
        }
        if dismiss {
            self.notice = None;
        }
        if open {
            self.pick(ctx);
        }
    }
}

impl App {
    fn update_reader(&mut self, ctx: &Context, scroll_phases: &[WheelPhase]) {
        let viewport = ctx.screen_rect();
        if self.viewport != viewport
            && self.viewport.is_positive()
            && let Some(session) = self.session.as_mut().filter(|s| s.info.kind == Kind::Pdf)
        {
            let bookmark = session.bookmark(self.viewport).unwrap();
            if session.continuous.is_some() {
                session.enable_continuous(&bookmark, viewport);
            } else {
                session
                    .camera
                    .restore(&bookmark, session.view.size, viewport);
            }
        }
        self.viewport = viewport;
        self.density = ctx.pixels_per_point();
        let drop = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .rev()
                .find_map(|f| f.path.clone())
        });
        #[cfg(target_os = "macos")]
        let native = crate::macos_open::take_latest();
        #[cfg(not(target_os = "macos"))]
        let native = None;
        if let Some(path) = drop.or(native).or(self.startup.take()) {
            self.open(path, ctx);
        }
        self.events(ctx);

        let pointer = ctx.pointer_hover_pos();
        let top = Rect::from_min_size(viewport.min, vec2(viewport.width(), chrome::TITLE_HEIGHT));
        let width = (viewport.width() - 20.0).min(690.0);
        let hotbar = Rect::from_min_size(
            pos2(
                viewport.center().x - width / 2.0,
                viewport.bottom() - chrome::HOT_BOTTOM - chrome::HOT_HEIGHT,
            ),
            vec2(width, chrome::HOT_HEIGHT),
        );
        let zone = Rect::from_min_max(
            pos2(hotbar.left(), hotbar.top()),
            pos2(hotbar.right(), viewport.bottom()),
        );
        let focused = ctx
            .memory(|m| m.focused())
            .and_then(|id| ctx.read_response(id))
            .map(|r| r.layer_id.id);
        let title_focus = focused == Some(Id::new("titlebar"));
        let hot_focus = focused == Some(Id::new("hotbar"));
        let active_control = self.overlay.is_some() || title_focus || hot_focus;
        let input = input::read(
            ctx,
            active_control,
            self.session.as_ref().is_some_and(|s| s.info.rtl),
            scroll_phases,
        );
        let focus = self.commands(input.commands, ctx);
        let (show_top, show_hot) = (
            self.keyboard_chrome || title_focus || pointer.is_some_and(|p| top.contains(p)),
            self.session.is_some()
                && (self.keyboard_chrome
                    || hot_focus
                    || self.overlay_from_hotbar
                    || pointer.is_some_and(|p| zone.contains(p) || p.y >= viewport.bottom() - 9.0)
                    || ctx
                        .dragged_id()
                        .and_then(|id| ctx.read_response(id))
                        .is_some_and(|r| r.layer_id.id == Id::new("hotbar"))),
        );
        let blocked = pointer
            .is_some_and(|p| (show_top && top.contains(p)) || (show_hot && zone.contains(p)));
        if self.overlay.is_none() {
            if self
                .session
                .as_ref()
                .is_some_and(|s| s.info.kind == Kind::Epub)
            {
                self.scroll_epub(input.wheel.iter().map(|wheel| wheel.delta.y).sum(), ctx);
            } else {
                for wheel in input.wheel {
                    if wheel.delta != Vec2::ZERO || wheel.phase == WheelPhase::Began {
                        self.read(
                            wheel.delta,
                            ReadInput::Wheel {
                                time: input.time,
                                wheel,
                            },
                            ctx,
                        );
                    }
                }
            }
            if !blocked && (input.zoom - 1.0).abs() > 0.001 {
                self.zoom(input.zoom, pointer.unwrap_or(viewport.center()));
            }
        }

        self.advance_epub_scroll(ctx);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::CANVAS))
            .show(ctx, |ui| self.surface(ui, blocked));
        if show_top {
            let (title, document_title) = self.session.as_ref().map_or(("yomu", None), |session| {
                (
                    session.window_title.as_str(),
                    Some(session.info.title.as_str()),
                )
            });
            chrome::titlebar(ctx, top, title, document_title, focus);
        }
        if show_hot && let Some(session) = &self.session {
            let total = session.info.total();
            let stop = if session.info.kind == Kind::Pdf {
                session.index()
            } else {
                session.info.stops[session.view.index] + session.view.stop
            };
            let counter = if session.info.kind == Kind::Pdf {
                format!("{} / {}", stop + 1, total)
            } else {
                format!(
                    "{}%",
                    stop.saturating_mul(100) / total.saturating_sub(1).max(1)
                )
            };
            let title = session
                .info
                .entries
                .iter()
                .filter(|entry| (entry.index, entry.offset) <= (session.index(), session.view.stop))
                .max_by_key(|entry| (entry.index, entry.offset))
                .map_or("", |entry| entry.label.as_str());
            let title = session.view.subtitle.as_deref().unwrap_or(title);
            let description = if title.is_empty() {
                counter.clone()
            } else {
                format!("{counter} · {title}")
            };
            let position = session.wanted.as_ref().map_or(stop, |request| {
                match (session.info.kind, &request.target) {
                    (Kind::Pdf, _) if session.continuous.is_none() => request.index,
                    (Kind::Epub, Target::Stop(stop)) => session.info.stops[request.index] + stop,
                    _ => stop,
                }
            });
            let state = chrome::Hotbar {
                kind: session.info.kind,
                rtl: session.info.rtl,
                position,
                total,
                counter: &counter,
                description: &description,
                at_start: session.limit(-1),
                at_end: session.limit(1),
            };
            if let Some(action) = chrome::hotbar(ctx, hotbar, state) {
                self.action(action, ctx);
            }
        }
        self.frame.show(ctx, viewport);
        self.overlay_ui(ctx);
        self.notice_ui(ctx);
        self.refresh_visible();
        self.remember();
        let window_size = ctx.input(|input| {
            let window = input.viewport();
            if window.fullscreen == Some(true)
                || window.maximized == Some(true)
                || window.minimized == Some(true)
            {
                return None;
            }
            input.raw.screen_rect.map(|rect| rect.size().round())
        });
        if let Some(size) = window_size
            && size.is_finite()
            && size.x >= chrome::frame::MIN_SIZE.x
            && size.y >= chrome::frame::MIN_SIZE.y
            && self.config.window_size != [size.x, size.y]
        {
            self.config.window_size = [size.x, size.y];
            self.dirty_at = Some(Instant::now());
        }
        if let Some(since) = self.dirty_at {
            let delay = Duration::from_millis(550);
            if since.elapsed() >= delay {
                self.flush();
            } else {
                ctx.request_repaint_after(delay - since.elapsed().min(delay));
            }
        }
        if self.save_error {
            self.save_error = false;
            self.error("Could not save reader state.".into());
            ctx.request_repaint();
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            self.flush();
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        let scroll_phases = crate::macos_open::take_scroll_phases();
        #[cfg(not(target_os = "macos"))]
        let scroll_phases = [];
        self.update_reader(ctx, &scroll_phases);
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_the_windowed_size_even_when_closed_in_fullscreen() {
        let ctx = Context::default();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reader.toml");
        let mut app = App::new(&ctx, None, Config::default(), Some(path.clone()));

        for (size, fullscreen) in [(vec2(820.0, 940.0), false), (vec2(1440.0, 1080.0), true)] {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            };
            let window = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            window.fullscreen = Some(fullscreen);
            if fullscreen {
                window.events.push(egui::ViewportEvent::Close);
            }
            let _ = ctx.run(input, |ctx| app.update_reader(ctx, &[]));
        }

        assert_eq!(Config::load(Some(&path)).window_size, [820.0, 940.0]);
    }

    fn select_all_key() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }
    }

    fn wheel_input(distance: f32, discrete: bool, phase: WheelPhase) -> Wheel {
        Wheel {
            delta: vec2(0.0, distance),
            discrete,
            phase,
        }
    }

    fn tick(
        app: &mut App,
        ctx: &Context,
        events: Vec<egui::Event>,
        drop: Option<PathBuf>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0))),
            events,
            dropped_files: drop
                .into_iter()
                .map(|path| egui::DroppedFile {
                    path: Some(path),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        ctx.run(input, |ctx| app.update_reader(ctx, &[]))
    }

    #[test]
    fn edge_gesture_cannot_turn_twice_without_a_pause() {
        let mut gesture = EdgeGesture::default();
        let wheel = |distance, discrete| wheel_input(distance, discrete, WheelPhase::Unknown);
        assert!(!gesture.travel(0.0, 300.0, wheel(180.0, false)));
        assert!(!gesture.travel(0.1, 0.0, wheel(25.0, false)));
        assert!(gesture.travel(0.15, 0.0, wheel(35.0, false)));
        assert!(!gesture.travel(0.16, 0.0, wheel(180.0, false)));
        assert!(!gesture.travel(0.30, 0.0, wheel(180.0, false)));
        assert!(gesture.travel(0.60, 0.0, wheel(-95.0, false)));
        assert!(gesture.travel(0.62, 0.0, wheel(28.0, true)));
        assert!(gesture.travel(0.67, 0.0, wheel(28.0, true)));
        assert!(!gesture.travel(0.72, 10.0, wheel(28.0, true)));
    }

    #[test]
    fn edge_gesture_counts_only_the_travel_past_the_edge() {
        for direction in [-1.0_f32, 1.0] {
            let mut gesture = EdgeGesture::default();
            let wheel = |distance| wheel_input(direction * distance, false, WheelPhase::Unknown);
            assert!(!gesture.travel(0.0, 80.0, wheel(110.0)));
            assert!(gesture.travel(0.1, 0.0, wheel(30.0)));
        }
    }

    #[test]
    fn smooth_mouse_wheel_can_turn_again_without_a_pause() {
        let mut gesture = EdgeGesture::default();
        for time in [0.0, 0.1, 0.2] {
            let wheel = || wheel_input(28.0, false, WheelPhase::Unphased);
            assert!(!gesture.travel(time, 0.0, wheel()));
            assert!(gesture.travel(time + 0.02, 0.0, wheel()));
        }
        let wheel = || wheel_input(28.0, false, WheelPhase::Unphased);
        assert!(!gesture.travel(1.0, 0.0, wheel()));
        assert!(gesture.travel(2.0, 0.0, wheel()));
    }

    #[test]
    fn a_new_native_gesture_unlocks_the_next_turn() {
        let mut gesture = EdgeGesture::default();
        let wheel = |distance, phase| wheel_input(distance, false, phase);
        assert!(gesture.travel(0.0, 0.0, wheel(55.0, WheelPhase::Began)));
        assert!(!gesture.travel(0.02, 0.0, wheel(55.0, WheelPhase::Unknown)));
        assert!(!gesture.travel(0.04, 0.0, wheel(0.0, WheelPhase::Began)));
        assert!(gesture.travel(0.06, 0.0, wheel(55.0, WheelPhase::Unknown)));
    }

    #[test]
    fn primary_canvas_drag_moves_the_window_except_on_text() {
        fn pointer_button(pos: Pos2, pressed: bool) -> egui::Event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }
        }

        fn drag(app: &mut App, ctx: &Context, start: Pos2, end: Pos2) -> bool {
            tick(app, ctx, vec![egui::Event::PointerMoved(start)], None);
            tick(app, ctx, vec![pointer_button(start, true)], None);
            let output = tick(app, ctx, vec![egui::Event::PointerMoved(end)], None);
            tick(app, ctx, vec![pointer_button(end, false)], None);
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .any(|cmd| matches!(cmd, ViewportCommand::StartDrag))
        }

        let ctx = Context::default();
        let mut app = App::new(&ctx, None, Config::default(), None);
        let margin = pos2(60.0, 230.0);
        assert!(drag(&mut app, &ctx, margin, margin + vec2(25.0, 15.0)));

        let mut image = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            20,
            40,
            image::Rgba([60, 0, 200, 255]),
        ))
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
        let fixture = document::tests::make_epub(
            r#"<html><body><p>Drag this text to select it.</p><img src="image.png" alt="Artwork"/></body></html>"#,
            "",
            &[("image.png", image.get_ref())],
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drag.epub");
        std::fs::write(&path, fixture).unwrap();
        tick(&mut app, &ctx, Vec::new(), Some(path));
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.candidate.is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            tick(&mut app, &ctx, Vec::new(), None);
        }

        let session = app.session.as_ref().unwrap();
        assert_eq!(session.window_title, "yomu - drag.epub");
        let transform = session.flow_translation(app.viewport);
        let art = session.view.fragments[1].rect.center() + transform;
        let start = session.view.boxes.first().unwrap().rect.center() + transform;
        let end = session.view.boxes.last().unwrap().rect.center() + transform;
        assert!(drag(&mut app, &ctx, art, art + vec2(24.0, 10.0)));
        assert!(!drag(&mut app, &ctx, start, end));
        let session = app.session.as_ref().unwrap();
        let selection = session.selection.as_ref().unwrap();
        assert!(!selection.range(session.view.text.len()).is_empty());

        tick(
            &mut app,
            &ctx,
            vec![select_all_key(), egui::Event::Copy],
            None,
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let output = tick(&mut app, &ctx, Vec::new(), None);
            if let Some(egui::OutputCommand::CopyText(text)) =
                output.platform_output.commands.first()
            {
                assert_eq!(text, "Drag this text to select it.\n\nArtwork\n\n");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "document text did not reach the clipboard"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    #[ignore = "uses the user-provided PDF and EPUB in test_file/"]
    fn supplied_books_window_preserves_the_active_view_on_failed_open() {
        let ctx = Context::default();
        let mut app = App::new(&ctx, None, Config::default(), None);
        let pdf = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/test_file"))
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|p| p.extension().is_some_and(|ext| ext == "pdf"))
            .unwrap();
        tick(&mut app, &ctx, Vec::new(), Some(pdf));
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.session.is_none() && app.candidate.is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            tick(&mut app, &ctx, Vec::new(), None);
        }
        let viewport = app.viewport;
        let active = app.session.as_ref().unwrap();
        let before = active.bookmark(viewport);
        let geometry = active.camera.rect(active.view.size, viewport);
        for (point, title, hotbar) in [
            (pos2(450.0, 698.0), false, true),
            (pos2(450.0, 660.0), false, true),
            (pos2(450.0, 18.0), true, false),
        ] {
            tick(&mut app, &ctx, vec![egui::Event::PointerMoved(point)], None);
            tick(&mut app, &ctx, Vec::new(), None);
            assert_eq!(
                ctx.layer_id_at(pos2(450.0, 18.0))
                    .is_some_and(|layer| layer.id == Id::new("titlebar")),
                title
            );
            assert_eq!(
                ctx.layer_id_at(pos2(450.0, 660.0))
                    .is_some_and(|layer| layer.id == Id::new("hotbar")),
                hotbar
            );
            let active = app.session.as_ref().unwrap();
            assert_eq!(active.camera.rect(active.view.size, viewport), geometry);
        }
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.pdf");
        std::fs::write(&bad, b"%PDF- malformed").unwrap();
        tick(&mut app, &ctx, Vec::new(), Some(bad));
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.candidate.is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            tick(&mut app, &ctx, Vec::new(), None);
        }
        assert!(
            app.notice
                .as_ref()
                .is_some_and(|notice| notice.message.contains("Could not open"))
        );
        assert_eq!(
            app.session
                .as_ref()
                .and_then(|session| session.bookmark(viewport)),
            before
        );

        let wheel = |unit, amount: f32| egui::Event::MouseWheel {
            unit,
            delta: vec2(0.0, -amount),
            modifiers: egui::Modifiers::NONE,
        };
        tick(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(pos2(450.0, 660.0)),
                wheel(egui::MouseWheelUnit::Line, 1.0),
            ],
            None,
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.session.as_ref().unwrap().view.index == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            tick(&mut app, &ctx, Vec::new(), None);
        }
        assert_eq!(app.session.as_ref().unwrap().view.index, 1);

        for _ in 0..2 {
            tick(
                &mut app,
                &ctx,
                vec![wheel(egui::MouseWheelUnit::Line, 1.0)],
                None,
            );
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.session.as_ref().unwrap().view.index != 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            tick(&mut app, &ctx, Vec::new(), None);
        }
        assert_eq!(app.session.as_ref().unwrap().view.index, 3);

        let viewport = app.viewport;
        let active = app.session.as_mut().unwrap();
        let size = active.view.size;
        active.camera.zoom(2.0, viewport.center(), size, viewport);
        active.camera.enter(true, size, viewport);
        active.camera.pan(vec2(0.0, 80.0), size, viewport);
        for amount in [110.0, 30.0] {
            tick(
                &mut app,
                &ctx,
                vec![wheel(egui::MouseWheelUnit::Point, amount)],
                None,
            );
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.session.as_ref().unwrap().pdf_pending() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            tick(&mut app, &ctx, Vec::new(), None);
        }
        assert_eq!(app.session.as_ref().unwrap().view.index, 4);

        app.session.as_mut().unwrap().camera = Camera::default();
        for expected in [5, 6] {
            let time = ctx.input(|input| input.time) + 0.02;
            let input = egui::RawInput {
                screen_rect: Some(viewport),
                time: Some(time),
                events: vec![
                    wheel(egui::MouseWheelUnit::Point, 28.0),
                    wheel(egui::MouseWheelUnit::Point, 28.0),
                ],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.update_reader(ctx, &[WheelPhase::Unphased, WheelPhase::Unphased])
            });
            let deadline = Instant::now() + Duration::from_secs(15);
            while app.session.as_ref().unwrap().pdf_pending() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
                let input = egui::RawInput {
                    screen_rect: Some(viewport),
                    time: Some(time),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| app.update_reader(ctx, &[]));
            }
            assert_eq!(app.session.as_ref().unwrap().view.index, expected);
        }

        // The navigation assertions can end on an illustrated page with no text layer.
        for index in 1..12 {
            if !app.session.as_ref().unwrap().view.text.is_empty() {
                break;
            }
            app.jump(index, Target::Start);
            let deadline = Instant::now() + Duration::from_secs(15);
            while app.session.as_ref().unwrap().pdf_pending() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
                tick(&mut app, &ctx, Vec::new(), None);
            }
        }
        let active = app.session.as_ref().unwrap();
        let start = active.index();
        let page_text = active.view.text.clone();
        assert!(!page_text.is_empty());
        let output = tick(
            &mut app,
            &ctx,
            vec![select_all_key(), egui::Event::Copy],
            None,
        );
        assert_eq!(
            output.platform_output.commands,
            vec![egui::OutputCommand::CopyText(page_text)]
        );
        let active = app.session.as_ref().unwrap();
        let (_, _, toggle, selected) = app
            .menu_items(active)
            .into_iter()
            .find(|(label, _, _, _)| *label == "Continuous scroll")
            .unwrap();
        assert!(!selected);
        let storage = dir.path().join("reader.toml");
        app.storage = Some(storage.clone());
        app.action(toggle, &ctx);
        app.flush();
        assert!(Config::load(Some(&storage)).pdf_continuous);
        tick(&mut app, &ctx, Vec::new(), None);
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.session.as_ref().unwrap().wanted.is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            tick(&mut app, &ctx, Vec::new(), None);
        }
        let active = app.session.as_ref().unwrap();
        assert!(
            app.menu_items(active)
                .iter()
                .any(|(_, _, action, selected)| {
                    matches!(action, Action::ToggleContinuous) && *selected
                })
        );
        assert!(
            active
                .view
                .pdf_previews
                .iter()
                .any(|preview| preview.index == start + 1)
        );
        let before = active.pdf_viewport(start, viewport);
        tick(&mut app, &ctx, vec![select_all_key()], None);
        let scroll = |amount| vec![wheel(egui::MouseWheelUnit::Point, amount)];
        tick(&mut app, &ctx, scroll(40.0), None);
        let active = app.session.as_ref().unwrap();
        assert_eq!(active.index(), start);
        assert!((active.pdf_viewport(start, viewport).top() - before.top() + 40.0).abs() < 0.01);
        tick(&mut app, &ctx, scroll(viewport.height()), None);
        assert!(app.session.as_ref().unwrap().index() > start);
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.session.as_ref().unwrap().view.index == start && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            tick(&mut app, &ctx, Vec::new(), None);
        }
        let active = app.session.as_ref().unwrap();
        assert_ne!(active.view.index, start);
        assert!(matches!(active.selection, Some(Selection::Document)));
        tick(&mut app, &ctx, scroll(-viewport.height()), None);
        assert_eq!(app.session.as_ref().unwrap().index(), start);
        app.action(toggle, &ctx);
        assert!(app.session.as_ref().unwrap().continuous.is_none());
        app.flush();
        assert!(!Config::load(Some(&storage)).pdf_continuous);

        let epub = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/test_file"))
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|p| p.extension().is_some_and(|ext| ext == "epub"))
            .unwrap();
        tick(&mut app, &ctx, Vec::new(), Some(epub));
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.candidate.is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            tick(&mut app, &ctx, Vec::new(), None);
        }
        let active = app.session.as_ref().unwrap();
        assert!(active.info.kind == Kind::Epub && active.view.scroll_buffer[1] > 18.0);
        tick(
            &mut app,
            &ctx,
            vec![wheel(egui::MouseWheelUnit::Point, 18.0)],
            None,
        );
        let active = app.session.as_ref().unwrap();
        // The first movement repositions the already uploaded texture. It does not wait for a worker result.
        assert_eq!(active.view.scroll, 0.0);
        assert!(active.visual_scroll > 0.0 && active.visual_scroll < 18.0);
    }
}
