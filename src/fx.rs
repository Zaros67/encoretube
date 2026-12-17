//! Traitement de chaque titre pendant la lecture : filtres de transition (passe-haut /
//! passe-bas pour l'échange des basses, la montée…), vitesse légèrement ajustée pour
//! caler les tempos, et position exacte dans le morceau (indépendante de la vitesse).

use rodio::source::SeekError;
use rodio::{ChannelCount, Sample, SampleRate, Source};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Passe-haut « transparent » (Hz)
pub const HP_OFF: f32 = 12.0;
/// Passe-bas « transparent » (Hz)
pub const LP_OFF: f32 = 19_000.0;

/// Réglages partagés entre le lecteur (qui les change) et le flux audio (qui les applique)
pub struct FxCtrl {
    hp: AtomicU32,
    lp: AtomicU32,
    /// Vitesse de lecture (1 = normale)
    rate: AtomicU32,
    /// Position dans le morceau (s, en temps du morceau)
    pos: AtomicU64,
}

impl FxCtrl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            hp: AtomicU32::new(HP_OFF.to_bits()),
            lp: AtomicU32::new(LP_OFF.to_bits()),
            rate: AtomicU32::new(1f32.to_bits()),
            pos: AtomicU64::new(0f64.to_bits()),
        })
    }
    pub fn set(&self, hp: f32, lp: f32) {
        self.hp.store(hp.to_bits(), Ordering::Relaxed);
        self.lp.store(lp.to_bits(), Ordering::Relaxed);
    }
    pub fn reset(&self) {
        self.set(HP_OFF, LP_OFF);
    }
    fn get(&self) -> (f32, f32) {
        (f32::from_bits(self.hp.load(Ordering::Relaxed)), f32::from_bits(self.lp.load(Ordering::Relaxed)))
    }
    pub fn set_rate(&self, r: f32) {
        self.rate.store(r.clamp(0.8, 1.25).to_bits(), Ordering::Relaxed);
    }
    pub fn rate(&self) -> f32 {
        f32::from_bits(self.rate.load(Ordering::Relaxed))
    }
    /// Position dans le morceau, quelle que soit la vitesse
    pub fn pos(&self) -> f64 {
        f64::from_bits(self.pos.load(Ordering::Relaxed))
    }
}

/// Filtre biquad (formules RBJ)
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Biquad {
    fn new(high: bool, freq: f32, sr: f32) -> Self {
        let w = 2.0 * std::f32::consts::PI * (freq / sr).clamp(1e-4, 0.49);
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let (b0, b1, b2) = if high {
            ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0)
        } else {
            ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0)
        };
        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: -2.0 * cos / a0, a2: (1.0 - alpha) / a0 }
    }
}

#[derive(Clone, Copy, Default)]
struct State {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl State {
    fn run(&mut self, q: &Biquad, x: f32) -> f32 {
        let y = q.b0 * x + q.b1 * self.x1 + q.b2 * self.x2 - q.a1 * self.y1 - q.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

pub struct FxSource<S> {
    inner: S,
    ctrl: Arc<FxCtrl>,
    ch: usize,
    sr: f32,
    /// Rééchantillonnage linéaire : trame précédente, suivante et fraction entre les deux
    a: [f32; 8],
    b: [f32; 8],
    frac: f64,
    rate: f64,
    /// Trames lues dans le morceau depuis le début (ou depuis le dernier saut)
    read: u64,
    primed: bool,
    /// Fin du morceau atteinte : la trame en cours est la dernière
    ended: bool,
    out: [f32; 8],
    out_idx: usize,
    frames: usize,
    cur: (f32, f32),
    hp: Biquad,
    lp: Biquad,
    st_hp: [State; 8],
    st_lp: [State; 8],
    /// Filtres inactifs : on laisse passer le son tel quel
    bypass: bool,
}

impl<S: Source> FxSource<S> {
    pub fn new(inner: S, ctrl: Arc<FxCtrl>) -> Self {
        let ch = (inner.channels().get() as usize).clamp(1, 8);
        let sr = inner.sample_rate().get() as f32;
        let cur = (HP_OFF, LP_OFF);
        Self {
            inner,
            ctrl,
            ch,
            sr,
            a: [0.0; 8],
            b: [0.0; 8],
            frac: 0.0,
            rate: 1.0,
            read: 0,
            primed: false,
            ended: false,
            out: [0.0; 8],
            out_idx: 8,
            frames: 0,
            cur,
            hp: Biquad::new(true, cur.0, sr),
            lp: Biquad::new(false, cur.1, sr),
            st_hp: [State::default(); 8],
            st_lp: [State::default(); 8],
            bypass: true,
        }
    }

    /// Lit une trame du morceau dans `b` (faux à la fin du morceau)
    #[allow(clippy::unnecessary_cast)] // Sample peut être f64 selon les options de rodio
    fn read_frame(&mut self) -> bool {
        self.a = self.b;
        for c in 0..self.ch {
            match self.inner.next() {
                Some(x) => self.b[c] = x as f32,
                None => return false,
            }
        }
        self.read += 1;
        true
    }

    /// Toutes les 64 trames : vitesse et coupures rapprochées des valeurs voulues (sans à-coup)
    fn update(&mut self) {
        self.rate = self.ctrl.rate() as f64;
        let (hp, lp) = self.ctrl.get();
        let want_bypass = hp <= HP_OFF + 0.5 && lp >= LP_OFF - 1.0 && self.cur.0 <= HP_OFF + 1.0 && self.cur.1 >= LP_OFF - 50.0;
        if want_bypass {
            if !self.bypass {
                self.st_hp = [State::default(); 8];
                self.st_lp = [State::default(); 8];
            }
            self.bypass = true;
            self.cur = (HP_OFF, LP_OFF);
            return;
        }
        self.bypass = false;
        // Glissement géométrique : 15 % de l'écart par pas (≈ 1,5 ms)
        let glide = |c: f32, t: f32| (c.ln() + (t.ln() - c.ln()) * 0.15).exp();
        let next = (glide(self.cur.0, hp.max(HP_OFF)), glide(self.cur.1, lp.min(LP_OFF)));
        if (next.0 - self.cur.0).abs() > 0.01 || (next.1 - self.cur.1).abs() > 0.5 {
            self.cur = next;
            self.hp = Biquad::new(true, next.0, self.sr);
            self.lp = Biquad::new(false, next.1, self.sr);
        }
    }
}

impl<S: Source> Iterator for FxSource<S> {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        if self.out_idx >= self.ch {
            if self.ended {
                return None;
            }
            if self.frames.is_multiple_of(64) {
                self.update();
            }
            self.frames = self.frames.wrapping_add(1);
            if !self.primed {
                // Deux premières trames pour pouvoir interpoler
                if !self.read_frame() || !self.read_frame() {
                    return None;
                }
                self.primed = true;
            }
            let f = self.frac as f32;
            for c in 0..self.ch {
                let x = self.a[c] + (self.b[c] - self.a[c]) * f;
                self.out[c] = if self.bypass {
                    x
                } else {
                    let y = self.st_hp[c].run(&self.hp, x);
                    self.st_lp[c].run(&self.lp, y)
                };
            }
            // Position de la trame jouée, en temps du morceau
            let pos = (self.read as f64 - 2.0 + self.frac) / self.sr as f64;
            self.ctrl.pos.store(pos.max(0.0).to_bits(), Ordering::Relaxed);
            // Vitesse ≠ 1 : on avance de `rate` trames du morceau par trame jouée
            self.frac += self.rate;
            while self.frac >= 1.0 {
                self.frac -= 1.0;
                if !self.read_frame() {
                    // Plus rien à lire : la trame calculée est la dernière
                    self.ended = true;
                    break;
                }
            }
            self.out_idx = 0;
        }
        let y = self.out[self.out_idx];
        self.out_idx += 1;
        Some(y as Sample)
    }
}

impl<S: Source> Source for FxSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        // Le rééchantillonnage change la longueur des tranches : format constant, longueur libre
        None
    }
    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        self.st_hp = [State::default(); 8];
        self.st_lp = [State::default(); 8];
        self.primed = false;
        self.ended = false;
        self.frac = 0.0;
        self.out_idx = self.ch;
        // Les trames sont recomptées à partir du point visé
        self.read = (pos.as_secs_f64() * self.sr as f64).round() as u64;
        self.ctrl.pos.store(pos.as_secs_f64().to_bits(), Ordering::Relaxed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::source::SineWave;

    fn rms(it: impl Iterator<Item = Sample>) -> f32 {
        let v: Vec<f32> = it.map(|s| s as f32).collect();
        (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
    }

    /// Passe-haut à 400 Hz : une basse à 50 Hz disparaît, un aigu à 2 kHz passe
    #[test]
    fn passe_haut() {
        for (freq, keep) in [(50.0, false), (2000.0, true)] {
            let ctrl = FxCtrl::new();
            ctrl.set(400.0, LP_OFF);
            let src = FxSource::new(SineWave::new(freq).take_duration(Duration::from_secs(2)), ctrl);
            let r = rms(src.skip(44_100));
            let ratio = r / std::f32::consts::FRAC_1_SQRT_2;
            println!("{freq} Hz : {ratio:.3}");
            assert!(if keep { ratio > 0.9 } else { ratio < 0.05 }, "{freq} Hz : {ratio}");
        }
    }

    /// Réglages « transparents » : le son ressort identique
    #[test]
    fn transparent() {
        let a: Vec<Sample> = SineWave::new(440.0).take_duration(Duration::from_millis(200)).collect();
        let b: Vec<Sample> = FxSource::new(SineWave::new(440.0).take_duration(Duration::from_millis(200)), FxCtrl::new()).collect();
        let n = b.len().min(a.len());
        assert_eq!(&a[..n], &b[..n]);
        assert!(a.len().abs_diff(b.len()) <= 2, "{} / {}", a.len(), b.len());
    }

    /// Vitesse 1,05 : 5 % de morceau en plus par seconde jouée, et la position le suit
    #[test]
    fn vitesse_et_position() {
        let ctrl = FxCtrl::new();
        ctrl.set_rate(1.05);
        let src = FxSource::new(SineWave::new(440.0).take_duration(Duration::from_secs(10)), ctrl.clone());
        let sr = src.sample_rate().get() as f64;
        let played = src.count() as f64 / sr;
        let pos = ctrl.pos();
        println!("joué {played:.3} s, position {pos:.3} s");
        assert!((played - 10.0 / 1.05).abs() < 0.02, "durée jouée {played}");
        assert!((pos - 10.0).abs() < 0.02, "position {pos}");
    }
}
