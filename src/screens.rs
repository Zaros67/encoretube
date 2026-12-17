//! Intro animée à l'ouverture et petites aides d'interface.

use crate::i18n::tr;
use crate::ui_kit::{self, TEXT, TEXT_WEAK};
use eframe::egui::{self, Color32, Id, Order, Rect, Sense};
use std::time::Instant;

const HOLD: f32 = 1.9;
const FADE: f32 = 0.55;

pub struct Splash {
    start: Instant,
    logo: egui::TextureHandle,
    blob: egui::TextureHandle,
}

/// Taches de l'aurore : couleur, rayon (part de l'écran), vitesses et phases de dérive
const BLOBS: [(Color32, f32, f32, f32, f32); 4] = [
    (Color32::from_rgb(255, 77, 141), 0.62, 0.9, 1.3, 0.0),  // rose
    (Color32::from_rgb(139, 92, 255), 0.70, 1.1, 0.8, 2.1),  // violet
    (Color32::from_rgb(34, 211, 238), 0.55, 0.7, 1.2, 4.0),  // cyan
    (Color32::from_rgb(123, 63, 242), 0.50, 1.3, 1.0, 5.3),  // pourpre
];

/// Disque blanc au bord très doux, teinté à l'affichage : une tache d'aurore
fn make_blob(ctx: &egui::Context) -> egui::TextureHandle {
    let n = 128usize;
    let mut px = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        for x in 0..n {
            let dx = (x as f32 + 0.5) / n as f32 * 2.0 - 1.0;
            let dy = (y as f32 + 0.5) / n as f32 * 2.0 - 1.0;
            let d2 = (dx * dx + dy * dy).min(1.0);
            let a = (1.0 - d2).powi(2);
            px.extend_from_slice(&[255, 255, 255, (a * 255.0) as u8]);
        }
    }
    ctx.load_texture("splash-blob", egui::ColorImage::from_rgba_unmultiplied([n, n], &px), egui::TextureOptions::LINEAR)
}

fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn phase(t: f32, from: f32, to: f32) -> f32 {
    ease_out((t - from) / (to - from))
}

/// Aurore de la marque : l'icône écrasée à 5 px puis agrandie (flou gratuit)
pub fn make_aura(ctx: &egui::Context) -> egui::TextureHandle {
    let img = image::load_from_memory(include_bytes!("../assets/icon256.png")).expect("icône intégrée");
    let aura = img
        .resize_exact(5, 5, image::imageops::FilterType::Triangle)
        .resize_exact(64, 64, image::imageops::FilterType::CatmullRom)
        .to_rgba8();
    ctx.load_texture("aura", egui::ColorImage::from_rgba_unmultiplied([64, 64], aura.as_raw()), egui::TextureOptions::LINEAR)
}

impl Splash {
    pub fn new(ctx: &egui::Context) -> Self {
        let logo = image::load_from_memory(include_bytes!("../assets/icon256.png")).expect("icône intégrée").to_rgba8();
        let logo = ctx.load_texture(
            "splash-logo",
            egui::ColorImage::from_rgba_unmultiplied([logo.width() as usize, logo.height() as usize], logo.as_raw()),
            egui::TextureOptions::LINEAR,
        );
        Self { start: Instant::now(), logo, blob: make_blob(ctx) }
    }

    /// Dessine l'intro ; renvoie false quand elle est terminée
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        let t = self.start.elapsed().as_secs_f32();
        if t > HOLD + FADE {
            return false;
        }
        let out = 1.0 - phase(t, HOLD, HOLD + FADE);
        let rect = ctx.content_rect();
        let mut skip = false;
        egui::Area::new(Id::unique("splash"))
            .order(Order::Foreground)
            .fixed_pos(rect.min)
            .show(ctx, |ui| {
                let resp = ui.allocate_rect(rect, Sense::click());
                skip = resp.clicked();
                let p = ui.painter();
                let a = |x: f32| (x * out * 255.0) as u8;
                p.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(11, 7, 22, a(1.0)));

                // Aurore animée : quatre taches de couleur qui dérivent et se mélangent
                let full_uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                let big = rect.width().max(rect.height());
                let appear = phase(t, 0.0, 0.7);
                let tt = t + 3.0; // on démarre déjà « en mouvement »
                for (color, radius, sx, sy, ph) in BLOBS {
                    let c = rect.center()
                        + egui::vec2(
                            (tt * sx * 0.55 + ph).sin() * rect.width() * 0.26,
                            (tt * sy * 0.55 + ph * 1.3).cos() * rect.height() * 0.24,
                        );
                    let size = big * radius * (0.92 + 0.08 * (tt * 0.9 + ph).sin());
                    let r = Rect::from_center_size(c, egui::vec2(size, size));
                    let alpha = 0.62 * appear * out;
                    p.image(self.blob.id(), r, full_uv, color.gamma_multiply(alpha));
                }
                // Halo qui respire juste derrière l'icône
                let glow = 0.35 + 0.12 * (t * 2.4).sin();
                let halo = Rect::from_center_size(rect.center() - egui::vec2(0.0, 46.0), egui::vec2(380.0, 380.0));
                p.image(self.blob.id(), halo, full_uv, Color32::from_rgb(190, 140, 255).gamma_multiply(glow * appear * out));
                ui_kit::vertical_gradient(p, rect, Color32::from_black_alpha(a(0.10)), Color32::from_black_alpha(a(0.60)));

                // Logo : apparaît en montant légèrement
                let k = phase(t, 0.05, 0.75);
                let size = 132.0 * (0.84 + 0.16 * k);
                let center = rect.center() - egui::vec2(0.0, 46.0 + 14.0 * (1.0 - k));
                let logo_rect = Rect::from_center_size(center, egui::vec2(size, size));
                p.image(self.logo.id(), logo_rect, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::from_white_alpha(a(k)));

                // Titre et sous-titre
                let k2 = phase(t, 0.35, 0.85);
                p.text(
                    egui::pos2(rect.center().x, logo_rect.bottom() + 34.0 + 8.0 * (1.0 - k2)),
                    egui::Align2::CENTER_CENTER,
                    "EncoreTube",
                    ui_kit::bold(34.0),
                    TEXT.gamma_multiply(k2 * out),
                );
                let k3 = phase(t, 0.6, 1.05);
                p.text(
                    egui::pos2(rect.center().x, logo_rect.bottom() + 72.0),
                    egui::Align2::CENTER_CENTER,
                    tr("Ta musique, en toute légèreté"),
                    egui::FontId::proportional(15.0),
                    TEXT_WEAK.gamma_multiply(k3 * out),
                );
            });
        if skip && t < HOLD {
            // Clic : on passe directement au fondu de sortie
            self.start = Instant::now() - std::time::Duration::from_secs_f32(HOLD);
        }
        ctx.request_repaint();
        true
    }
}

/// Ouvre un dossier ou une adresse web avec le programme par défaut
pub fn open(target: &str) {
    let mut c = if cfg!(windows) {
        let mut c = std::process::Command::new("explorer");
        c.arg(target);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(target);
        c
    };
    let _ = c.spawn();
}
