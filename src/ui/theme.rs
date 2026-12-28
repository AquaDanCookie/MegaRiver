use crate::config::{AccentPreset, ThemeMode, UiCustomization};
use egui::{Color32, CornerRadius, Margin, Shadow, Stroke, Style, Visuals};

pub const FIELD_MARGIN: Margin = Margin::symmetric(10, 8);

/// Smallest font size used anywhere, whatever the text scale.
const MIN_TEXT: f32 = 12.0;

#[derive(Debug, Clone, Copy)]
pub struct ThemeTokens {
    pub bg: Color32,
    pub sidebar_bg: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    /// Hover fill on the sidebar, whose background is darker than a card in the light theme.
    pub sidebar_hover: Color32,
    pub surface_selected: Color32,
    /// Menus, dialogs and messages, which float above the page.
    pub raised: Color32,
    /// Buttons, unticked checkboxes and other things to click. Also empty rails and bars.
    pub control: Color32,
    pub control_hover: Color32,
    /// Sunken areas: text fields, file trees, progress tracks.
    pub field: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    /// Fill color for buttons, selected tabs, progress and the speed line.
    pub accent: Color32,
    /// Accent for text, icons and outlines drawn on bg/sidebar/surface. Same hue as
    /// `accent`, shifted only as far as needed for 4.5:1, so bright fills that read
    /// well under white text (like MegaBasterd red) still give legible accent text.
    pub accent_text: Color32,
    pub accent_fg: Color32,
    pub accent_tint: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub card_radius: f32,
    pub control_radius: f32,
    pub row_padding: f32,
    pub item_spacing: f32,
    text_scale: f32,
}

impl ThemeTokens {
    pub fn from_customization(ui_cfg: &UiCustomization) -> Self {
        let is_dark = ui_cfg.theme_mode == ThemeMode::Dark;
        let text_scale = ui_cfg.text_scale.clamp(0.85, 1.35);
        let accent = resolve_accent(ui_cfg.accent_preset, ui_cfg.custom_accent_rgb, is_dark);
        let accent_fg = best_text_on(accent);
        let (bg, sidebar_bg, surface) = if is_dark {
            (
                Color32::from_rgb(22, 23, 26),
                Color32::from_rgb(28, 29, 33),
                Color32::from_rgb(36, 38, 43),
            )
        } else {
            (
                Color32::from_rgb(244, 242, 239),
                Color32::from_rgb(234, 231, 226),
                Color32::from_rgb(255, 255, 255),
            )
        };
        // Accent-tinted backgrounds: selected chips/tabs and selected rows. egui draws a
        // selected chip's text in the selection color (accent_text), so it must read there too.
        let (accent_tint, surface_selected) = if is_dark {
            (
                blend(sidebar_bg, accent, 0.18),
                blend(surface, accent, 0.16),
            )
        } else {
            (
                blend(sidebar_bg, accent, 0.14),
                blend(surface, accent, 0.12),
            )
        };
        let accent_text = readable_on(
            accent,
            &[bg, sidebar_bg, surface, accent_tint, surface_selected],
            is_dark,
        );

        if is_dark {
            Self {
                bg,
                sidebar_bg,
                surface,
                surface_hover: Color32::from_rgb(48, 51, 60),
                sidebar_hover: Color32::from_rgb(42, 45, 52),
                surface_selected,
                raised: Color32::from_rgb(43, 45, 51),
                control: Color32::from_rgb(56, 59, 68),
                control_hover: Color32::from_rgb(70, 74, 85),
                field: Color32::from_rgb(14, 15, 17),
                text_primary: Color32::from_rgb(241, 240, 238),
                text_secondary: Color32::from_rgb(168, 164, 158),
                accent,
                accent_text,
                accent_fg,
                accent_tint,
                success: Color32::from_rgb(90, 200, 140),
                warning: Color32::from_rgb(236, 178, 72),
                danger: Color32::from_rgb(240, 108, 100),
                card_radius: ui_cfg.corner_style.card_radius(),
                control_radius: ui_cfg.corner_style.control_radius(),
                row_padding: ui_cfg.density.row_padding(),
                item_spacing: ui_cfg.density.item_spacing(),
                text_scale,
            }
        } else {
            Self {
                bg,
                sidebar_bg,
                surface,
                surface_hover: Color32::from_rgb(237, 233, 227),
                sidebar_hover: Color32::from_rgb(222, 218, 211),
                surface_selected,
                raised: Color32::from_rgb(255, 255, 255),
                control: Color32::from_rgb(220, 214, 206),
                control_hover: Color32::from_rgb(205, 198, 188),
                field: Color32::from_rgb(230, 227, 221),
                text_primary: Color32::from_rgb(28, 27, 25),
                text_secondary: Color32::from_rgb(92, 88, 82),
                accent,
                accent_text,
                accent_fg,
                accent_tint,
                success: Color32::from_rgb(22, 128, 74),
                warning: Color32::from_rgb(158, 96, 8),
                danger: Color32::from_rgb(188, 42, 36),
                card_radius: ui_cfg.corner_style.card_radius(),
                control_radius: ui_cfg.corner_style.control_radius(),
                row_padding: ui_cfg.density.row_padding(),
                item_spacing: ui_cfg.density.item_spacing(),
                text_scale,
            }
        }
    }

    /// Font size at the chosen text scale. Never small enough to be hard to read.
    pub fn px(&self, size: f32) -> f32 {
        (size * self.text_scale).max(MIN_TEXT)
    }

    /// Height or width of something fixed that holds text, grown along with larger text.
    pub fn scaled(&self, length: f32) -> f32 {
        (length * self.text_scale.max(1.0)).round()
    }

    /// Fill of the chosen one of several buttons next to each other.
    pub fn chosen(&self) -> Color32 {
        blend(self.surface, self.accent, 0.42)
    }

    /// Lifts menus, dialogs and messages off the page below them.
    pub fn shadow(&self) -> Shadow {
        let dark = relative_luminance(self.surface) < 0.5;
        Shadow {
            offset: [0, 8],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(if dark { 130 } else { 50 }),
        }
    }

    /// Red text for the red-tinted fill of a hovered or pressed danger button.
    pub fn danger_on_tint(&self) -> Color32 {
        let tints = [0.18, 0.26, 0.32].map(|a| blend(self.surface, self.danger, a));
        let is_dark = relative_luminance(self.surface) < 0.5;
        readable_on(self.danger, &tints, is_dark)
    }

    /// Red text for menu entries and other plain buttons, hovered or not.
    pub fn danger_on_control(&self) -> Color32 {
        let fills = [self.raised, self.control, self.control_hover];
        let is_dark = relative_luminance(self.surface) < 0.5;
        readable_on(self.danger, &fills, is_dark)
    }

    /// Fill of a selected row or chip while the pointer is on it.
    pub fn selected_hover(&self) -> Color32 {
        shifted(self.surface_selected, self.text_secondary, 0.12)
    }

    pub fn apply_to_egui(&self, ctx: &egui::Context, ui_cfg: &UiCustomization) {
        let mut style = Style::default();
        // Always visible when there is more to see, instead of only on hover.
        style.spacing.scroll = egui::style::ScrollStyle {
            foreground_color: true,
            dormant_background_opacity: 0.0,
            active_background_opacity: 0.0,
            dormant_handle_opacity: 0.5,
            active_handle_opacity: 0.6,
            ..egui::style::ScrollStyle::thin()
        };
        let mut visuals = if ui_cfg.theme_mode == ThemeMode::Dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };

        visuals.panel_fill = self.bg;
        visuals.window_fill = self.raised;
        visuals.faint_bg_color = self.sidebar_bg;
        visuals.extreme_bg_color = self.field;
        // No override_text_color: egui applies it to placeholder (hint) text too, which then
        // looked exactly like typed text. Labels and typed text get text_primary from the
        // widget fg_stroke colors below; hints fall back to egui's dimmed weak_text_color.
        visuals.window_corner_radius = CornerRadius::same(self.card_radius as u8);
        visuals.window_stroke = Stroke::NONE;
        visuals.window_shadow = self.shadow();
        visuals.popup_shadow = self.shadow();

        // Visible keyboard focus indicator and selection accent (R-32).
        visuals.selection.bg_fill = self.accent_tint;
        visuals.selection.stroke = Stroke::new(1.5_f32, self.accent_text);
        visuals.hyperlink_color = self.accent_text;

        // Nothing has an outline: fills tell surfaces and controls apart. Only the widget
        // with the keyboard focus gets a ring, which egui takes from `active`.
        let radius = CornerRadius::same(self.control_radius as u8);
        visuals.menu_corner_radius = radius;
        let focus = Stroke::new(1.5_f32, self.accent_text);
        let w = &mut visuals.widgets;
        for (state, fill, outline) in [
            (&mut w.noninteractive, self.surface, Stroke::NONE),
            (&mut w.inactive, self.control, Stroke::NONE),
            (&mut w.hovered, self.control_hover, Stroke::NONE),
            (&mut w.active, self.control_hover, focus),
            (&mut w.open, self.control_hover, Stroke::NONE),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = outline;
            state.fg_stroke = Stroke::new(1.5_f32, self.text_primary);
            state.corner_radius = radius;
            state.expansion = 0.0;
        }

        style.visuals = visuals;
        style.spacing.item_spacing = egui::vec2(self.item_spacing, self.item_spacing);
        // Vertical padding matches FIELD_MARGIN so a button next to a text field is the same height.
        style.spacing.button_padding = egui::vec2(12.0, 8.0);
        style.spacing.window_margin = Margin::same(16);

        use egui::{FontFamily, FontId, TextStyle};
        style.text_styles = [
            (TextStyle::Small, 12.5, FontFamily::Proportional),
            (TextStyle::Body, 14.0, FontFamily::Proportional),
            (TextStyle::Button, 14.0, FontFamily::Proportional),
            (TextStyle::Heading, 20.0, FontFamily::Proportional),
            (TextStyle::Monospace, 13.0, FontFamily::Monospace),
        ]
        .into_iter()
        .map(|(style, size, family)| (style, FontId::new(self.px(size), family)))
        .collect();

        // One control height for text fields, buttons, dropdowns and chips, so a row that
        // mixes them lines up. A single-line field is one body text row plus FIELD_MARGIN
        // above and below; buttons and combo boxes use interact_size.y as their minimum.
        // Derived from the real font so it stays matched at every text scale.
        let body = style
            .text_styles
            .get(&egui::TextStyle::Body)
            .cloned()
            .unwrap_or_default();
        let body_row = ctx.fonts(|f| f.row_height(&body));
        style.spacing.interact_size.y = body_row + (FIELD_MARGIN.top + FIELD_MARGIN.bottom) as f32;
        // The dropdown arrow is icon_width tall (14 by default). At small text scales that is
        // taller than a text row and made dropdowns taller than the fields beside them.
        let icon = body_row.min(14.0);
        style.spacing.icon_width = icon;
        style.spacing.icon_width_inner = icon * (8.0 / 14.0);

        ctx.set_style(style);
    }
}

/// MegaBasterd's logo hue (#ED2314 in upstream's `pica_roja_big.png`), toned down to
/// 66% saturation / 45% lightness because the original read as too bright across a whole
/// UI. One color for the app icon, sidebar mark (black waves, 3.7:1) and accent fill;
/// white button text on it is 5.7:1.
pub const MEGABASTERD_RED: Color32 = Color32::from_rgb(190, 49, 39);

pub fn resolve_accent(preset: AccentPreset, custom_rgb: [u8; 3], is_dark: bool) -> Color32 {
    match preset {
        // Same fill in both themes, so buttons match the app icon either way.
        AccentPreset::MegaBasterd => MEGABASTERD_RED,
        AccentPreset::Coral => {
            if is_dark {
                Color32::from_rgb(240, 100, 88)
            } else {
                Color32::from_rgb(200, 50, 40)
            }
        }
        AccentPreset::Cobalt => {
            if is_dark {
                Color32::from_rgb(107, 158, 255)
            } else {
                Color32::from_rgb(37, 88, 184)
            }
        }
        AccentPreset::Teal => {
            if is_dark {
                Color32::from_rgb(74, 194, 184)
            } else {
                Color32::from_rgb(14, 111, 104)
            }
        }
        AccentPreset::Amber => {
            if is_dark {
                Color32::from_rgb(232, 155, 60)
            } else {
                Color32::from_rgb(154, 85, 0)
            }
        }
        AccentPreset::Plum => {
            if is_dark {
                Color32::from_rgb(198, 138, 224)
            } else {
                Color32::from_rgb(123, 59, 150)
            }
        }
        AccentPreset::Custom => Color32::from_rgb(custom_rgb[0], custom_rgb[1], custom_rgb[2]),
    }
}

/// Moves `color` toward white (dark theme) or black (light theme) in small steps until it
/// reaches 4.5:1 against every background in `backgrounds`.
pub fn readable_on(color: Color32, backgrounds: &[Color32], is_dark: bool) -> Color32 {
    let target = if is_dark {
        Color32::WHITE
    } else {
        Color32::BLACK
    };
    for step in 0..=100 {
        let c = blend(color, target, step as f32 / 100.0);
        if backgrounds.iter().all(|&b| contrast_ratio(c, b) >= 4.5) {
            return c;
        }
    }
    target
}

/// `fill` shifted by `amount` for a hovered or pressed button, keeping its text readable.
pub fn shifted(fill: Color32, text: Color32, amount: f32) -> Color32 {
    let toward = blend(fill, text, amount);
    if contrast_ratio(toward, text) >= 4.5 {
        return toward;
    }
    let away = if relative_luminance(text) > relative_luminance(fill) {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    blend(fill, away, amount)
}

pub fn blend(base: Color32, tint: Color32, alpha: f32) -> Color32 {
    let inv = 1.0 - alpha;
    Color32::from_rgb(
        (base.r() as f32 * inv + tint.r() as f32 * alpha) as u8,
        (base.g() as f32 * inv + tint.g() as f32 * alpha) as u8,
        (base.b() as f32 * inv + tint.b() as f32 * alpha) as u8,
    )
}

pub fn relative_luminance(c: Color32) -> f64 {
    fn channel(v: u8) -> f64 {
        let s = v as f64 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

pub fn contrast_ratio(a: Color32, b: Color32) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn best_text_on(bg: Color32) -> Color32 {
    let white = Color32::WHITE;
    let dark = Color32::from_rgb(18, 18, 20);
    if contrast_ratio(bg, white) >= contrast_ratio(bg, dark) {
        white
    } else {
        dark
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_themes_and_presets_meet_wcag_aa() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            for preset in AccentPreset::PRESETS {
                let mut cfg = UiCustomization::default();
                cfg.theme_mode = mode;
                cfg.accent_preset = preset;
                let t = ThemeTokens::from_customization(&cfg);

                assert!(
                    contrast_ratio(t.text_primary, t.bg) >= 4.5,
                    "Primary text contrast failed for {mode:?}/{preset:?}"
                );
                assert!(
                    contrast_ratio(t.text_secondary, t.surface) >= 4.5,
                    "Secondary text contrast failed for {mode:?}/{preset:?}"
                );
                assert!(
                    contrast_ratio(t.accent_fg, t.accent) >= 4.5,
                    "Accent button text contrast failed for {mode:?}/{preset:?}"
                );
                for fill in [t.accent, t.danger] {
                    let text = best_text_on(fill);
                    for amount in [0.16, 0.26] {
                        let hovered = shifted(fill, text, amount);
                        assert!(
                            contrast_ratio(text, hovered) >= 4.5 && hovered != fill,
                            "Hovered button failed for {mode:?}/{preset:?}"
                        );
                    }
                }
                assert!(
                    contrast_ratio(t.text_primary, t.chosen()) >= 4.5,
                    "Chosen button failed for {mode:?}/{preset:?}"
                );
                let tint = blend(t.surface, t.danger, 0.32);
                assert!(
                    contrast_ratio(t.danger_on_tint(), tint) >= 4.5,
                    "{mode:?} danger hover"
                );
                for bg in [
                    t.surface_hover,
                    t.sidebar_hover,
                    t.selected_hover(),
                    t.raised,
                    t.field,
                ] {
                    assert!(
                        contrast_ratio(t.text_primary, bg) >= 4.5
                            && contrast_ratio(t.text_secondary, bg) >= 4.5,
                        "Text on a hovered row failed for {mode:?}/{preset:?}"
                    );
                }
                for bg in [
                    t.bg,
                    t.sidebar_bg,
                    t.surface,
                    t.accent_tint,
                    t.surface_selected,
                ] {
                    assert!(
                        contrast_ratio(t.accent_text, bg) >= 4.5,
                        "Accent text contrast failed for {mode:?}/{preset:?}"
                    );
                }
            }
        }
    }
}
