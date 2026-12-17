//! Analyse d'un titre téléchargé, faite une seule fois juste après le téléchargement :
//! silences de début et de fin (pour un fondu enchaîné sans trou) et volume moyen
//! (pour égaliser le volume entre les titres).

use rodio::{Decoder, Source};
use std::path::Path;

/// Fenêtres de 50 ms
const WIN: f64 = 0.05;
/// En dessous de ce niveau (≈ −48 dBFS), on considère que c'est du silence
const SILENCE: f32 = 0.004;
/// Niveau moyen visé (dBFS RMS, hors silences)
const TARGET_DB: f32 = -17.0;

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Analysis {
    /// Silence au début (s), 0 si négligeable
    pub lead: f64,
    /// Fin réelle du son (s) si le titre se termine par un long silence
    pub end: Option<f64>,
    /// Gain à appliquer pour égaliser le volume (linéaire)
    pub gain: f32,
    /// Tempo détecté (battements par minute), si le rythme est assez net
    pub bpm: Option<f32>,
    /// Position du premier temps (s) : les temps tombent à beat + k × 60 / bpm
    pub beat: f64,
}

impl Default for Analysis {
    fn default() -> Self {
        Self { lead: 0.0, end: None, gain: 1.0, bpm: None, beat: 0.0 }
    }
}

pub fn analyze(path: &Path) -> Analysis {
    analyze_inner(path).unwrap_or_default()
}

#[allow(clippy::unnecessary_cast)] // Sample peut être f64 selon les options de rodio
fn analyze_inner(path: &Path) -> Option<Analysis> {
    let dec = Decoder::try_from(std::fs::File::open(path).ok()?).ok()?;
    let ch = dec.channels().get() as usize;
    let sr = dec.sample_rate().get() as f64;
    let per_win = ((sr * WIN) as usize * ch).max(1);

    let (mut sum, mut n, mut peak) = (0f64, 0usize, 0f32);
    let mut wins: Vec<f32> = Vec::with_capacity(6000);
    // Tempo : énergie des basses (grosse caisse) par tranches de HOP échantillons
    let mut tempo = TempoEnv::new(sr);
    let (mut frame_sum, mut c) = (0f32, 0usize);
    for s in dec {
        let s = s as f32;
        sum += (s * s) as f64;
        peak = peak.max(s.abs());
        n += 1;
        if n == per_win {
            wins.push((sum / n as f64).sqrt() as f32);
            sum = 0.0;
            n = 0;
        }
        frame_sum += s;
        c += 1;
        if c == ch {
            tempo.push(frame_sum / ch as f32);
            frame_sum = 0.0;
            c = 0;
        }
    }
    if wins.len() < 20 {
        return None;
    }
    let total = wins.len() as f64 * WIN;
    let first = wins.iter().position(|&r| r > SILENCE)?;
    let last = wins.iter().rposition(|&r| r > SILENCE)?;

    // Silence d'ouverture : coupé à partir de 0,25 s, jamais plus de 8 s
    let lead = first as f64 * WIN;
    let lead = if (0.25..=8.0).contains(&lead) { lead } else { 0.0 };
    // Silence de fin : pris en compte à partir de 0,5 s
    let end = (last + 1) as f64 * WIN;
    let end = (total - end >= 0.5 && end > total * 0.5).then_some(end);

    // Volume moyen des passages non silencieux
    let loud: Vec<f32> = wins.iter().copied().filter(|&r| r > SILENCE).collect();
    let mean_sq = loud.iter().map(|r| (r * r) as f64).sum::<f64>() / loud.len().max(1) as f64;
    let rms_db = 10.0 * mean_sq.max(1e-10).log10() as f32;
    let gain_db = (TARGET_DB - rms_db).clamp(-9.0, 6.0);
    let mut gain = 10f32.powf(gain_db / 20.0);
    // Jamais de saturation : on ne monte pas au-delà du pic
    if peak > 0.0 {
        gain = gain.min(0.98 / peak);
    }
    let (bpm, beat) = tempo.detect().map(|(b, o)| (Some(b), o)).unwrap_or((None, 0.0));
    Some(Analysis { lead, end, gain, bpm, beat })
}

/// Netteté minimale du rythme pour retenir un tempo
const CLARITY: f32 = 4.0;

/// Échantillons par tranche d'énergie (≈ 11,6 ms à 44,1 kHz)
const HOP: usize = 512;

/// Courbe d'énergie des basses, d'où l'on tire le tempo et la position des temps
struct TempoEnv {
    sr: f64,
    /// Filtre passe-bas (≈ 150 Hz) : on écoute surtout la grosse caisse et la basse
    lp: f32,
    a: f32,
    acc: f32,
    n: usize,
    env: Vec<f32>,
}

impl TempoEnv {
    fn new(sr: f64) -> Self {
        let a = 1.0 - (-2.0 * std::f64::consts::PI * 150.0 / sr).exp() as f32;
        Self { sr, lp: 0.0, a, acc: 0.0, n: 0, env: Vec::with_capacity(30_000) }
    }

    fn push(&mut self, x: f32) {
        self.lp += self.a * (x - self.lp);
        self.acc += self.lp * self.lp;
        self.n += 1;
        if self.n == HOP {
            self.env.push(self.acc);
            self.acc = 0.0;
            self.n = 0;
        }
    }

    /// (bpm, position du premier temps en s), ou None si le rythme n'est pas assez net
    fn detect(&self) -> Option<(f32, f64)> {
        let hop_s = HOP as f64 / self.sr;
        if self.env.len() < (20.0 / hop_s) as usize {
            return None;
        }
        // Attaques : hausses d'énergie (en log), le reste à zéro
        let mut onset: Vec<f32> = Vec::with_capacity(self.env.len());
        onset.push(0.0);
        // Hausse d'amplitude (pas en log) : les attaques fortes (grosse caisse) l'emportent
        // sur une basse plus discrète placée entre les temps
        let peak = self.env.iter().copied().fold(0f32, f32::max).sqrt().max(1e-9);
        for w in self.env.windows(2) {
            let d = (w[1].sqrt() - w[0].sqrt()) / peak;
            onset.push(d.max(0.0));
        }
        // Moyenne glissante retirée : ne garder que les pics
        let k = 8usize;
        let base: Vec<f32> = (0..onset.len())
            .map(|i| {
                let (a, b) = (i.saturating_sub(k), (i + k + 1).min(onset.len()));
                onset[a..b].iter().sum::<f32>() / (b - a) as f32
            })
            .collect();
        let o: Vec<f32> = onset.iter().zip(&base).map(|(x, m)| (x - m).max(0.0)).collect();

        // Autocorrélation sur le cœur du morceau (au plus 90 s)
        let n = o.len();
        let (from, to) = (n * 15 / 100, (n * 85 / 100).min(n * 15 / 100 + (90.0 / hop_s) as usize));
        let seg = &o[from..to];
        let lag_min = (60.0 / 190.0 / hop_s).floor() as usize;
        let lag_max = (60.0 / 65.0 / hop_s).ceil() as usize;
        if seg.len() < lag_max * 4 {
            return None;
        }
        let ac: Vec<f32> = (0..=lag_max)
            .map(|l| {
                if l < lag_min {
                    return 0.0;
                }
                seg[..seg.len() - l].iter().zip(&seg[l..]).map(|(a, b)| a * b).sum::<f32>() / (seg.len() - l) as f32
            })
            .collect();
        let mean = ac[lag_min..].iter().sum::<f32>() / (lag_max - lag_min + 1) as f32;
        if mean <= 0.0 {
            return None;
        }
        // Préférence douce pour 90–160 BPM (évite de prendre la moitié ou le double)
        let prior = |l: usize| {
            let bpm = 60.0 / (l as f64 * hop_s);
            let x = (bpm / 125.0).log2();
            (-0.5 * (x / 0.9).powi(2)).exp() as f32
        };
        let best = (lag_min..=lag_max).max_by(|&a, &b| (ac[a] * prior(a)).total_cmp(&(ac[b] * prior(b))))?;
        // Rythme pas assez marqué : pas de tempo
        if ac[best] < mean * 1.6 {
            return None;
        }
        // Précision sous la tranche : interpolation parabolique
        let lag = if best > lag_min && best < lag_max {
            let (y0, y1, y2) = (ac[best - 1], ac[best], ac[best + 1]);
            let den = y0 - 2.0 * y1 + y2;
            best as f64 + if den.abs() > 1e-12 { (0.5 * (y0 - y2) / den) as f64 } else { 0.0 }
        } else {
            best as f64
        };
        // Affinage commun du tempo et de la phase sur tout le morceau : on cherche la grille
        // de temps qui fait tomber le plus d'attaques pile dessus (une petite erreur de tempo
        // se cumule sinon sur des centaines de temps)
        let at = |t: f64| -> f32 {
            let i = t.floor() as usize;
            let f = (t - i as f64) as f32;
            let a = o.get(i).copied().unwrap_or(0.0);
            let b = o.get(i + 1).copied().unwrap_or(0.0);
            a * (1.0 - f) + b * f
        };
        let grid = |period: f64, phase: f64| -> f32 {
            let mut t = phase;
            let mut s = 0f32;
            while t < n as f64 - 1.0 {
                s += at(t);
                t += period;
            }
            s
        };
        let mut best_pp = (lag, 0.0, f32::MIN);
        for step in -40..=40 {
            let period = lag * (1.0 + step as f64 * 0.0004);
            let mut ph = 0.0;
            while ph < period {
                let sc = grid(period, ph);
                if sc > best_pp.2 {
                    best_pp = (period, ph, sc);
                }
                ph += 0.5;
            }
        }
        let (period, phase, score) = best_pp;
        // Netteté du rythme : les attaques tombent-elles vraiment sur la grille ?
        let beats = ((n as f64 - phase) / period).max(1.0) as f32;
        let all = o.iter().sum::<f32>() / n as f32;
        let clarity = (score / beats) / all.max(1e-9);
        if std::env::var("YTM_DEBUG_BPM").is_ok() {
            eprintln!("netteté {clarity:.2}");
        }
        if clarity < CLARITY {
            return None;
        }
        let bpm = (60.0 / (period * hop_s)) as f32;
        // Positions en temps décodé (le décodeur AAC ajoute ~23 ms au début, aussi bien ici
        // qu'à la lecture : rien à corriger)
        let beat = (phase * hop_s).rem_euclid(period * hop_s);
        Some((bpm, beat))
    }
}

#[cfg(test)]
mod tests {
    /// YTM_TEST_BPM="fichier:bpm_attendu:premier_temps,…"
    #[test]
    fn tempo() {
        let Ok(list) = std::env::var("YTM_TEST_BPM") else { return };
        for item in list.split(',') {
            let mut it = item.split(':');
            let (p, want, first) = (it.next().unwrap(), it.next().unwrap().parse::<f32>().unwrap(), it.next().unwrap().parse::<f64>().unwrap());
            let a = super::analyze(std::path::Path::new(p));
            println!("{p} : {:?} temps {:.3} (attendu {want} / {first})", a.bpm, a.beat);
            let bpm = a.bpm.expect("tempo non détecté");
            assert!((bpm - want).abs() < 0.6, "tempo {bpm} au lieu de {want}");
            let period = 60.0 / want as f64;
            // Le décodeur AAC décale tout de 1024 échantillons (amorce non retirée)
            let d = ((a.beat - first - 1024.0 / 44_100.0) / period).rem_euclid(1.0);
            let err = d.min(1.0 - d) * period;
            assert!(err < 0.025, "temps décalé de {:.0} ms", err * 1000.0);
        }
    }

    #[test]
    fn silences_et_gain() {
        let Ok(p) = std::env::var("YTM_TEST_AUDIO") else { return };
        let a = super::analyze(std::path::Path::new(&p));
        println!("{a:?}");
        assert!((a.lead - 1.5).abs() < 0.15, "début {}", a.lead);
        assert!(a.end.map(|e| (e - 7.5).abs() < 0.2).unwrap_or(false), "fin {:?}", a.end);
        assert!(a.gain > 1.0, "un son faible doit être remonté");
    }
}

#[cfg(test)]
mod tests_sans_rythme {
    #[test]
    fn pas_de_tempo_sur_une_nappe() {
        let Ok(p) = std::env::var("YTM_TEST_PAD") else { return };
        let a = super::analyze(std::path::Path::new(&p));
        println!("nappe : {:?}", a.bpm);
        assert!(a.bpm.is_none(), "faux tempo détecté : {:?}", a.bpm);
    }
}
