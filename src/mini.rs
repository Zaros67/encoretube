//! Mini-lecteur : petite fenêtre toujours au premier plan (pochette, titre, commandes).
//! Fenêtre indépendante : elle continue de se mettre à jour même quand la fenêtre
//! principale est cachée dans la zone de notification.

use crate::player::{Cmd, Shared};
use crate::ui_kit::{self as k, Icon, TEXT, TEXT_2, TEXT_WEAK};
use eframe::egui::{self, Color32, Rect, Sense, Stroke, TextureHandle, TextureOptions};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

/// Mini-lecteur ouvert (source de vérité partagée entre les fenêtres et le lecteur)
pub static OPEN: AtomicBool = AtomicBool::new(false);
/// Demande de réafficher la fenêtre principale (bouton « agrandir »)
pub static SHOW_MAIN: AtomicBool = AtomicBool::new(false);

pub fn id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("ytm-mini")
}

type ArtSlot = Mutex<Option<(String, Option<(TextureHandle, Color32)>)>>;

pub struct Mini {
    shared: Arc<Mutex<Shared>>,
    tx: Mutex<Sender<Cmd>>,
    art: ArtSlot,
}

impl Mini {
    pub fn new(shared: Arc<Mutex<Shared>>, tx: Sender<Cmd>) -> Arc<Self> {
        Arc::new(Self { shared, tx: Mutex::new(tx), art: Mutex::new(None) })
    }

    pub fn builder(icon: Arc<egui::IconData>) -> egui::ViewportBuilder {
        egui::ViewportBuilder::default()
            .with_title("EncoreTube")
            .with_inner_size([380.0, 96.0])
            .with_resizable(false)
            .with_decorations(false)
            .with_always_on_top()
            .with_icon(icon)
    }

    fn send(&self, c: Cmd) {
        let _ = self.tx.lock().unwrap().send(c);
    }

    /// Pochette du titre en cours (chargée à part, une seule texture)
    fn art_for(self: &Arc<Self>, ctx: &egui::Context, id: &str) -> Option<(TextureHandle, Color32)> {
        let mut slot = self.art.lock().unwrap();
        match &*slot {
            Some((cur, a)) if cur == id => a.clone(),
            _ => {
                *slot = Some((id.to_string(), None));
                let (ctx, id, me) = (ctx.clone(), id.to_string(), self.clone());
                std::thread::spawn(move || {
                    if let Some((img, color)) = crate::thumbs::fetch_art(&id) {
                        let tex = ctx.load_texture(format!("mini:{id}"), img, TextureOptions::LINEAR);
                        let mut s = me.art.lock().unwrap();
                        if s.as_ref().is_some_and(|(cur, _)| *cur == id) {
                            *s = Some((id, Some((tex, color))));
                        }
                        ctx.request_repaint_of(self::id());
                    }
                });
                None
            }
        }
    }

    pub fn ui(self: &Arc<Self>, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) {
            OPEN.store(false, Ordering::Relaxed);
            return;
        }
        let st = self.shared.lock().unwrap().clone();
        let track = st.index.and_then(|i| st.queue.get(i)).cloned();
        let art = track.as_ref().and_then(|t| self.art_for(&ctx, &t.id));
        let color = art.as_ref().map(|a| a.1).unwrap_or_else(k::accent);

        egui::CentralPanel::no_frame().show(ui, |ui| {
            let rect = ui.max_rect();
            // Toute la fenêtre sert de poignée pour la déplacer
            let bg = ui.interact(rect, ui.scope_id().with("mini-drag"), Sense::click_and_drag());
            if bg.drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            let p = ui.painter();
            p.rect_filled(rect, 0.0, k::BG);
            p.rect_filled(rect, 0.0, color.gamma_multiply(0.16));
            p.rect_stroke(rect, 0.0, Stroke::new(1.0, color.gamma_multiply(0.45)), egui::StrokeKind::Inside);

            let cover = Rect::from_min_size(rect.min + egui::vec2(12.0, 12.0), egui::vec2(72.0, 72.0));
            match &art {
                Some((tex, _)) => {
                    egui::Image::new(tex).corner_radius(8.0).paint_at(ui, cover);
                }
                None => {
                    ui.painter().rect_filled(cover, 8.0, k::SURFACE_2);
                }
            }

            let x = cover.right() + 12.0;
            let text_w = rect.right() - x - 118.0;
            let (title, artist) = track.as_ref().map(|t| (t.title.as_str(), t.artist.as_str())).unwrap_or((crate::i18n::tr("Rien en lecture"), ""));
            let g = k::truncated(ui, title, k::bold(13.5), TEXT, text_w);
            ui.painter().galley(egui::pos2(x, rect.top() + 24.0), g, TEXT);
            let g = k::truncated(ui, artist, k::regular(12.0), TEXT_2, text_w);
            ui.painter().galley(egui::pos2(x, rect.top() + 44.0), g, TEXT_2);

            // Progression
            if st.dur > 0.0 {
                let bar = Rect::from_min_size(egui::pos2(x, rect.bottom() - 20.0), egui::vec2(rect.right() - x - 14.0, 3.0));
                ui.painter().rect_filled(bar, 2.0, Color32::from_white_alpha(30));
                let f = (st.pos / st.dur).clamp(0.0, 1.0) as f32;
                ui.painter().rect_filled(Rect::from_min_size(bar.min, egui::vec2(bar.width() * f, 3.0)), 2.0, color);
            }

            // Commandes
            let cy = rect.top() + 40.0;
            let btn = |ui: &mut egui::Ui, cx: f32, size: f32, salt: &str| {
                let r = Rect::from_center_size(egui::pos2(cx, cy), egui::vec2(size, size));
                (r, ui.interact(r, ui.scope_id().with(("mini", salt)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand))
            };
            let right = rect.right();
            let (pr, prev) = btn(ui, right - 96.0, 28.0, "prev");
            let (plr, play) = btn(ui, right - 62.0, 34.0, "play");
            let (nr, next) = btn(ui, right - 28.0, 28.0, "next");
            let p = ui.painter();
            k::paint_icon_at(p, pr.shrink(8.0), Icon::Prev, if prev.hovered() { TEXT } else { TEXT_WEAK });
            p.circle_filled(plr.center(), 17.0, if play.hovered() { Color32::from_rgb(225, 226, 230) } else { TEXT });
            let inner = plr.shrink(11.0);
            let inner = if st.paused { inner.translate(egui::vec2(1.0, 0.0)) } else { inner };
            k::paint_icon_at(p, inner, if st.paused || track.is_none() { Icon::Play } else { Icon::Pause }, Color32::from_rgb(10, 10, 12));
            k::paint_icon_at(p, nr.shrink(8.0), Icon::Next, if next.hovered() { TEXT } else { TEXT_WEAK });
            if prev.clicked() {
                self.send(Cmd::Prev);
            }
            if play.clicked() {
                self.send(Cmd::TogglePause);
            }
            if next.clicked() {
                self.send(Cmd::Next);
            }

            // Coin haut droit : agrandir (retour à la grande fenêtre) et fermer
            let er = Rect::from_center_size(egui::pos2(right - 38.0, rect.top() + 13.0), egui::vec2(16.0, 16.0));
            let cr = Rect::from_center_size(egui::pos2(right - 16.0, rect.top() + 13.0), egui::vec2(16.0, 16.0));
            // Zones cliquables de 22 × 20 px autour d'icônes dessinées sur 16 px (elles se touchent sans se chevaucher)
            let hit = egui::vec2(3.0, 2.0);
            let expand = ui.interact(er.expand2(hit), ui.scope_id().with(("mini", "expand")), Sense::click()).on_hover_text(crate::i18n::tr("Ouvrir EncoreTube"));
            let close = ui.interact(cr.expand2(hit), ui.scope_id().with(("mini", "close")), Sense::click()).on_hover_text(crate::i18n::tr("Fermer"));
            let p = ui.painter();
            k::paint_icon_at(p, er.shrink(2.0), Icon::Mini, if expand.hovered() { TEXT } else { TEXT_WEAK });
            k::paint_icon_at(p, cr.shrink(3.5), Icon::Close, if close.hovered() { TEXT } else { TEXT_WEAK });
            if expand.clicked() {
                SHOW_MAIN.store(true, Ordering::Relaxed);
                OPEN.store(false, Ordering::Relaxed);
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
            if close.clicked() {
                OPEN.store(false, Ordering::Relaxed);
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        });
        if !st.paused && track.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
    }
}
