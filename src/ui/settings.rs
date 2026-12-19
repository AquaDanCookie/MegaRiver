use crate::config::security::{
    decrypt_secret, encrypt_secret, hash_master_password, verify_master_password,
};
use crate::config::{
    AccentPreset, AppConfig, CornerStyle, DensityMode, MegaAccountConfig, ThemeMode,
    UiCustomization,
};
use crate::ui::theme::{resolve_accent, ThemeTokens};
use crate::ui::widgets::{checkbox, slider};
use crate::ui::FieldExt;
use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Appearance,
    Transfers,
    Accounts,
    Advanced,
}

#[derive(Default)]
pub struct AccountDraft {
    pub email: String,
    pub session_id: String,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct SecurityDraft {
    pub password_input: String,
    pub unlocked_password: Option<String>,
    pub status_msg: Option<String>,
}

/// Renders Settings (Appearance, Transfers, MEGA Accounts, Advanced). Returns true if config changed.
pub fn show_settings_view(
    ui: &mut egui::Ui,
    tab: &mut SettingsTab,
    cfg: &mut AppConfig,
    account_draft: &mut AccountDraft,
    security_draft: &mut SecurityDraft,
    tokens: &ThemeTokens,
) -> bool {
    let mut changed = false;

    ui.label(
        RichText::new("Settings")
            .size(20.0)
            .strong()
            .color(tokens.text_primary),
    );
    ui.add_space(10.0);

    ui.horizontal_wrapped(|ui| {
        for (target, label) in [
            (SettingsTab::Appearance, "Appearance"),
            (SettingsTab::Transfers, "Transfers"),
            (SettingsTab::Accounts, "MEGA Accounts"),
            (SettingsTab::Advanced, "Advanced"),
        ] {
            let selected = *tab == target;
            let btn = egui::Button::new(RichText::new(label).size(13.0).color(if selected {
                tokens.accent_fg
            } else {
                tokens.text_primary
            }))
            .fill(if selected {
                tokens.accent
            } else {
                tokens.surface
            })
            .stroke(Stroke::new(
                1.0_f32,
                if selected {
                    tokens.accent
                } else {
                    tokens.border
                },
            ))
            .corner_radius(CornerRadius::same(tokens.control_radius as u8));
            if ui.add(btn).clicked() {
                *tab = target;
            }
        }
    });

    ui.add_space(14.0);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| match *tab {
            SettingsTab::Appearance => {
                changed |= show_appearance_tab(ui, &mut cfg.ui, tokens);
            }
            SettingsTab::Transfers => {
                changed |= show_transfers_tab(ui, cfg, tokens);
            }
            SettingsTab::Accounts => {
                changed |= show_accounts_tab(ui, cfg, account_draft, security_draft, tokens);
            }
            SettingsTab::Advanced => {
                changed |= show_advanced_tab(ui, cfg, security_draft, tokens);
            }
        });

    changed
}

fn show_appearance_tab(
    ui: &mut egui::Ui,
    ui_cfg: &mut UiCustomization,
    tokens: &ThemeTokens,
) -> bool {
    let mut changed = false;

    card(ui, tokens, |ui| {
        ui.label(
            RichText::new("Theme & Accent")
                .size(14.5)
                .strong()
                .color(tokens.text_primary),
        );
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Mode:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            for (mode, label) in [(ThemeMode::Light, "Light"), (ThemeMode::Dark, "Dark")] {
                if ui
                    .selectable_label(ui_cfg.theme_mode == mode, label)
                    .clicked()
                {
                    ui_cfg.theme_mode = mode;
                    changed = true;
                }
            }
        });

        ui.add_space(10.0);
        ui.label(
            RichText::new("Accent color:")
                .size(13.0)
                .color(tokens.text_secondary),
        );
        ui.add_space(6.0);

        let is_dark = ui_cfg.theme_mode == ThemeMode::Dark;
        ui.horizontal_wrapped(|ui| {
            for preset in AccentPreset::PRESETS {
                let swatch = resolve_accent(preset, ui_cfg.custom_accent_rgb, is_dark);
                let selected = ui_cfg.accent_preset == preset;
                if accent_swatch(ui, swatch, preset.label(), selected, tokens) {
                    ui_cfg.accent_preset = preset;
                    changed = true;
                }
            }

            let custom_color = Color32::from_rgb(
                ui_cfg.custom_accent_rgb[0],
                ui_cfg.custom_accent_rgb[1],
                ui_cfg.custom_accent_rgb[2],
            );
            let mut rgb = [custom_color.r(), custom_color.g(), custom_color.b()];
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                ui_cfg.custom_accent_rgb = rgb;
                ui_cfg.accent_preset = AccentPreset::Custom;
                changed = true;
            }
            ui.label(
                RichText::new("Custom")
                    .size(12.5)
                    .color(tokens.text_secondary),
            );
        });
    });

    ui.add_space(12.0);

    card(ui, tokens, |ui| {
        ui.label(
            RichText::new("Layout & Surfaces")
                .size(14.5)
                .strong()
                .color(tokens.text_primary),
        );
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Row density:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            for d in [
                DensityMode::Compact,
                DensityMode::Standard,
                DensityMode::Comfortable,
            ] {
                if ui
                    .selectable_label(ui_cfg.density == d, d.label())
                    .clicked()
                {
                    ui_cfg.density = d;
                    changed = true;
                }
            }
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Corner radius:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            for c in [CornerStyle::Sharp, CornerStyle::Standard, CornerStyle::Soft] {
                if ui
                    .selectable_label(ui_cfg.corner_style == c, c.label())
                    .clicked()
                {
                    ui_cfg.corner_style = c;
                    changed = true;
                }
            }
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Text scale:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            if slider(
                ui,
                tokens,
                &mut ui_cfg.font_scale,
                0.85..=1.25,
                0.05,
                2,
                "x",
                "Text scale",
            )
            .changed()
            {
                changed = true;
            }
        });

        ui.add_space(8.0);
        if checkbox(
            ui,
            tokens,
            &mut ui_cfg.show_speed_graph,
            "Show 60s speed graph in sidebar",
        )
        .changed()
        {
            changed = true;
        }

        ui.add_space(10.0);
        if ui.button("Reset Appearance to Defaults").clicked() {
            *ui_cfg = UiCustomization::default();
            changed = true;
        }
    });

    changed
}

fn show_transfers_tab(ui: &mut egui::Ui, cfg: &mut AppConfig, tokens: &ThemeTokens) -> bool {
    let mut changed = false;

    card(ui, tokens, |ui| {
        ui.label(
            RichText::new("Download & Upload Engine")
                .size(14.5)
                .strong()
                .color(tokens.text_primary),
        );
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Default download folder:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            let mut dir_str = cfg.download_dir.display().to_string();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut dir_str)
                        .field()
                        .desired_width(300.0),
                )
                .changed()
            {
                cfg.download_dir = std::path::PathBuf::from(dir_str);
                changed = true;
            }
            if ui.button("Browse").clicked() {
                if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                    cfg.download_dir = folder;
                    changed = true;
                }
            }
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Slots per download (parallel chunks):")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            if slider(
                ui,
                tokens,
                &mut cfg.slots_per_download,
                1..=16,
                1.0,
                0,
                "",
                "Slots per download",
            )
            .changed()
            {
                changed = true;
            }
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Max concurrent downloads:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            if slider(
                ui,
                tokens,
                &mut cfg.max_concurrent_downloads,
                1..=10,
                1.0,
                0,
                "",
                "Max concurrent downloads",
            )
            .changed()
            {
                changed = true;
            }
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Max concurrent uploads:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            if slider(
                ui,
                tokens,
                &mut cfg.max_concurrent_uploads,
                1..=6,
                1.0,
                0,
                "",
                "Max concurrent uploads",
            )
            .changed()
            {
                changed = true;
            }
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Download speed cap (KB/s, 0 = unlimited):")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            if ui
                .add(
                    egui::DragValue::new(&mut cfg.download_speed_limit_kbps)
                        .range(0..=500_000)
                        .speed(64),
                )
                .changed()
            {
                changed = true;
            }
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Upload speed cap (KB/s, 0 = unlimited):")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            if ui
                .add(
                    egui::DragValue::new(&mut cfg.upload_speed_limit_kbps)
                        .range(0..=500_000)
                        .speed(64),
                )
                .changed()
            {
                changed = true;
            }
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Local media stream port:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            if ui
                .add(egui::DragValue::new(&mut cfg.stream_port).range(1024..=65535))
                .changed()
            {
                changed = true;
            }
        });

        ui.add_space(6.0);
        if checkbox(
            ui,
            tokens,
            &mut cfg.verify_file_mac,
            "Verify MEGA file integrity metadata",
        )
        .changed()
        {
            changed = true;
        }
        if checkbox(
            ui,
            tokens,
            &mut cfg.persist_queue,
            "Save and restore transfer queue across restarts",
        )
        .changed()
        {
            changed = true;
        }
    });

    changed
}

fn show_accounts_tab(
    ui: &mut egui::Ui,
    cfg: &mut AppConfig,
    draft: &mut AccountDraft,
    security: &mut SecurityDraft,
    tokens: &ThemeTokens,
) -> bool {
    let mut changed = false;

    card(ui, tokens, |ui| {
        ui.label(
            RichText::new("Configured MEGA Accounts")
                .size(14.5)
                .strong()
                .color(tokens.text_primary),
        );
        ui.label(
            RichText::new("Public MEGA downloads work without an account. Add one or more MEGA session IDs for encrypted uploads.")
                .size(12.5)
                .color(tokens.text_secondary),
        );
        ui.add_space(10.0);

        if cfg.accounts.is_empty() {
            ui.label(
                RichText::new("No MEGA accounts added yet.")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
        } else {
            let mut remove_idx = None;
            for (idx, acc) in cfg.accounts.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(&acc.email)
                            .strong()
                            .color(tokens.text_primary),
                    );
                    let state_lbl = match acc.session_id.as_deref() {
                        Some(s) if s.starts_with("enc:") => "Encrypted session (Master Password)",
                        Some(_) => "Session configured",
                        None => "No session",
                    };
                    ui.label(
                        RichText::new(state_lbl)
                            .size(12.0)
                            .color(tokens.text_secondary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Remove").clicked() {
                            remove_idx = Some(idx);
                        }
                    });
                });
                ui.add_space(4.0);
            }
            if let Some(i) = remove_idx {
                cfg.accounts.remove(i);
                changed = true;
            }
        }

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(10.0);

        ui.label(
            RichText::new("Add an account")
                .size(13.5)
                .strong()
                .color(tokens.text_primary),
        );
        ui.add_space(8.0);
        let field_width = ui.available_width().min(460.0);

        ui.label(
            RichText::new("Email")
                .size(12.5)
                .color(tokens.text_secondary),
        );
        ui.add_space(2.0);
        ui.add(
            egui::TextEdit::singleline(&mut draft.email)
                .field()
                .desired_width(field_width)
                .hint_text("you@example.com"),
        );
        ui.add_space(10.0);

        ui.label(
            RichText::new("Session ID (sid)")
                .size(12.5)
                .color(tokens.text_secondary),
        );
        ui.add_space(2.0);
        ui.add(
            egui::TextEdit::singleline(&mut draft.session_id)
                .field()
                .desired_width(field_width)
                .password(true)
                .hint_text("Paste the sid from a logged-in MEGA session"),
        );
        ui.add_space(12.0);

        if ui.button("Add Account").clicked() {
            if draft.email.trim().is_empty() || draft.session_id.trim().is_empty() {
                draft.error = Some("Enter both an email label and a MEGA session ID.".into());
            } else {
                let stored_sid = if let Some(ref mp) = security.unlocked_password {
                    encrypt_secret(draft.session_id.trim(), mp)
                        .unwrap_or_else(|_| draft.session_id.trim().to_string())
                } else {
                    draft.session_id.trim().to_string()
                };
                cfg.accounts.push(MegaAccountConfig {
                    email: draft.email.trim().to_string(),
                    session_id: Some(stored_sid),
                    master_key_b64: None,
                });
                draft.email.clear();
                draft.session_id.clear();
                draft.error = None;
                changed = true;
            }
        }
        if let Some(ref err) = draft.error {
            ui.add_space(4.0);
            ui.label(RichText::new(err).size(12.0).color(tokens.danger));
        }
    });

    changed
}

fn show_advanced_tab(
    ui: &mut egui::Ui,
    cfg: &mut AppConfig,
    security: &mut SecurityDraft,
    tokens: &ThemeTokens,
) -> bool {
    let mut changed = false;

    // Clipboard monitor
    card(ui, tokens, |ui| {
        ui.label(
            RichText::new("Clipboard Monitor")
                .size(14.5)
                .strong()
                .color(tokens.text_primary),
        );
        ui.add_space(6.0);
        if checkbox(
            ui,
            tokens,
            &mut cfg.clipboard_monitor,
            "Watch clipboard for MEGA and MegaCrypter links",
        )
        .changed()
        {
            changed = true;
        }
        if checkbox(
            ui,
            tokens,
            &mut cfg.auto_start_clipboard_links,
            "Auto-queue detected clipboard links immediately (skip confirmation modal)",
        )
        .changed()
        {
            changed = true;
        }
    });

    ui.add_space(12.0);

    // Custom Proxy (global non-SmartProxy)
    card(ui, tokens, |ui| {
        ui.label(
            RichText::new("Global Custom Proxy (Non-SmartProxy)")
                .size(14.5)
                .strong()
                .color(tokens.text_primary),
        );
        ui.label(
            RichText::new("Route MEGA API calls and direct connections through a single fixed HTTP or SOCKS5 proxy.")
                .size(12.5)
                .color(tokens.text_secondary),
        );
        ui.add_space(8.0);
        if checkbox(
            ui,
            tokens,
            &mut cfg.custom_proxy.enabled,
            "Enable global custom proxy",
        )
        .changed()
        {
            changed = true;
        }
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Proxy URL:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            if ui
                .add(
                    egui::TextEdit::singleline(&mut cfg.custom_proxy.proxy_url)
                        .field()
                        .desired_width(340.0)
                        .hint_text("socks5://127.0.0.1:9050 or http://user:pass@host:port"),
                )
                .changed()
            {
                changed = true;
            }
        });
    });

    ui.add_space(12.0);

    // Master Password protection
    card(ui, tokens, |ui| {
        ui.label(
            RichText::new("Master Password")
                .size(14.5)
                .strong()
                .color(tokens.text_primary),
        );
        ui.label(
            RichText::new("Encrypt saved MEGA account sessions on disk with AES-128-CBC.")
                .size(12.5)
                .color(tokens.text_secondary),
        );
        ui.add_space(8.0);

        let has_mp = cfg.master_password_hash.is_some();
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut security.password_input)
                    .field()
                    .desired_width(240.0)
                    .password(true)
                    .hint_text(if has_mp {
                        "Enter master password to unlock"
                    } else {
                        "Set new master password"
                    }),
            );

            if !has_mp {
                if ui.button("Enable Master Password").clicked() {
                    let pw = security.password_input.trim().to_string();
                    if pw.len() < 4 {
                        security.status_msg =
                            Some("Master password must be at least 4 characters.".into());
                    } else {
                        cfg.master_password_hash = Some(hash_master_password(&pw));
                        for acc in &mut cfg.accounts {
                            if let Some(ref sid) = acc.session_id {
                                if let Ok(enc) = encrypt_secret(sid, &pw) {
                                    acc.session_id = Some(enc);
                                }
                            }
                        }
                        security.unlocked_password = Some(pw);
                        security.password_input.clear();
                        security.status_msg =
                            Some("Master password enabled and sessions encrypted.".into());
                        changed = true;
                    }
                }
            } else {
                if security.unlocked_password.is_none() {
                    if ui.button("Unlock").clicked() {
                        if let Some(ref hash) = cfg.master_password_hash {
                            if verify_master_password(security.password_input.trim(), hash) {
                                security.unlocked_password =
                                    Some(security.password_input.trim().to_string());
                                security.password_input.clear();
                                security.status_msg =
                                    Some("Vault unlocked for this session.".into());
                            } else {
                                security.status_msg = Some("Incorrect master password.".into());
                            }
                        }
                    }
                } else if ui.button("Disable Master Password").clicked() {
                    if let Some(ref mp) = security.unlocked_password {
                        for acc in &mut cfg.accounts {
                            if let Some(ref sid) = acc.session_id {
                                if let Ok(plain) = decrypt_secret(sid, mp) {
                                    acc.session_id = Some(plain);
                                }
                            }
                        }
                    }
                    cfg.master_password_hash = None;
                    security.unlocked_password = None;
                    security.status_msg = Some("Master password removed.".into());
                    changed = true;
                }
            }
        });
        if let Some(ref msg) = security.status_msg {
            ui.add_space(4.0);
            ui.label(RichText::new(msg).size(12.0).color(tokens.text_secondary));
        }
    });

    ui.add_space(12.0);

    // Log file debugging
    card(ui, tokens, |ui| {
        ui.label(
            RichText::new("Diagnostic Log File")
                .size(14.5)
                .strong()
                .color(tokens.text_primary),
        );
        ui.add_space(6.0);
        if checkbox(
            ui,
            tokens,
            &mut cfg.enable_log_file,
            "Write proxy events, HTTP 509 rotations, and transfer logs to megariver.log",
        )
        .changed()
        {
            changed = true;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let log_path = AppConfig::log_path();
            ui.label(
                RichText::new(log_path.display().to_string())
                    .size(12.0)
                    .color(tokens.text_secondary),
            );
            if ui.button("Open Log File").clicked() {
                let _ = open::that(&log_path);
            }
        });
    });

    changed
}

fn accent_swatch(
    ui: &mut egui::Ui,
    color: Color32,
    label: &str,
    selected: bool,
    tokens: &ThemeTokens,
) -> bool {
    // Sized to the label so longer names like "MegaBasterd" don't run past the border.
    let font = egui::FontId::proportional(12.0);
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), tokens.text_primary)
        .size()
        .x;
    let width = (26.0 + text_w + 12.0).max(76.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
    let bg = if selected {
        tokens.surface_selected
    } else if resp.hovered() {
        tokens.surface_hover
    } else {
        tokens.bg
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(tokens.control_radius as u8), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(tokens.control_radius as u8),
        Stroke::new(
            if selected { 1.5_f32 } else { 1.0_f32 },
            if selected { color } else { tokens.border },
        ),
        egui::StrokeKind::Inside,
    );
    let dot_center = egui::pos2(rect.left() + 14.0, rect.center().y);
    ui.painter().circle_filled(dot_center, 6.0, color);
    ui.painter().text(
        egui::pos2(rect.left() + 26.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        tokens.text_primary,
    );
    resp.clicked()
}

fn card(ui: &mut egui::Ui, tokens: &ThemeTokens, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(tokens.surface)
        .stroke(Stroke::new(1.0_f32, tokens.border))
        .corner_radius(CornerRadius::same(tokens.card_radius as u8))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}
