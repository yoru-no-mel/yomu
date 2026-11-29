pub use crate::config::Fit;
use crate::config::{Location, PdfPresentation};
use egui::{Pos2, Rect, Vec2, pos2, vec2};
use std::ops::Range;

const PAGE_GAP: f64 = 12.0;

pub struct Continuous {
    pages: Vec<Range<f64>>,
    center: f64,
    bounds: Range<f64>,
    destination: Option<usize>,
}

impl Continuous {
    pub fn new(camera: &Camera, sizes: &[Vec2], viewport: Rect) -> Self {
        let mut top = 2.0;
        let pages = sizes
            .iter()
            .map(|&size| {
                let bottom =
                    top + f64::from(camera.rotated_size(size).y * camera.scale(size, viewport));
                let page = top..bottom;
                top = bottom + PAGE_GAP;
                page
            })
            .collect();
        let height = top - PAGE_GAP + 2.0;
        let min = f64::from(viewport.height()).min(height) / 2.0;
        Self {
            pages,
            center: min,
            bounds: min..height - min,
            destination: None,
        }
    }

    pub fn index(&self) -> usize {
        if let Some(index) = self.destination {
            return index;
        }
        if self.bounds.start < self.bounds.end {
            if self.center == self.bounds.start {
                return 0;
            }
            if self.center == self.bounds.end {
                return self.pages.len() - 1;
            }
        }
        self.index_at(self.center)
    }

    pub fn index_at_y(&self, y: f32, viewport: Rect) -> usize {
        self.index_at(self.center + f64::from(y - viewport.center().y))
    }

    fn index_at(&self, position: f64) -> usize {
        self.pages
            .partition_point(|page| page.end + PAGE_GAP / 2.0 < position)
            .min(self.pages.len() - 1)
    }

    pub fn visible(&self, height: f32) -> Range<usize> {
        let half = f64::from(height) / 2.0;
        let first = self
            .pages
            .partition_point(|page| page.end < self.center - half);
        let end = self
            .pages
            .partition_point(|page| page.start <= self.center + half);
        // Keep the pages immediately outside the viewport ready for the next scroll.
        first.saturating_sub(1)..(end + 1).min(self.pages.len())
    }

    pub fn viewport(&self, index: usize, viewport: Rect) -> Rect {
        let page = &self.pages[index];
        let shift = ((page.start + page.end) / 2.0 - self.center) as f32;
        viewport.translate(vec2(0.0, shift))
    }

    pub fn scroll(&mut self, distance: f32) -> bool {
        let moved = self.shift(distance);
        if moved {
            self.destination = None;
        }
        moved
    }

    pub fn shift(&mut self, distance: f32) -> bool {
        let previous = self.center;
        self.center = (self.center + f64::from(distance)).clamp(self.bounds.start, self.bounds.end);
        previous != self.center
    }

    pub fn jump(&mut self, index: usize, at_end: bool, height: f32) {
        let page = &self.pages[index];
        let half = f64::from(height) / 2.0;
        let midpoint = (page.start + page.end) / 2.0;
        let center = if at_end {
            (page.end - half).max(midpoint)
        } else {
            (page.start + half).min(midpoint)
        };
        self.center = center.clamp(self.bounds.start, self.bounds.end);
        self.destination = Some(index);
    }
}

#[derive(Default)]
pub struct Camera {
    fit: Fit,
    rotation: u8,
    zoom: Option<f32>,
    pan: Vec2,
}

impl Camera {
    pub fn scale(&self, page: Vec2, viewport: Rect) -> f32 {
        let size = self.rotated_size(page);
        let space = (viewport.size() - Vec2::splat(4.0)).max(Vec2::splat(1.0));
        self.zoom.unwrap_or_else(|| match self.fit {
            Fit::Page => (space.x / size.x).min(space.y / size.y),
            Fit::Width => space.x / size.x,
            Fit::Height => space.y / size.y,
            Fit::Actual => 1.0,
        })
    }

    fn rotated_size(&self, page: Vec2) -> Vec2 {
        if self.rotation.is_multiple_of(2) {
            page
        } else {
            vec2(page.y, page.x)
        }
    }

    fn rotate_point(&self, point: Pos2) -> Pos2 {
        match self.rotation {
            1 => pos2(1.0 - point.y, point.x),
            2 => pos2(1.0 - point.x, 1.0 - point.y),
            3 => pos2(point.y, 1.0 - point.x),
            _ => point,
        }
    }

    fn unrotate_point(&self, point: Pos2) -> Pos2 {
        match self.rotation {
            1 => pos2(point.y, 1.0 - point.x),
            2 => pos2(1.0 - point.x, 1.0 - point.y),
            3 => pos2(1.0 - point.y, point.x),
            _ => point,
        }
    }

    pub fn rect(&self, page: Vec2, viewport: Rect) -> Rect {
        Rect::from_center_size(
            viewport.center() + self.pan,
            self.rotated_size(page) * self.scale(page, viewport),
        )
    }

    pub fn to_screen(&self, point: Pos2, page: Vec2, viewport: Rect) -> Pos2 {
        let bounds = self.rect(page, viewport);
        bounds.min + self.rotate_point(point).to_vec2() * bounds.size()
    }

    pub fn to_page(&self, point: Pos2, page: Vec2, viewport: Rect) -> Pos2 {
        let bounds = self.rect(page, viewport);
        self.unrotate_point(((point - bounds.min) / bounds.size()).to_pos2())
    }

    pub fn screen_rect(&self, region: Rect, page: Vec2, viewport: Rect) -> Rect {
        Rect::from_two_pos(
            self.to_screen(region.min, page, viewport),
            self.to_screen(region.max, page, viewport),
        )
    }

    pub fn paint(
        &self,
        painter: &egui::Painter,
        texture: egui::TextureId,
        region: Rect,
        page: Vec2,
        viewport: Rect,
    ) {
        let mut mesh = egui::Mesh::with_texture(texture);
        for (point, uv) in [
            (region.left_top(), pos2(0.0, 0.0)),
            (region.right_top(), pos2(1.0, 0.0)),
            (region.right_bottom(), pos2(1.0, 1.0)),
            (region.left_bottom(), pos2(0.0, 1.0)),
        ] {
            mesh.vertices.push(egui::epaint::Vertex {
                pos: self.to_screen(point, page, viewport),
                uv,
                color: egui::Color32::WHITE,
            });
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(mesh);
    }

    pub fn region(&self, page: Vec2, viewport: Rect) -> Rect {
        self.region_in(page, viewport, viewport)
    }

    pub fn region_in(&self, page: Vec2, viewport: Rect, clip: Rect) -> Rect {
        Rect::from_two_pos(
            self.to_page(clip.min, page, viewport),
            self.to_page(clip.max, page, viewport),
        )
    }

    fn limit(&self, page: Vec2, viewport: Rect) -> Vec2 {
        ((self.rotated_size(page) * self.scale(page, viewport) - viewport.size()) * 0.5)
            .max(Vec2::ZERO)
    }

    pub fn pan(&mut self, delta: Vec2, page: Vec2, viewport: Rect) -> bool {
        let old = self.pan;
        let limit = self.limit(page, viewport);
        self.pan = (self.pan + delta).clamp(-limit, limit);
        old != self.pan
    }

    pub fn center_vertically(&mut self) {
        self.pan.y = 0.0;
    }

    pub fn distance_to_edge(&self, direction: i8, page: Vec2, viewport: Rect) -> f32 {
        (self.limit(page, viewport).y + f32::from(direction) * self.pan.y).max(0.0)
    }

    pub fn enter(&mut self, at_end: bool, page: Vec2, viewport: Rect) {
        let y = self.limit(page, viewport).y;
        self.pan = vec2(0.0, if at_end { -y } else { y });
    }

    pub fn zoom(&mut self, factor: f32, at: Pos2, page: Vec2, viewport: Rect) {
        let point = self.to_page(at, page, viewport);
        let fit = (viewport.size() / self.rotated_size(page)).min_elem();
        let min = (fit * 0.5).clamp(0.005, 0.2);
        let max = (fit * 2.0).clamp(8.0, 48.0);
        self.zoom = Some((self.scale(page, viewport) * factor).clamp(min, max));
        self.align(point, at, page, viewport);
    }

    pub fn set_fit(&mut self, fit: Fit, page: Vec2, viewport: Rect) {
        let at = viewport.center();
        let point = self.to_page(at, page, viewport);
        self.fit = fit;
        self.zoom = None;
        self.align(point, at, page, viewport);
    }

    pub fn toggle_fit(&mut self, page: Vec2, viewport: Rect) {
        let fit = if self.zoom.is_none() && self.fit == Fit::Page {
            Fit::Actual
        } else {
            Fit::Page
        };
        self.set_fit(fit, page, viewport);
    }

    pub fn is_fit(&self, fit: Fit) -> bool {
        self.zoom.is_none() && self.fit == fit
    }

    pub fn rotate(&mut self, page: Vec2, viewport: Rect) {
        let at = viewport.center();
        let point = self.to_page(at, page, viewport);
        self.rotation = (self.rotation + 1) % 4;
        self.align(point, at, page, viewport);
    }

    fn align(&mut self, point: Pos2, at: Pos2, page: Vec2, viewport: Rect) {
        let current = self.to_screen(point, page, viewport);
        self.pan(at - current, page, viewport);
    }

    pub fn from_presentation(presentation: PdfPresentation) -> Self {
        Self {
            fit: presentation.fit,
            rotation: presentation.rotation % 4,
            zoom: presentation
                .scale
                .filter(|scale| (0.005..=48.0).contains(scale)),
            pan: Vec2::ZERO,
        }
    }

    pub fn presentation(&self) -> PdfPresentation {
        PdfPresentation {
            fit: self.fit,
            rotation: self.rotation,
            scale: self.zoom,
        }
    }

    pub fn bookmark(
        &self,
        index: usize,
        page: Vec2,
        page_viewport: Rect,
        viewport: Rect,
    ) -> Location {
        let point = self
            .to_page(viewport.center(), page, page_viewport)
            .clamp(Pos2::ZERO, pos2(1.0, 1.0));
        let at = self.to_screen(point, page, page_viewport);
        let alignment = ((at - viewport.min) / viewport.size().max(Vec2::splat(1.0)))
            .clamp(Vec2::ZERO, Vec2::splat(1.0));
        Location::Pdf {
            page: index,
            point: [point.x, point.y],
            alignment: [alignment.x, alignment.y],
            presentation: self.presentation(),
        }
    }

    pub fn restore(&mut self, location: &Location, page: Vec2, viewport: Rect) {
        if let Location::Pdf {
            point: [x, y],
            alignment: [u, v],
            presentation,
            ..
        } = *location
        {
            *self = Self::from_presentation(presentation);
            if [x, y, u, v].iter().all(|n| n.is_finite()) {
                let at =
                    viewport.min + vec2(u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)) * viewport.size();
                self.align(
                    pos2(x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)),
                    at,
                    page,
                    viewport,
                );
            }
        }
    }
}
