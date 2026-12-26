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

/// À augmenter quand le sens d'une valeur change : les analyses en cache sont alors refaites
pub const VERSION: u32 = 3;

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Analysis {
    /// `VERSION` du calcul (0 = ancienne analyse, ou analyse ratée)
    pub version: u32,
    /// Silence au début (s), 0 si négligeable
    pub lead: f64,
    /// Fin réelle du son (s) si le titre se termine par un long silence
    pub end: Option<f64>,
    /// Moment (s) où le niveau tombe pour de bon (fondu de sortie enregistré, dernière note)
    pub outro: Option<f64>,
    /// Gain à appliquer pour égaliser le volume (linéaire)
    pub gain: f32,
    /// Tempo détecté (battements par minute), si le rythme est assez net
    pub bpm: Option<f32>,
    /// Position d'un temps (s) : les temps tombent à beat + k × 60 / bpm
    pub beat: f64,
    /// `beat` est le premier temps d'une mesure à 4 temps (sinon : un temps quelconque)
    pub bar: bool,
}

impl Default for Analysis {
    fn default() -> Self {
        Self { version: 0, lead: 0.0, end: None, outro: None, gain: 1.0, bpm: None, beat: 0.0, bar: false }
    }
}

impl Analysis {
    /// Valeurs relues du disque (fichier abîmé ou modifié) ramenées à des valeurs sûres :
    /// rien d'infini, de négatif ou de NaN n'arrive jusqu'au lecteur
    pub fn sane(mut self) -> Self {
        let ok = |x: f64| x.is_finite() && (0.0..86_400.0).contains(&x);
        if !ok(self.lead) {
            self.lead = 0.0;
        }
        self.end = self.end.filter(|e| ok(*e) && *e > 0.0);
        self.outro = self.outro.filter(|o| ok(*o));
        if !(self.gain.is_finite() && (0.05..=4.0).contains(&self.gain)) {
            self.gain = 1.0;
        }
        self.bpm = self.bpm.filter(|b| b.is_finite() && (30.0..=300.0).contains(b));
        if self.bpm.is_none() || !self.beat.is_finite() || self.beat.abs() > 86_400.0 {
            (self.bpm, self.beat, self.bar) = (None, 0.0, false);
        }
        self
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
    let outro = outro(&wins, last + 1, mean_sq.sqrt() as f32);
    let rms_db = 10.0 * mean_sq.max(1e-10).log10() as f32;
    let gain_db = (TARGET_DB - rms_db).clamp(-9.0, 6.0);
    let mut gain = 10f32.powf(gain_db / 20.0);
    // Jamais de saturation : on ne monte pas au-delà du pic
    if peak > 0.0 {
        gain = gain.min(0.98 / peak);
    }
    let (bpm, beat, bar) = tempo.detect().map(|(b, o, m)| (Some(b), o, m)).unwrap_or((None, 0.0, false));
    Some(Analysis { version: VERSION, lead, end, outro, gain, bpm, beat, bar })
}

/// Chute de niveau qui marque la fin musicale (−12 dB sous le niveau moyen du titre)
const DROP: f32 = 0.25;
/// Durée maximale rognée à la fin (en fenêtres : 20 s)
const MAX_CUT: usize = 400;

/// Dernier moment où le niveau (lissé sur 1 s) est encore proche de la moyenne `rms` du titre.
/// `end` : première fenêtre du silence final.
fn outro(wins: &[f32], end: usize, rms: f32) -> Option<f64> {
    const SMOOTH: usize = 20;
    let level = |w: &[f32]| (w.iter().map(|r| r * r).sum::<f32>() / w.len().max(1) as f32).sqrt();
    let body = &wins[..end];
    let drop = body.windows(SMOOTH).rposition(|w| level(w) >= rms * DROP)? + SMOOTH;
    let tail = &body[drop..];
    if tail.len() < SMOOTH {
        return None;
    }
    // Final calme mais stable : c'est de la musique, on le laisse (sauf quasi-silence, −25 dB)
    let (a, b) = tail.split_at(tail.len() / 2);
    if level(b) > level(a) * 0.6 && level(tail) > rms * 0.056 {
        return None;
    }
    let at = (drop - SMOOTH / 2).max(end.saturating_sub(MAX_CUT)).max(wins.len() * 6 / 10);
    Some(at as f64 * WIN)
}

/// Netteté minimale du rythme pour retenir un tempo
const CLARITY: f32 = 4.0;

/// Avance minimale du premier temps sur les trois autres (part du total des accents)
const BAR_MARGIN: f32 = 0.1;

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
    /// Même chose sans filtre (changements de section)
    acc_full: f32,
    full: Vec<f32>,
}

impl TempoEnv {
    fn new(sr: f64) -> Self {
        let a = 1.0 - (-2.0 * std::f64::consts::PI * 150.0 / sr).exp() as f32;
        Self { sr, lp: 0.0, a, acc: 0.0, n: 0, env: Vec::with_capacity(30_000), acc_full: 0.0, full: Vec::with_capacity(30_000) }
    }

    fn push(&mut self, x: f32) {
        self.lp += self.a * (x - self.lp);
        self.acc += self.lp * self.lp;
        self.acc_full += x * x;
        self.n += 1;
        if self.n == HOP {
            self.env.push(self.acc);
            self.acc = 0.0;
            self.full.push(self.acc_full);
            self.acc_full = 0.0;
            self.n = 0;
        }
    }

    /// (bpm, position d'un temps en s, ce temps ouvre-t-il une mesure), ou None si le rythme
    /// n'est pas assez net
    fn detect(&self) -> Option<(f32, f64, bool)> {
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
        // Affinage : le pas ci-dessus laisse jusqu'à ±0,02 % d'erreur de tempo, soit des dizaines
        // de ms en fin de titre (là où l'on cale). On ajuste donc une droite sur la position
        // réelle de chaque temps (centre de gravité de l'attaque, à ±3 tranches de la grille),
        // plusieurs fois de suite : la grille de départ peut être à 2 tranches de côté aux bouts.
        let (mut period, mut phase, _) = best_pp;
        for _ in 0..4 {
            let (mut sw, mut sk, mut skk, mut st, mut skt) = (0f64, 0f64, 0f64, 0f64, 0f64);
            let (mut k, mut t) = (0f64, phase);
            while t < n as f64 - 1.0 {
                let i = t.round() as usize;
                let (a, b) = (i.saturating_sub(3), (i + 4).min(n));
                let w = o[a..b].iter().sum::<f32>() as f64;
                if w > 0.0 {
                    let c = o[a..b].iter().enumerate().map(|(j, x)| (a + j) as f64 * *x as f64).sum::<f64>() / w;
                    sw += w;
                    sk += w * k;
                    skk += w * k * k;
                    st += w * c;
                    skt += w * k * c;
                }
                k += 1.0;
                t += period;
            }
            let den = sw * skk - sk * sk;
            if den <= 0.0 {
                break;
            }
            let p = (sw * skt - sk * st) / den;
            let ph = (st - p * sk) / sw;
            (period, phase) = (p, ph);
        }
        if phase < 0.0 {
            phase += period;
        }
        // Un affinage, pas un autre tempo : s'il s'écarte de plus d'un pas de recherche ou fait
        // tomber moins d'attaques sur la grille, on garde la grille de la recherche
        let mut score = grid(period, phase);
        if !((period / best_pp.0 - 1.0).abs() < 0.0005 && score >= best_pp.2 * 0.98) {
            (period, phase, score) = best_pp;
        }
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
        let bar = self.downbeat(&o, period, phase);
        let beat = (phase + bar.unwrap_or(0) as f64 * period) * hop_s;
        Some((bpm, beat, bar.is_some()))
    }

    /// Lequel des 4 premiers temps de la grille ouvre la mesure (None si ce n'est pas net) :
    /// accent des basses, et changements d'énergie (entrée ou sortie d'instruments)
    fn downbeat(&self, o: &[f32], period: f64, phase: f64) -> Option<usize> {
        let at = |k: usize| (phase + k as f64 * period) as usize;
        let beats = ((o.len() as f64 - phase) / period) as usize;
        if beats < 32 {
            return None;
        }
        let mut accent = [0f32; 4];
        for k in 0..beats {
            let i = at(k);
            accent[k % 4] += o[i.saturating_sub(1)..(i + 3).min(o.len())].iter().copied().fold(0f32, f32::max);
        }
        // Écart de niveau (dB) entre les 4 temps d'avant et les 4 d'après
        let steps = |env: &[f32]| -> Vec<f32> {
            let e: Vec<f32> = (0..beats).map(|k| env[at(k).saturating_sub(1)..(at(k + 1) - 1).min(env.len())].iter().sum()).collect();
            let floor = 0.04 * e.iter().sum::<f32>() / beats as f32 + 1e-9;
            let sum = |r: &[f32]| r.iter().sum::<f32>() + floor;
            (0..beats).map(|k| if k < 4 || k + 4 > beats { 0.0 } else { (10.0 * (sum(&e[k..k + 4]) / sum(&e[k - 4..k])).log10()).abs() }).collect()
        };
        let step: Vec<f32> = steps(&self.env).iter().zip(steps(&self.full)).map(|(a, b)| (a + b) / 2.0).collect();
        let mut change = [0f32; 4];
        for k in 4..beats - 4 {
            if step[k] >= 3.0 && step[k - 3..=k + 3].iter().all(|&v| v <= step[k]) {
                change[k % 4] += step[k].min(12.0);
            }
        }
        // 24 dB cumulés avant de vraiment croire les changements de section
        let (sa, sc) = (accent.iter().sum::<f32>().max(1e-9), change.iter().sum::<f32>() + 24.0);
        let score = |j: usize| accent[j] / sa + 0.5 * change[j] / sc;
        let mut order = [0usize, 1, 2, 3];
        order.sort_by(|&a, &b| score(b).total_cmp(&score(a)));
        (score(order[0]) - score(order[1]) >= BAR_MARGIN).then_some(order[0])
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
mod tests_synthetiques {
    use super::*;

    fn wins(parts: &[(f64, f32, f32)]) -> Vec<f32> {
        // (durée en s, niveau au début, niveau à la fin)
        parts
            .iter()
            .flat_map(|&(d, a, b)| {
                let n = (d / WIN).round() as usize;
                (0..n).map(move |i| a + (b - a) * i as f32 / n as f32)
            })
            .collect()
    }

    fn outro_of(parts: &[(f64, f32, f32)]) -> Option<f64> {
        let w = wins(parts);
        let rms = (w.iter().map(|r| r * r).sum::<f32>() / w.len() as f32).sqrt();
        outro(&w, w.len(), rms)
    }

    #[test]
    fn fin_en_fondu() {
        // Fondu linéaire de 12 s : −12 dB atteints ≈ 3 s avant la fin
        let o = outro_of(&[(180.0, 0.2, 0.2), (12.0, 0.2, 0.0)]).expect("fondu non détecté");
        assert!((187.5..190.5).contains(&o), "{o}");
        // Très long fondu, déjà bas : jamais plus de 20 s rognées
        let o = outro_of(&[(150.0, 0.2, 0.2), (40.0, 0.04, 0.0)]).unwrap();
        assert!((o - 170.0).abs() < 0.11, "{o}");
        // Jamais avant 60 % du titre
        let o = outro_of(&[(10.0, 0.2, 0.2), (15.0, 0.02, 0.0)]).unwrap();
        assert!((o - 15.0).abs() < 0.11, "{o}");
    }

    #[test]
    fn fins_a_ne_pas_rogner() {
        // Pont calme suivi d'une reprise, arrêt net, final calme mais stable
        assert_eq!(outro_of(&[(120.0, 0.2, 0.2), (20.0, 0.02, 0.0), (15.0, 0.2, 0.2)]), None);
        assert_eq!(outro_of(&[(180.0, 0.2, 0.2)]), None);
        assert_eq!(outro_of(&[(150.0, 0.2, 0.2), (30.0, 0.03, 0.03)]), None);
    }

    /// 60 s de grosses caisses à 120 BPM à partir de 0,3 s ; `amp(k)` : force du temps k,
    /// `pad(k)` : niveau d'une nappe à 1 kHz pendant ce temps
    fn rhythm(amp: impl Fn(usize) -> f32, pad: impl Fn(usize) -> f32) -> (f32, f64, bool) {
        let sr = 44_100.0;
        let mut env = TempoEnv::new(sr);
        for i in 0..(60.0 * sr) as usize {
            let t = i as f64 / sr - 0.3;
            let mut x = 0.0;
            if t >= 0.0 {
                let (k, dt) = ((t / 0.5) as usize, (t % 0.5) as f32);
                x = amp(k) * (-dt * 25.0).exp() * (dt * 60.0 * std::f32::consts::TAU).sin();
                x += pad(k) * (dt * 1000.0 * std::f32::consts::TAU).sin();
            }
            env.push(x);
        }
        env.detect().expect("tempo non détecté")
    }

    #[test]
    fn premier_temps() {
        // Accent sur le 3e temps de la grille : la mesure commence à 0,3 + 2 × 0,5
        let (bpm, beat, bar) = rhythm(|k| if k % 4 == 2 { 0.8 } else { 0.4 }, |_| 0.0);
        assert!((bpm - 120.0).abs() < 0.3 && bar && (beat - 1.3).abs() < 0.03, "{bpm} {beat} {bar}");
        // Grosses caisses égales : ce sont les entrées et sorties de la nappe qui décident
        let (_, beat, bar) = rhythm(|_| 0.5, |k| if (k + 3) / 16 % 2 == 1 { 0.3 } else { 0.0 });
        assert!(bar && (beat - 0.8).abs() < 0.03, "{beat} {bar}");
        // Rien ne distingue les temps : on ne prétend pas savoir
        let (_, beat, bar) = rhythm(|_| 0.5, |_| 0.0);
        assert!(!bar && (beat - 0.3).abs() < 0.03, "{beat} {bar}");
    }

    /// Clic de 4 minutes à un tempo qui ne tombe pas sur les tranches : la grille trouvée ne
    /// doit pas glisser de plus de 8 ms entre le début et la fin du titre
    #[test]
    fn tempo_precis_en_fin_de_titre() {
        let sr = 44_100.0;
        for bpm in [123.4f64, 97.3, 128.0] {
            let (period, first) = (60.0 / bpm, 0.37);
            let mut env = TempoEnv::new(sr);
            for i in 0..(240.0 * sr) as usize {
                let t = i as f64 / sr - first;
                let dt = if t >= 0.0 { (t % period) as f32 } else { 1.0 };
                env.push(0.8 * (-dt * 25.0).exp() * (dt * 60.0 * std::f32::consts::TAU).sin());
            }
            let (found, beat, _) = env.detect().expect("tempo non détecté");
            let p = 60.0 / found as f64;
            // Écart entre la grille trouvée et le vrai clic le plus proche, à l'instant t
            let err = |t: f64| {
                let k = ((t - beat) / p).round();
                let at = beat + k * p;
                let d = (at - first).rem_euclid(period);
                if d > period / 2.0 { d - period } else { d }
            };
            let (start, end) = (err(5.0), err(235.0));
            println!("{bpm} BPM : trouvé {found:.4}, écart {:.1} ms au début, {:.1} ms à la fin", start * 1000.0, end * 1000.0);
            assert!((end - start).abs() < 0.008, "{bpm} BPM : glissement de {:.1} ms", (end - start) * 1000.0);
            assert!(end.abs() < 0.008 + 512.0 / sr, "{bpm} BPM : écart final {:.1} ms", end * 1000.0);
        }
    }

    /// Valeurs absurdes relues du disque : rien ne passe
    #[test]
    fn analyse_assainie() {
        let a: Analysis = serde_json::from_str(r#"{"version":3,"lead":-4.0,"end":-1.0,"outro":1e300,"gain":0.0,"bpm":0.0,"beat":2.0,"bar":true}"#).unwrap();
        let a = a.sane();
        assert!(a.lead == 0.0 && a.end.is_none() && a.outro.is_none() && a.gain == 1.0 && a.bpm.is_none() && a.beat == 0.0 && !a.bar, "{a:?}");
        let b = Analysis { lead: f64::NAN, gain: f32::NAN, bpm: Some(f32::NAN), beat: f64::INFINITY, ..Default::default() }.sane();
        assert!(b.lead == 0.0 && b.gain == 1.0 && b.bpm.is_none() && b.beat == 0.0, "{b:?}");
        // Une analyse normale ne change pas
        let c = Analysis { version: VERSION, lead: 0.4, end: Some(200.0), outro: Some(190.0), gain: 1.3, bpm: Some(124.0), beat: 0.21, bar: true };
        assert_eq!(format!("{c:?}"), format!("{:?}", c.sane()));
    }

    /// Analyse d'avant : relue sans erreur, mais marquée comme à refaire
    #[test]
    fn ancienne_analyse() {
        let a: Analysis = serde_json::from_str(r#"{"lead":0.5,"end":null,"gain":0.8,"bpm":120.0,"beat":0.2}"#).unwrap();
        assert!(a.version != VERSION && a.gain == 0.8 && a.outro.is_none() && !a.bar);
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
