use egui::{Color32 as C, FontData, FontDefinitions, FontFamily, Style, Visuals};

pub const CANVAS: C = C::from_gray(0x1c);
pub const CHROME: C = C::from_gray(0x24);
pub const HOVER: C = C::from_gray(0x34);
pub const TEXT: C = C::from_gray(0xe8);
pub const DIM: C = C::from_gray(0x9a);
pub const ACCENT: C = C::from_rgb(0xe0, 0x5f, 0xa8);
pub const SELECTED: C = C::from_rgb(0x8c, 0x3b, 0x68);

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in [
        ("Japanese", crate::fonts::JAPANESE),
        ("Symbols", crate::fonts::SYMBOLS),
        ("Emoji", crate::fonts::EMOJI),
    ] {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(bytes).into());
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push(name.into());
        }
    }
    ctx.set_fonts(fonts);
    let mut visuals = Visuals::dark();
    visuals.panel_fill = CANVAS;
    visuals.window_fill = CHROME;
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = SELECTED;
    visuals.selection.stroke.color = ACCENT;
    visuals.widgets.hovered.bg_fill = HOVER;
    visuals.widgets.active.bg_fill = HOVER;
    ctx.set_style(Style {
        visuals,
        animation_time: 0.0,
        ..Style::default()
    });
}
