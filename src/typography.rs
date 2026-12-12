//! Proprietary fonts belong to the desktop, not our repository or archive.
//! Fontconfig substitutes missing families: accept only an exact family name.
use ab_glyph::{Font, FontRef};
use eframe::egui::{self, FontFamily, FontId};
use std::{io::Read, path::Path, process::Command, sync::Arc};

const SANS: &[u8] = include_bytes!("../assets/fonts/IBMPlexSans_400Regular.ttf");
const DISPLAY: &[u8] = include_bytes!("../assets/fonts/IBMPlexSans_700Bold.ttf");
const MONO: &[u8] = include_bytes!("../assets/fonts/DMMono_400Regular.ttf");
const UI_FAMILIES: &[&str] = &[
    "Suisse Int'l",
    "Söhne",
    "Graphik",
    "Neue Haas Grotesk Text Pro",
    "TT Hoves Pro",
    "SF Pro Text",
];
const TERM_FAMILIES: &[&str] = &[
    "Berkeley Mono",
    "MonoLisa",
    "PragmataPro Mono",
    "Operator Mono",
    "Input Mono",
];
const LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Faces {
    pub ui: String,
    pub mono: String,
}

fn valid(data: &[u8], mono: bool) -> bool {
    let Ok(face) = FontRef::try_from_slice(data) else {
        return false;
    };
    let width = face.h_advance_unscaled(face.glyph_id('M'));
    width > 0.
        && face.height_unscaled() > 0.
        && "MW0il #@".chars().all(|c| {
            let id = face.glyph_id(c);
            id.0 != 0 && (!mono || (face.h_advance_unscaled(id) - width).abs() < 0.5)
        })
}
fn read(path: &Path, mono: bool) -> Option<Vec<u8>> {
    let meta = path.metadata().ok()?;
    if !path.is_absolute() || !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= LIMIT && valid(&bytes, mono)).then_some(bytes)
}

fn installed(families: &[&str], mono: bool) -> Option<(String, Vec<u8>)> {
    let output = Command::new("/usr/bin/fc-match")
        .args(["-s", "-f", "%{family}\t%{file}\n", &families.join(",")])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let listing = String::from_utf8_lossy(&output.stdout);
    families.iter().find_map(|want| {
        listing.lines().find_map(|row| {
            let (names, path) = row.split_once('\t')?;
            if names
                .split(',')
                .any(|name| name.trim().eq_ignore_ascii_case(want))
            {
                read(Path::new(path), mono).map(|data| (want.to_string(), data))
            } else {
                None
            }
        })
    })
}

pub(super) fn load(ctx: &egui::Context) {
    let mut defs = egui::FontDefinitions::default();
    let mut resolve = |env: &str,
                       family: FontFamily,
                       fallback: &'static str,
                       bytes: &'static [u8],
                       known: &[&str]| {
        defs.font_data.insert(
            fallback.into(),
            Arc::new(egui::FontData::from_static(bytes)),
        );
        let stack = defs.families.entry(family.clone()).or_default();
        stack.insert(0, fallback.into());
        let mono = family == FontFamily::Monospace;
        let custom = std::env::var_os(env);
        let source = custom
            .as_ref()
            .and_then(|path| read(Path::new(path), mono))
            .map(|d| ("Custom".into(), d))
            .or_else(|| {
                if custom.is_none() {
                    installed(known, mono)
                } else {
                    None
                }
            });
        if let Some((name, data)) = source {
            defs.font_data
                .insert(env.into(), Arc::new(egui::FontData::from_owned(data)));
            stack.insert(0, env.into());
            name
        } else if custom.is_some() {
            format!("{fallback} (invalid override)")
        } else {
            fallback.into()
        }
    };
    let ui = resolve(
        "MARS_SSH_UI_FONT",
        FontFamily::Proportional,
        "IBM Plex Sans",
        SANS,
        UI_FAMILIES,
    );
    let mono = resolve(
        "MARS_SSH_MONO_FONT",
        FontFamily::Monospace,
        "DM Mono",
        MONO,
        TERM_FAMILIES,
    );
    let mut titles = defs.families[&FontFamily::Proportional].clone();
    if titles[0] == "IBM Plex Sans" {
        defs.font_data.insert(
            "Plex Bold".into(),
            Arc::new(egui::FontData::from_static(DISPLAY)),
        );
        titles.insert(0, "Plex Bold".into());
    }
    defs.families
        .insert(FontFamily::Name("Display".into()), titles);
    ctx.set_fonts(defs);
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("faces"), Faces { ui, mono }));
}
pub(super) fn faces(ctx: &egui::Context) -> Option<Faces> {
    ctx.data(|d| d.get_temp::<Faces>(egui::Id::new("faces")))
}
pub(super) fn title(ctx: &egui::Context, size: f32) -> FontId {
    if faces(ctx).is_some() {
        FontId::new(size, FontFamily::Name("Display".into()))
    } else {
        FontId::proportional(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_damaged_and_proportional_terminal_fonts() {
        assert!(!valid(&[0, 1, 0, 0], false));
        assert!(valid(MONO, true));
        assert!(valid(SANS, false));
        assert!(valid(DISPLAY, false));
        assert!(!valid(SANS, true));
        assert!(read(Path::new("/dev/zero"), true).is_none());
    }
    #[test]
    fn unknown_commercial_face_never_claims_a_fontconfig_substitute() {
        assert!(installed(&["Mars SSH: nonexistent 0000"], true).is_none());
    }
}
