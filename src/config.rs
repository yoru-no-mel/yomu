use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io::Write, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "format", rename_all = "lowercase")]
pub enum Location {
    Pdf {
        page: usize,
        point: [f32; 2],
        alignment: [f32; 2],
        #[serde(default)]
        presentation: PdfPresentation,
    },
    Epub {
        item: String,
        node: String,
        offset: usize,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fit {
    #[default]
    Page,
    Width,
    Height,
    Actual,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PdfPresentation {
    pub fit: Fit,
    pub rotation: u8,
    pub scale: Option<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReadingTheme {
    #[default]
    Dark,
    Paper,
    Sepia,
}

impl ReadingTheme {
    pub fn colors(self) -> (egui::Color32, egui::Color32) {
        use egui::Color32 as C;
        match self {
            Self::Dark => (crate::theme::CANVAS, crate::theme::TEXT),
            Self::Paper => (C::from_rgb(247, 245, 239), C::from_rgb(39, 37, 34)),
            Self::Sepia => (C::from_rgb(239, 226, 196), C::from_rgb(66, 49, 34)),
        }
    }
}

pub const DEFAULT_FONT: f32 = 20.0;
pub const DEFAULT_WINDOW_SIZE: [f32; 2] = [970.0, 1000.0];

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    version: u32,
    pub font: f32,
    pub theme: ReadingTheme,
    pub pdf_continuous: bool,
    pub window_size: [f32; 2],
    pub locations: BTreeMap<String, Location>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            font: DEFAULT_FONT,
            theme: ReadingTheme::Dark,
            pdf_continuous: false,
            window_size: DEFAULT_WINDOW_SIZE,
            locations: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn path() -> Option<PathBuf> {
        let root = if cfg!(target_os = "macos") {
            PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support")
        } else if cfg!(target_os = "windows") {
            PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        } else {
            std::env::var_os("XDG_STATE_HOME")
                .map(PathBuf::from)
                .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?
        };
        Some(root.join("io.github.yoru-no-mel.yomu").join("reader.toml"))
    }

    pub fn load(path: Option<&std::path::Path>) -> Self {
        let Some(mut config) = path
            .and_then(|path| fs::read_to_string(path).ok())
            .and_then(|text| toml::from_str::<Self>(&text).ok())
            .filter(|config| config.version == 1)
        else {
            return Self::default();
        };
        config.font = if config.font.is_finite() {
            config.font.clamp(12.0, 48.0)
        } else {
            DEFAULT_FONT
        };
        let min_size = crate::chrome::frame::MIN_SIZE;
        let [width, height] = config.window_size;
        if width.is_finite() && height.is_finite() {
            config.window_size = [width.max(min_size.x), height.max(min_size.y)];
        } else {
            config.window_size = DEFAULT_WINDOW_SIZE;
        }
        config
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        let dir = path.parent().ok_or("Invalid application storage path")?;
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(toml::to_string(self)?.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }
}
