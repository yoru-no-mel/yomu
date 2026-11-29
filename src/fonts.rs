use cosmic_text::{Fallback, PlatformFallback, fontdb};
use std::sync::{Arc, OnceLock};
use unicode_script::Script;

pub const JAPANESE: &[u8] = include_bytes!("../assets/fonts/japanese.ttf");
pub const SYMBOLS: &[u8] = include_bytes!("../assets/fonts/symbols.ttf");
pub const EMOJI: &[u8] = include_bytes!("../assets/fonts/emoji.ttf");

pub fn database() -> Arc<fontdb::Database> {
    static DATABASE: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
    Arc::clone(DATABASE.get_or_init(|| {
        let mut db = fontdb::Database::new();
        for font in [
            include_bytes!("../assets/fonts/serif.ttf").as_slice(),
            include_bytes!("../assets/fonts/italic.ttf").as_slice(),
            JAPANESE,
            include_bytes!("../assets/fonts/arabic.ttf").as_slice(),
            include_bytes!("../assets/fonts/hebrew.ttf").as_slice(),
            SYMBOLS,
            EMOJI,
        ] {
            db.load_font_source(fontdb::Source::Binary(Arc::new(font)));
        }
        db.set_serif_family("Noto Serif");
        db.set_sans_serif_family("Noto Sans JP");
        // Keep bundled fonts available offline and use local fonts for additional scripts.
        db.load_system_fonts();
        Arc::new(db)
    }))
}

pub struct ReaderFallback;

impl Fallback for ReaderFallback {
    fn common_fallback(&self) -> &[&'static str] {
        &[
            "Noto Sans Symbols 2",
            "Noto Emoji",
            "Noto Sans JP",
            "Noto Naskh Arabic",
            "Noto Sans Hebrew",
        ]
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        PlatformFallback.forbidden_fallback()
    }

    fn script_fallback(&self, script: Script, locale: &str) -> &[&'static str] {
        match script {
            Script::Han | Script::Hiragana | Script::Katakana => &["Noto Sans JP"],
            Script::Arabic => &["Noto Naskh Arabic"],
            Script::Hebrew => &["Noto Sans Hebrew"],
            _ => PlatformFallback.script_fallback(script, locale),
        }
    }
}
