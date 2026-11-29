pub mod frame;

use crate::{config::ReadingTheme, document::Kind, pdf_view::Fit, theme};
use egui::{
    Align2, Area, Color32, Context, FontId, Id, Order, Pos2, Rect, Response, Sense, Shape, Stroke,
    Ui, ViewportCommand, pos2, vec2,
};

pub const TITLE_HEIGHT: f32 = 36.0;
pub const HOT_HEIGHT: f32 = 44.0;
pub const HOT_BOTTOM: f32 = 10.0;

#[derive(Clone, Copy)]
pub enum Action {
    Zoom(f32),
    Rotate,
    Step(i8),
    Seek(usize),
    Overflow,
    Open,
    Contents,
    Fit(Fit),
    ToggleContinuous,
    Theme(ReadingTheme),
    Reset,
}

#[derive(Clone, Copy)]
enum Icon {
    Minus,
    Plus,
    Rotate,
    Left,
    Right,
    More,
    Close,
    Minimize,
    Maximize,
}

pub fn titlebar(ctx: &Context, rect: Rect, title: &str, document_title: Option<&str>, focus: bool) {
    let (maximized, fullscreen, focused) = ctx.input(|i| {
        (
            i.viewport().maximized.unwrap_or(false),
            i.viewport().fullscreen.unwrap_or(false),
            i.viewport().focused.unwrap_or(true),
        )
    });
    Area::new(Id::new("titlebar"))
        .order(Order::Foreground)
        .fixed_pos(rect.min)
        .default_size(rect.size())
        .fade_in(false)
        .movable(false)
        .show(ctx, |ui| {
            let (rect, drag) = ui.allocate_exact_size(rect.size(), Sense::click_and_drag());
            ui.painter().rect_filled(rect, 0, theme::CHROME);
            if drag.double_clicked() && !fullscreen {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            } else if drag.drag_started() && !fullscreen {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }

            let mac = cfg!(target_os = "macos");
            let inset = (if mac { 78.0 } else { 124.0_f32 }).min(rect.width() * 0.43);
            let center = rect.shrink2(vec2(inset, 0.0));
            let mut label = egui::text::LayoutJob::simple_singleline(
                title.to_owned(),
                FontId::proportional(13.0),
                theme::DIM,
            );
            label.wrap.max_width = center.width();
            label.wrap.max_rows = 1;
            label.wrap.break_anywhere = true;
            let galley = ui.painter().layout_job(label);
            let text_rect = Rect::from_center_size(center.center(), galley.size());
            ui.painter()
                .with_clip_rect(center)
                .galley(text_rect.min, galley, theme::DIM);
            drag.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, title));
            if focus {
                drag.request_focus();
            }
            if drag.has_focus() {
                ui.painter().line_segment(
                    [text_rect.left_bottom(), text_rect.right_bottom()],
                    Stroke::new(1.0_f32, theme::ACCENT),
                );
            }
            if let Some(document_title) = document_title {
                drag.on_hover_text(document_title);
            }

            let buttons = [
                (
                    Icon::Close,
                    "Close",
                    ViewportCommand::Close,
                    Color32::from_rgb(255, 95, 87),
                ),
                (
                    Icon::Minimize,
                    "Minimize",
                    ViewportCommand::Minimized(true),
                    Color32::from_rgb(254, 188, 46),
                ),
                (
                    Icon::Maximize,
                    if fullscreen {
                        "Exit fullscreen"
                    } else {
                        "Maximize / Restore"
                    },
                    if fullscreen {
                        ViewportCommand::Fullscreen(false)
                    } else {
                        ViewportCommand::Maximized(!maximized)
                    },
                    Color32::from_rgb(40, 200, 64),
                ),
            ];
            for (index, (icon, label, command, color)) in buttons.into_iter().enumerate() {
                let x = if mac {
                    rect.left() + 17.0 + index as f32 * 22.0
                } else {
                    rect.right() - 19.0 - [0.0, 2.0, 1.0][index] * 39.0
                };
                let center = pos2(x, rect.center().y);
                let hit = Rect::from_center_size(
                    center,
                    vec2(if mac { 22.0 } else { 39.0 }, TITLE_HEIGHT),
                );
                let button = ui.interact(hit, ui.id().with(label), Sense::click());
                button.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
                });
                if mac {
                    ui.painter().circle_filled(
                        center,
                        6.0,
                        if focused { color } else { theme::DIM },
                    );
                    if button.hovered() {
                        paint(ui, icon, center, theme::CHROME, 0.62);
                    }
                } else {
                    if button.hovered() {
                        ui.painter().rect_filled(hit, 0, theme::HOVER);
                    }
                    paint(ui, icon, center, theme::DIM, 0.9);
                }
                if button.has_focus() {
                    ui.painter().rect_stroke(
                        hit.shrink(2.0),
                        4,
                        Stroke::new(1.0_f32, theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                }
                if button.on_hover_text(label).clicked() {
                    ctx.send_viewport_cmd(command);
                }
            }
        });
}

pub struct Hotbar<'a> {
    pub kind: Kind,
    pub rtl: bool,
    pub position: usize,
    pub total: usize,
    pub counter: &'a str,
    pub description: &'a str,
    pub at_start: bool,
    pub at_end: bool,
}

pub fn hotbar(ctx: &Context, rect: Rect, state: Hotbar<'_>) -> Option<Action> {
    let compact = rect.width() < 460.0;
    let mut action = None;
    let bar = Area::new(Id::new("hotbar"))
        .order(Order::Foreground)
        .fixed_pos(rect.min)
        .default_size(rect.size())
        .fade_in(false)
        .movable(false);
    bar.show(ctx, |ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        egui::Frame::new()
            .fill(theme::CHROME)
            .stroke(Stroke::new(1.0_f32, Color32::from_gray(0x36)))
            .corner_radius(22)
            .inner_margin(egui::Margin::symmetric(9, 5))
            .show(ui, |ui| {
                ui.set_width(rect.width() - 20.0);
                ui.horizontal_centered(|ui| {
                    let pdf = state.kind == Kind::Pdf;
                    if compact {
                        if button(ui, Icon::More, true, "Reader options (F10)").clicked() {
                            action = Some(Action::Overflow);
                        }
                    } else {
                        let down = if pdf {
                            "Zoom out (−)"
                        } else {
                            "Decrease text size (−)"
                        };
                        let up = if pdf {
                            "Zoom in (+)"
                        } else {
                            "Increase text size (+)"
                        };
                        if button(ui, Icon::Minus, true, down).clicked() {
                            action = Some(Action::Zoom(-1.0));
                        }
                        if button(ui, Icon::Plus, true, up).clicked() {
                            action = Some(Action::Zoom(1.0));
                        }
                        if pdf && button(ui, Icon::Rotate, true, "Rotate clockwise (R)").clicked() {
                            action = Some(Action::Rotate);
                        }
                    }
                    let counter = ui.painter().layout_no_wrap(
                        state.counter.to_owned(),
                        FontId::proportional(13.0),
                        theme::DIM,
                    );
                    let width = (ui.available_width() - 64.0 - 15.0 - counter.size().x).max(24.0);
                    if let Some(stop) = seekbar(ui, &state, width) {
                        action = Some(Action::Seek(stop));
                    }
                    ui.label(
                        egui::RichText::new(state.counter)
                            .size(13.0)
                            .color(theme::DIM),
                    )
                    .on_hover_text(state.description);
                    let (previous, next, left, right) = if state.rtl {
                        (Icon::Right, Icon::Left, "→", "←")
                    } else {
                        (Icon::Left, Icon::Right, "←", "→")
                    };
                    if button(ui, previous, !state.at_start, &format!("Previous ({left})"))
                        .clicked()
                    {
                        action = Some(Action::Step(-1));
                    }
                    if button(ui, next, !state.at_end, &format!("Next ({right})")).clicked() {
                        action = Some(Action::Step(1));
                    }
                });
            });
    });
    action
}

fn seekbar(ui: &mut Ui, state: &Hotbar<'_>, width: f32) -> Option<usize> {
    let max = state.total.saturating_sub(1);
    if max == 0 {
        let (rect, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
        ui.painter().rect_filled(
            Rect::from_center_size(rect.center(), vec2(width, 4.0)),
            2,
            Color32::from_gray(0x4a),
        );
        return None;
    }
    let mut value = state.position.min(max);
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().slider_width = width;
            ui.spacing_mut().slider_rail_height = 4.0;
            ui.spacing_mut().interact_size.y = 22.0;
            let visuals = ui.visuals_mut();
            visuals.widgets.inactive.bg_fill = Color32::from_gray(0x4a);
            visuals.widgets.inactive.fg_stroke.color = theme::DIM;
            visuals.selection.bg_fill = theme::ACCENT;
            egui::Slider::new(&mut value, 0..=max)
                .smart_aim(false)
                .show_value(false)
                .trailing_fill(true)
                .ui(ui)
        })
        .inner
        .on_hover_text(state.description);
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_label(format!("Reading position — {}", state.description));
    });
    response.changed().then_some(value)
}

use egui::Widget as _;

fn button(ui: &mut Ui, icon: Icon, enabled: bool, name: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        vec2(30.0, 30.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name));
    if enabled && (response.hovered() || response.has_focus()) {
        ui.painter()
            .circle_filled(rect.center(), 14.0, theme::HOVER);
    }
    if response.has_focus() {
        ui.painter()
            .circle_stroke(rect.center(), 13.0, Stroke::new(1.0_f32, theme::ACCENT));
    }
    let color = if !enabled {
        Color32::from_gray(0x5a)
    } else if response.hovered() {
        theme::TEXT
    } else {
        theme::DIM
    };
    paint(ui, icon, rect.center(), color, 1.0);
    response.on_hover_text(name)
}

fn paint(ui: &Ui, icon: Icon, center: Pos2, color: Color32, scale: f32) {
    let p = ui.painter();
    let at = |x, y| center + vec2(x, y) * scale;
    let stroke = Stroke::new(1.5 * scale, color);
    let line = |a, b| p.line_segment([a, b], stroke);
    match icon {
        Icon::Minus | Icon::Plus => {
            p.circle_stroke(center, 7.0 * scale, stroke);
            line(at(-3.5, 0.0), at(3.5, 0.0));
            if matches!(icon, Icon::Plus) {
                line(at(0.0, -3.5), at(0.0, 3.5));
            }
        }
        Icon::Left | Icon::Right => {
            let direction = if matches!(icon, Icon::Left) {
                -1.0
            } else {
                1.0
            };
            p.add(Shape::line(
                vec![
                    at(-2.5 * direction, -5.0),
                    at(2.5 * direction, 0.0),
                    at(-2.5 * direction, 5.0),
                ],
                stroke,
            ));
        }
        Icon::More => {
            for x in [-5.0, 0.0, 5.0] {
                p.circle_filled(at(x, 0.0), 1.35, color);
            }
        }
        Icon::Rotate => {
            let arc = (0..=24)
                .map(|i| {
                    let angle = -1.0 + i as f32 * 0.22;
                    at(6.35 * angle.cos(), 6.35 * angle.sin())
                })
                .collect::<Vec<_>>();
            p.add(Shape::line(arc, stroke));
            p.add(Shape::line(
                vec![at(0.0, -5.3), at(0.0, -8.0), at(-3.6, -6.0)],
                stroke,
            ));
        }
        Icon::Close => {
            line(at(-5.0, -5.0), at(5.0, 5.0));
            line(at(-5.0, 5.0), at(5.0, -5.0));
        }
        Icon::Minimize => {
            line(at(-5.0, 0.0), at(5.0, 0.0));
        }
        Icon::Maximize => {
            p.rect_stroke(
                Rect::from_two_pos(at(-5.0, -5.0), at(5.0, 5.0)),
                1,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
    }
}

pub fn menu_row(ui: &mut Ui, label: &str, shortcut: &str, selected: bool) -> Response {
    let text = format!("{} {label}", if selected { "✓" } else { "  " });
    let mut button = egui::Button::new(text).min_size(vec2(ui.available_width(), 27.0));
    if selected {
        button = button.fill(theme::SELECTED);
    }
    let response = ui.add(button);
    if !shortcut.is_empty() {
        ui.painter().text(
            response.rect.right_center() - vec2(9.0, 0.0),
            Align2::RIGHT_CENTER,
            shortcut,
            FontId::proportional(11.0),
            theme::DIM,
        );
    }
    response
}
