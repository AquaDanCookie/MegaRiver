//! Streaming: turns links into addresses a video player can open.

use crate::services::Core;
use crate::services::UiEvent;
use crate::transfer::format_bytes;
use crate::ui::fonts;
use crate::ui::theme::ThemeTokens;
use crate::ui::widgets::{
    card, count, muted, page_end, page_title, primary_button, problem, section_title,
};
use crate::ui::FieldExt;
use egui::RichText;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct StreamingUi {
    links: String,
    /// `None` while links are being read.
    starting: Option<Arc<Mutex<Option<Result<usize, String>>>>>,
    error: Option<String>,
}

impl StreamingUi {
    pub fn show(&mut self, ui: &mut egui::Ui, core: &Arc<Core>, tokens: &ThemeTokens) {
        if let Some(slot) = &self.starting {
            let finished = slot.lock().unwrap().take();
            if let Some(result) = finished {
                self.starting = None;
                self.error = result.err();
            }
        }
        page_title(
            ui,
            tokens,
            "Streaming",
            "Play MEGA videos and audio in VLC, mpv or any other player without downloading them.",
        );
        let running = core.streams.is_running();
        let cfg = core.cfg();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card(ui, tokens, |ui| {
                    section_title(ui, tokens, "Links");
                    muted(
                        ui,
                        tokens,
                        "Paste file links. Parts named .part1-3, .part2-3 and so on play as one video.",
                    );
                    ui.add_enabled_ui(!running && self.starting.is_none(), |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("stream_links")
                            .max_height(160.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.links)
                                        .field()
                                        .desired_rows(4)
                                        .desired_width(f32::INFINITY)
                                        .hint_text("https://mega.nz/file/..."),
                                );
                            });
                    });
                    if let Some(e) = &self.error {
                        problem(ui, tokens, e);
                    }
                    ui.horizontal(|ui| {
                        if running {
                            if ui.button("Stop Streaming").clicked() {
                                core.streams.stop();
                            }
                        } else if self.starting.is_some() {
                            ui.spinner();
                            muted(ui, tokens, "Reading the links");
                        } else {
                            let ready = !self.links.trim().is_empty();
                            let start = primary_button(tokens, "Start Streaming");
                            if ui.add_enabled(ready, start).clicked() {
                                self.error = None;
                                let slot = Arc::new(Mutex::new(None));
                                self.starting = Some(Arc::clone(&slot));
                                let (core2, text) = (Arc::clone(core), self.links.clone());
                                core.spawn(async move {
                                    let result = core2.start_streams(&text).await;
                                    *slot.lock().unwrap() = Some(result);
                                    core2.repaint();
                                });
                            }
                        }
                        let route = match (&cfg.downloads.account, cfg.stream_smart_proxy) {
                            (Some(a), _) => format!("Uses the account {a}"),
                            (None, true) if cfg.smart_proxy.enabled => "Uses SmartProxy".into(),
                            _ => "Anonymous, direct connection".into(),
                        };
                        muted(ui, tokens, route);
                    });
                });
                if !running {
                    return;
                }
                ui.add_space(8.0);
                card(ui, tokens, |ui| {
                    let list = core.streams.streams.read().unwrap().clone();
                    section_title(ui, tokens, &count(list.len(), "stream"));
                    muted(
                        ui,
                        tokens,
                        format!(
                            "{}, {} sent, {} buffered. The addresses only work on this computer \
                             and change when streaming restarts.",
                            count(core.streams.readers.load(Ordering::Relaxed), "active reader"),
                            format_bytes(core.streams.served.load(Ordering::Relaxed)),
                            format_bytes(core.streams.buffered.load(Ordering::Relaxed)),
                        ),
                    );
                    for s in &list {
                        ui.add_space(8.0);
                        let title = RichText::new(&s.name).font(fonts::medium(ui.ctx(), tokens.px(14.0))).color(tokens.text_primary);
                        ui.add(egui::Label::new(title).truncate());
                        ui.horizontal(|ui| {
                            if ui.button("Copy Address").clicked() {
                                core.emit(UiEvent::Copy(s.url.clone(), "Address copied".into()));
                            }
                            if ui
                                .button("Open in Player")
                                .on_hover_text("Uses mpv or VLC, whichever is installed")
                                .clicked()
                            {
                                if let Err(e) = open_player(&s.url) {
                                    core.fail(e);
                                }
                            }
                            muted(ui, tokens, format_bytes(s.size));
                        });
                    }
                });
                page_end(ui);
            });
    }
}

fn open_player(url: &str) -> Result<(), String> {
    for (player, args) in [
        ("mpv", vec!["--force-window=immediate", url]),
        ("vlc", vec![url]),
        #[cfg(windows)]
        ("mpvnet", vec![url]),
        #[cfg(unix)]
        ("celluloid", vec![url]),
        #[cfg(unix)]
        ("haruna", vec![url]),
    ] {
        if crate::ui::outside::launch(player, &args) {
            return Ok(());
        }
    }
    Err("Install mpv or VLC, or paste the address into another player".into())
}
