//! The app's own fonts. egui only ships the light weight of Ubuntu, which is thin at small
//! sizes, so Regular and Medium come along, plus a font with the icons.

use egui::{Context, FontData, FontDefinitions, FontFamily, FontId};

const TEXT: &str = "Ubuntu";
const MEDIUM: &str = "Ubuntu Medium";
const ICONS: &str = "icons";

/// Adds the fonts unless they are there already. They can be used from the next frame on.
pub fn install(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    for (name, data) in [
        (
            TEXT,
            &include_bytes!("../../assets/fonts/Ubuntu-Regular.ttf")[..],
        ),
        (
            MEDIUM,
            include_bytes!("../../assets/fonts/Ubuntu-Medium.ttf"),
        ),
        (
            // Google's Material Icons Round, cut down to the icons in icons.rs.
            ICONS,
            include_bytes!("../../assets/fonts/material-icons-round.otf"),
        ),
    ] {
        let data = FontData::from_static(data);
        fonts.font_data.insert(name.into(), data.into());
    }
    let text = fonts.families.entry(FontFamily::Proportional).or_default();
    text.insert(0, TEXT.into());
    // The other fonts fill in characters that Ubuntu does not have.
    let mut medium = text.clone();
    medium.insert(0, MEDIUM.into());
    fonts.families.insert(named(MEDIUM), medium);
    // egui wants a font with a replacement character in every family.
    let icons = vec![ICONS.into(), TEXT.into()];
    fonts.families.insert(named(ICONS), icons);
    ctx.set_fonts(fonts);
}

fn named(name: &str) -> FontFamily {
    FontFamily::Name(name.into())
}

fn has(ctx: &Context, family: &FontFamily) -> bool {
    ctx.fonts(|f| f.families().contains(family))
}

/// Heavier font for headings and names.
pub fn medium(ctx: &Context, size: f32) -> FontId {
    // egui panics on a font it does not have yet.
    let family = Some(named(MEDIUM)).filter(|f| has(ctx, f));
    FontId::new(size, family.unwrap_or_default())
}

pub fn icons(ctx: &Context, size: f32) -> Option<FontId> {
    let family = Some(named(ICONS)).filter(|f| has(ctx, f))?;
    Some(FontId::new(size, family))
}
