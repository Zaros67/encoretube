//! Vignettes et fonds flous : téléchargés uniquement quand ils sont visibles,
//! réduits côté CPU une seule fois, et limités en nombre pour garder une RAM basse.

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const THUMB: u32 = 96;
const BG: u32 = 48;
const MAX_TEXTURES: usize = 250;
const WORKERS: usize = 4;
/// Attente avant de redemander une image en échec
const RETRY: Duration = Duration::from_secs(45);

#[derive(Clone)]
pub struct Art {
    pub tex: TextureHandle,
    /// Couleur dominante, rendue vive (pour l'accent de l'interface)
    pub color: egui::Color32,
}

enum State {
    Loading,
    Ready(Art),
    Failed(Instant),
}

type Job = String; // "t:<id>" vignette, "b:<id>" fond flou

pub struct Thumbs {
    map: HashMap<String, (State, u64)>,
    frame: u64,
    jobs: Arc<(Mutex<Vec<Job>>, Condvar)>,
    rx: Receiver<(Job, Option<(ColorImage, egui::Color32)>)>,
}

impl Thumbs {
    pub fn new(ctx: &egui::Context) -> Self {
        let jobs: Arc<(Mutex<Vec<Job>>, Condvar)> = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let (tx, rx) = channel();
        for _ in 0..WORKERS {
            let (jobs, tx, ctx) = (jobs.clone(), tx.clone(), ctx.clone());
            std::thread::spawn(move || loop {
                let key = {
                    let (lock, cv) = &*jobs;
                    let mut q = lock.lock().unwrap();
                    while q.is_empty() {
                        q = cv.wait(q).unwrap();
                    }
                    q.pop().unwrap() // LIFO : les dernières demandées (visibles) d'abord
                };
                let img = fetch(&key);
                if tx.send((key, img)).is_err() {
                    return;
                }
                ctx.request_repaint();
            });
        }
        Self { map: HashMap::new(), frame: 0, jobs, rx }
    }

    /// À appeler une fois par image : récupère ce qui est prêt et libère les anciennes textures.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        while let Ok((key, img)) = self.rx.try_recv() {
            let state = match img {
                Some((img, color)) => State::Ready(Art { tex: ctx.load_texture(key.clone(), img, TextureOptions::LINEAR), color }),
                None => {
                    let failed = State::Failed(Instant::now());
                    ctx.request_repaint_after(RETRY + Duration::from_secs(1)); // sinon rien ne relance l'essai à l'arrêt
                    failed
                }
            };
            self.map.insert(key, (state, self.frame));
        }
        if self.map.len() > MAX_TEXTURES {
            // Jamais une vignette demandée à l'image précédente : elle serait retéléchargée aussitôt, sans fin
            let mut ages: Vec<(u64, String)> = self.map.iter().filter(|(_, (_, f))| f + 1 < self.frame).map(|(k, (_, f))| (*f, k.clone())).collect();
            ages.sort();
            for (_, k) in ages.into_iter().take(self.map.len() - MAX_TEXTURES) {
                self.map.remove(&k);
            }
        }
    }

    fn get(&mut self, key: String) -> Option<Art> {
        let frame = self.frame;
        if let Some((state, f)) = self.map.get_mut(&key) {
            *f = frame;
            match state {
                State::Ready(a) => return Some(a.clone()),
                State::Failed(at) if at.elapsed() >= RETRY => {} // redemandée ci-dessous
                _ => return None,
            }
        }
        self.map.insert(key.clone(), (State::Loading, frame));
        let (lock, cv) = &*self.jobs;
        let mut q = lock.lock().unwrap();
        q.push(key);
        // Défilement rapide : on oublie les plus anciennes demandes (plus visibles)
        if q.len() > 80 {
            let old = q.remove(0);
            self.map.remove(&old);
        }
        drop(q);
        cv.notify_one();
        None
    }

    pub fn thumb(&mut self, id: &str) -> Option<Art> {
        self.get(format!("t:{id}"))
    }

    /// Image à partir d'une adresse (pochettes d'albums, photos d'artistes)
    pub fn thumb_url(&mut self, url: &str) -> Option<Art> {
        self.get(format!("u:{url}"))
    }

    pub fn background(&mut self, id: &str) -> Option<Art> {
        self.get(format!("b:{id}"))
    }
}

/// Pochette d'un titre (carrée, avec sa couleur dominante), pour le mini-lecteur
pub fn fetch_art(id: &str) -> Option<(ColorImage, egui::Color32)> {
    fetch(&format!("t:{id}"))
}

fn download(url: &str) -> Option<Vec<u8>> {
    let mut resp = crate::tools::http_images().get(url).call().ok()?;
    resp.body_mut().read_to_vec().ok()
}

/// Image d'un titre (aussi gardée avec les téléchargements hors ligne)
pub fn fetch_jpg(id: &str) -> Option<Vec<u8>> {
    download(&format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"))
}

/// Vignette (t:) et fond flou (b:) viennent de la même image : un seul téléchargement,
/// même demandés au même moment. Les 8 dernières restent en mémoire (~15 Ko chacune).
fn shared_jpg(id: &str) -> Option<Vec<u8>> {
    type Cell = Arc<std::sync::OnceLock<Option<Vec<u8>>>>;
    static CELLS: Mutex<Vec<(String, Cell)>> = Mutex::new(Vec::new());
    let cell = {
        let mut cells = CELLS.lock().unwrap();
        match cells.iter().find(|(k, _)| k == id) {
            Some((_, c)) => c.clone(),
            None => {
                if cells.len() >= 8 {
                    cells.remove(0);
                }
                cells.push((id.to_string(), Cell::default()));
                cells[cells.len() - 1].1.clone()
            }
        }
    };
    // Le second demandeur attend ici la fin du téléchargement du premier
    let bytes = cell.get_or_init(|| fetch_jpg(id)).clone();
    if bytes.is_none() {
        // Échec : pas gardé, le prochain essai retéléchargera
        CELLS.lock().unwrap().retain(|(_, c)| !Arc::ptr_eq(c, &cell));
    }
    bytes
}

fn fetch(key: &str) -> Option<(ColorImage, egui::Color32)> {
    let (kind, id) = key.split_once(':')?;
    // mqdefault = 320x180 : la pochette est centrée, on garde le carré du milieu
    let img = if std::env::var("YTM_DEMO").is_ok() {
        demo_art(id)
    } else {
        // Titre gardé hors ligne : sa pochette est déjà sur le disque
        let saved = (kind != "u").then(|| std::fs::read(crate::config::base_dir().join("offline").join(format!("{id}.jpg"))).ok()).flatten();
        let bytes = match saved {
            Some(b) => b,
            None if kind == "u" => download(id)?,
            None => shared_jpg(id)?,
        };
        image::load_from_memory(&bytes).ok()?
    };
    let (w, h) = (img.width(), img.height());
    let side = w.min(h);
    let sq = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);

    let tiny = sq.resize_exact(4, 4, image::imageops::FilterType::Triangle).to_rgb8();
    let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
    for p in tiny.pixels() {
        r += p[0] as u32;
        g += p[1] as u32;
        b += p[2] as u32;
    }
    let color = crate::ui_kit::vivid(r as f32 / 16.0, g as f32 / 16.0, b as f32 / 16.0);
    let out = if kind == "b" {
        // Flou « gratuit » : on écrase à 5x5 puis on remonte en douceur
        sq.resize_exact(5, 5, image::imageops::FilterType::Triangle)
            .resize_exact(BG, BG, image::imageops::FilterType::CatmullRom)
            .to_rgba8()
    } else {
        sq.resize_exact(THUMB, THUMB, image::imageops::FilterType::Triangle).to_rgba8()
    };
    let (ow, oh) = (out.width() as usize, out.height() as usize);
    Some((ColorImage::from_rgba_unmultiplied([ow, oh], out.as_raw()), color))
}

/// Mode démo (captures d'écran) : pochette abstraite générée à partir de l'identifiant
fn demo_art(id: &str) -> image::DynamicImage {
    let h = id.bytes().fold(2166136261u32, |a, b| (a ^ b as u32).wrapping_mul(16777619));
    let hue = |k: u32| (h.rotate_left(k * 7) % 360) as f32;
    let rgb = |deg: f32, l: f32| {
        let c = (1.0 - (2.0 * l - 1.0).abs()) * 0.85;
        let x = c * (1.0 - ((deg / 60.0) % 2.0 - 1.0).abs());
        let m = l - c / 2.0;
        let (r, g, b) = match (deg / 60.0) as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        [(r + m) * 255.0, (g + m) * 255.0, (b + m) * 255.0]
    };
    let (a, b) = (rgb(hue(1), 0.55), rgb(hue(2), 0.35));
    let (cx, cy) = (0.3 + (h % 40) as f32 / 100.0, 0.3 + ((h >> 8) % 40) as f32 / 100.0);
    let n = 160u32;
    image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(n, n, |x, y| {
        let (fx, fy) = (x as f32 / n as f32, y as f32 / n as f32);
        let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
        let t = (d * 1.6).min(1.0);
        let ring = if ((d * 9.0).fract() - 0.5).abs() < 0.04 && h % 3 == 0 { 1.15 } else { 1.0 };
        image::Rgb([0, 1, 2].map(|i| ((a[i] * (1.0 - t) + b[i] * t) * ring).min(255.0) as u8))
    }))
}
