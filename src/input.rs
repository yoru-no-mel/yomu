use egui::{Context, Key, Modifiers, Vec2};

#[derive(Clone, Copy)]
pub enum Command {
    Open,
    Contents,
    Menu,
    Fullscreen,
    Escape,
    Focus,
    Step(i8),
    Read { distance: f32, repeated: bool },
    Zoom(f32),
    Rotate,
    SelectAll,
    Copy,
}

pub struct Input {
    pub commands: Vec<Command>,
    pub wheel: Vec<Wheel>,
    pub zoom: f32,
    pub time: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WheelPhase {
    #[default]
    Unknown,
    Unphased,
    Began,
}

pub struct Wheel {
    pub delta: Vec2,
    pub discrete: bool,
    pub phase: WheelPhase,
}

pub fn read(ctx: &Context, in_control: bool, rtl: bool, phases: &[WheelPhase]) -> Input {
    ctx.input(|input| {
        let mut commands = Vec::new();
        for (key, command) in [
            (Key::F11, Command::Fullscreen),
            (Key::Escape, Command::Escape),
            (Key::Tab, Command::Focus),
        ] {
            if input.key_pressed(key) {
                commands.push(command);
            }
        }
        if input.modifiers.matches_logically(Modifiers::COMMAND) {
            if input.key_pressed(Key::O) {
                commands.push(Command::Open);
            }
            if input.key_pressed(Key::T) {
                commands.push(Command::Contents);
            }
        }
        if !in_control
            && input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: Key::A,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.matches_exact(Modifiers::COMMAND)
                )
            })
        {
            commands.push(Command::SelectAll);
        }
        if input
            .events
            .iter()
            .any(|event| matches!(event, egui::Event::Copy))
        {
            commands.push(Command::Copy);
        }
        if !in_control && !input.modifiers.command && !input.modifiers.alt {
            let next = if rtl { -1 } else { 1 };
            for event in &input.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    ..
                } = event
                    && let Some(distance) = match key {
                        Key::ArrowUp => Some(-48.0),
                        Key::ArrowDown => Some(48.0),
                        _ => None,
                    }
                {
                    commands.push(Command::Read {
                        distance,
                        repeated: *repeat,
                    });
                }
            }
            for (key, command) in [
                (Key::ArrowLeft, Command::Step(-next)),
                (Key::ArrowRight, Command::Step(next)),
                (Key::PageUp, Command::Step(-1)),
                (Key::PageDown, Command::Step(1)),
                (Key::Minus, Command::Zoom(-1.0)),
                (Key::Plus, Command::Zoom(1.0)),
                (Key::Equals, Command::Zoom(1.0)),
                (Key::R, Command::Rotate),
                (Key::F10, Command::Menu),
            ] {
                if input.key_pressed(key) {
                    commands.push(command);
                }
            }
        }
        let point_events = input
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        ..
                    }
                )
            })
            .count();
        // Ignore native metadata if the platform and egui delivered different batches.
        let mut phases = if point_events == phases.len() {
            phases
        } else {
            &[]
        }
        .iter()
        .copied();
        let mut wheel = Vec::new();
        let mut zoom = 1.0;
        for event in &input.events {
            match event {
                egui::Event::Zoom(factor) => zoom *= factor,
                egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                } => {
                    let phase = if *unit == egui::MouseWheelUnit::Point {
                        phases.next().unwrap_or_default()
                    } else {
                        WheelPhase::Unknown
                    };
                    let base = match unit {
                        egui::MouseWheelUnit::Point => *delta,
                        egui::MouseWheelUnit::Line => *delta * 28.0,
                        egui::MouseWheelUnit::Page => *delta * input.screen_rect().height(),
                    };
                    if modifiers.ctrl {
                        zoom *= (base.y * 0.007).exp();
                    } else {
                        wheel.push(Wheel {
                            delta: -base,
                            discrete: *unit != egui::MouseWheelUnit::Point,
                            phase,
                        });
                    }
                }
                _ => {}
            }
        }
        Input {
            commands,
            wheel,
            zoom: zoom.clamp(0.33, 3.0),
            time: input.time,
        }
    })
}

pub fn primary_shortcut(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}
