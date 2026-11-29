use egui::{
    Context, CursorIcon, Id, Order, Pos2, Rect, ResizeDirection as Direction, Sense, Vec2,
    ViewportCommand, pos2, vec2,
};

pub const MIN_SIZE: Vec2 = vec2(340.0, 290.0);

#[derive(Default)]
pub struct Frame {
    start: Option<(Pos2, Rect)>,
}

impl Frame {
    pub fn show(&mut self, ctx: &Context, screen: Rect) {
        if ctx.input(|i| {
            i.viewport().fullscreen.unwrap_or(false) || i.viewport().maximized.unwrap_or(false)
        }) {
            self.start = None;
            return;
        }
        let grab = 6.0;
        let top = screen.top();
        let bottom = screen.bottom();
        let left = screen.left();
        let right = screen.right();
        let zones = [
            (Direction::North, 0.0, -1.0, CursorIcon::ResizeVertical),
            (Direction::South, 0.0, 1.0, CursorIcon::ResizeVertical),
            (Direction::West, -1.0, 0.0, CursorIcon::ResizeHorizontal),
            (Direction::East, 1.0, 0.0, CursorIcon::ResizeHorizontal),
            (Direction::NorthWest, -1.0, -1.0, CursorIcon::ResizeNwSe),
            (Direction::NorthEast, 1.0, -1.0, CursorIcon::ResizeNeSw),
            (Direction::SouthWest, -1.0, 1.0, CursorIcon::ResizeNeSw),
            (Direction::SouthEast, 1.0, 1.0, CursorIcon::ResizeNwSe),
        ];
        let limits = |axis: f32, min, max| {
            if axis == -1.0 {
                (min, min + grab)
            } else if axis == 1.0 {
                (max - grab, max)
            } else {
                (min + grab, max - grab)
            }
        };
        for (i, (direction, x, y, cursor)) in zones.into_iter().enumerate() {
            let (l, r) = limits(x, left, right);
            let (t, b) = limits(y, top, bottom);
            let rect = Rect::from_min_max(pos2(l, t), pos2(r, b));
            egui::Area::new(Id::new(("resize", i)))
                .order(Order::Foreground)
                .fixed_pos(rect.min)
                .default_size(rect.size())
                .fade_in(false)
                .movable(false)
                .interactable(false)
                .show(ctx, |ui| {
                    let response = ui
                        .allocate_exact_size(rect.size(), Sense::drag())
                        .1
                        .on_hover_cursor(cursor);
                    if cfg!(target_os = "macos") {
                        let pointer =
                            ctx.input(|i| i.pointer.interact_pos().zip(i.viewport().inner_rect));
                        if let Some((local, inner)) = pointer {
                            let global = inner.min + local.to_vec2();
                            if response.drag_started() {
                                self.start = Some((global, inner));
                            }
                            if response.dragged()
                                && let Some((initial, original)) = self.start
                            {
                                let delta = global - initial;
                                let size = (original.size() + delta * vec2(x, y)).max(MIN_SIZE);
                                let position = pos2(
                                    if x < 0.0 {
                                        original.right() - size.x
                                    } else {
                                        original.left()
                                    },
                                    if y < 0.0 {
                                        original.bottom() - size.y
                                    } else {
                                        original.top()
                                    },
                                );
                                if size != inner.size() {
                                    ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                                }
                                if position != inner.min {
                                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
                                }
                            }
                        }
                        if response.drag_stopped() {
                            self.start = None;
                        }
                    } else if response.drag_started() {
                        ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
                    }
                });
        }
    }
}
