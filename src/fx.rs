//! Traitement de chaque titre pendant la lecture : filtres de transition (passe-haut /
//! passe-bas pour l'échange des basses, la montée…), vitesse légèrement ajustée pour
//! caler les tempos sans changer la hauteur, et position exacte dans le morceau (indépendante de la vitesse).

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

/// Étirement temporel (type WSOLA) : le morceau est lu tel quel, et dès que le retard sur la
/// vitesse voulue atteint `SLIP`, on saute d'un petit bout (en avant pour accélérer, en arrière
/// pour ralentir) là où les deux ondes se ressemblent le plus, avec un fondu très court.
/// On ne saute que dans le sens de la vitesse : un saut trop long (basse de 41 à 59 Hz) se
/// résorbe en attendant, sans aller-retour. L'écart reste entre SLIP − JUMP.1 et 2 × SLIP.
const SLIP: f64 = 0.008;
/// Longueur d'un saut (s) : la plage couvre une période d'une basse à ≈ 60 Hz
const JUMP: (f64, f64) = (0.008, 0.024);
/// Fondu entre les deux endroits (s)
const OVERLAP: f64 = 0.012;
/// Ressemblance minimale ; sinon (attaque en vue) on attend un peu, au plus jusqu'à 2 × SLIP
const MATCH: f32 = 0.7;
/// Filtres qui s'activent ou se coupent : fondu son direct ↔ son filtré sur ce nombre de trames
const DRY_RAMP: f32 = 384.0;

pub struct FxSource<S> {
    inner: S,
    ctrl: Arc<FxCtrl>,
    ch: usize,
    sr: f32,
    /// Dernières trames lues (anneau, taille en puissance de 2) : passé et avance pour les sauts
    ring: Vec<f32>,
    mask: u64,
    /// Numéros de trame dans le morceau : première depuis le dernier saut, prochaine à lire,
    /// prochaine à jouer
    base: u64,
    read: u64,
    play: u64,
    rate: f64,
    /// Avance (en trames) de la position voulue sur la position jouée
    drift: f64,
    /// Fondu d'un saut : trame de l'ancien endroit, trames restantes
    old: u64,
    xfade: usize,
    /// Trames avant de rechercher un meilleur endroit
    wait: usize,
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
    /// Part du son filtré dans la sortie : glisse vers 0 (filtres inactifs) ou 1, sans marche
    wet: f32,
}

impl<S: Source> FxSource<S> {
    pub fn new(inner: S, ctrl: Arc<FxCtrl>) -> Self {
        let ch = (inner.channels().get() as usize).clamp(1, 8);
        let sr = inner.sample_rate().get() as f32;
        let cur = (HP_OFF, LP_OFF);
        // Un saut en arrière, un saut en avant et un fondu doivent tenir dedans
        let cap = ((sr as f64 * (2.0 * JUMP.1 + 2.0 * OVERLAP)) as usize).next_power_of_two();
        Self {
            inner,
            ctrl,
            ch,
            sr,
            ring: vec![0.0; cap * ch],
            mask: cap as u64 - 1,
            base: 0,
            read: 0,
            play: 0,
            rate: 1.0,
            drift: 0.0,
            old: 0,
            xfade: 0,
            wait: 0,
            out: [0.0; 8],
            out_idx: 8,
            frames: 0,
            cur,
            hp: Biquad::new(true, cur.0, sr),
            lp: Biquad::new(false, cur.1, sr),
            st_hp: [State::default(); 8],
            st_lp: [State::default(); 8],
            bypass: true,
            wet: 0.0,
        }
    }

    /// Place de la trame `f` dans l'anneau
    fn at(&self, f: u64) -> usize {
        (f & self.mask) as usize * self.ch
    }

    /// Lit le morceau jusqu'à la trame `f` comprise (faux si le morceau finit avant)
    #[allow(clippy::unnecessary_cast)] // Sample peut être f64 selon les options de rodio
    fn fill(&mut self, f: u64) -> bool {
        while self.read <= f {
            let i = self.at(self.read);
            for c in 0..self.ch {
                match self.inner.next() {
                    Some(x) => self.ring[i + c] = x as f32,
                    None => return false,
                }
            }
            self.read += 1;
        }
        true
    }

    /// Ressemblance (≤ 1) entre les fondus partant de `a` et de `b`, tous canaux confondus
    fn likeness(&self, a: u64, b: u64, len: u64, step: usize) -> f32 {
        let (mut xy, mut e) = (0f32, 1e-9f32);
        for k in (0..len).step_by(step) {
            let (i, j) = (self.at(a + k), self.at(b + k));
            for c in 0..self.ch {
                let (x, y) = (self.ring[i + c], self.ring[j + c]);
                xy += x * y;
                e += x * x + y * y;
            }
        }
        (2.0 * xy + 1e-9) / e
    }

    /// Rattrape l'écart de vitesse par un saut, si un bon endroit existe
    fn jump(&mut self) {
        let sr = self.sr as f64;
        let len = (OVERLAP * sr) as u64;
        let (min, max) = ((JUMP.0 * sr) as u64, (JUMP.1 * sr) as u64);
        let forward = self.rate > 1.0;
        let ahead = if forward { max + len } else { len };
        // Début ou fin du morceau : pas de quoi sauter
        if (!forward && self.play < self.base + max) || !self.fill(self.play + ahead) {
            self.wait = 512;
            return;
        }
        let from = self.play;
        let to = |lag: u64| if forward { from + lag } else { from - lag };
        // Recherche grossière (une trame sur 4), puis à la trame près autour du meilleur
        let mut best = (min, f32::MIN);
        for lag in (min..=max).step_by(4) {
            let s = self.likeness(from, to(lag), len, 4);
            if s > best.1 {
                best = (lag, s);
            }
        }
        let mid = best.0;
        best.1 = f32::MIN;
        for lag in mid.saturating_sub(3).max(min)..=(mid + 3).min(max) {
            let s = self.likeness(from, to(lag), len, 1);
            if s > best.1 {
                best = (lag, s);
            }
        }
        if best.1 < MATCH && self.drift.abs() < 2.0 * SLIP * sr {
            self.wait = 512;
            return;
        }
        self.old = from;
        self.xfade = len as usize;
        self.play = to(best.0);
        self.drift += if forward { -(best.0 as f64) } else { best.0 as f64 };
    }

    /// Toutes les 64 trames : vitesse et coupures rapprochées des valeurs voulues (sans à-coup)
    fn update(&mut self) {
        self.rate = self.ctrl.rate() as f64;
        let (hp, lp) = self.ctrl.get();
        let want_bypass = hp <= HP_OFF + 0.5 && lp >= LP_OFF - 1.0 && self.cur.0 <= HP_OFF + 1.0 && self.cur.1 >= LP_OFF - 50.0;
        if want_bypass {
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
            if self.frames.is_multiple_of(64) {
                self.update();
            }
            self.frames = self.frames.wrapping_add(1);
            if self.rate != 1.0 {
                self.drift += self.rate - 1.0;
                if self.wait > 0 {
                    self.wait -= 1;
                } else if self.xfade == 0 && self.drift * (self.rate - 1.0).signum() >= SLIP * self.sr as f64 {
                    self.jump();
                }
            }
            if !self.fill(self.play) {
                return None;
            }
            let target = if self.bypass { 0.0 } else { 1.0 };
            if self.wet != target {
                self.wet += (target - self.wet).clamp(-1.0 / DRY_RAMP, 1.0 / DRY_RAMP);
                // Son de nouveau direct : les filtres repartiront de zéro
                if self.wet == 0.0 {
                    self.st_hp = [State::default(); 8];
                    self.st_lp = [State::default(); 8];
                }
            }
            let (i, j) = (self.at(self.play), self.at(self.old));
            // Part de l'ancien endroit pendant le fondu d'un saut
            let w = self.xfade as f32 / (OVERLAP as f32 * self.sr);
            for c in 0..self.ch {
                let mut x = self.ring[i + c];
                if self.xfade > 0 {
                    x += (self.ring[j + c] - x) * w;
                }
                self.out[c] = if self.wet == 0.0 {
                    x
                } else {
                    let y = self.st_hp[c].run(&self.hp, x);
                    x + (self.st_lp[c].run(&self.lp, y) - x) * self.wet
                };
            }
            if self.xfade > 0 {
                self.xfade -= 1;
                self.old += 1;
            }
            // Position de la trame jouée, en temps du morceau
            self.ctrl.pos.store((self.play as f64 / self.sr as f64).to_bits(), Ordering::Relaxed);
            self.play += 1;
            self.out_idx = 0;
        }
        let y = self.out[self.out_idx];
        self.out_idx += 1;
        Some(y as Sample)
    }
}

impl<S: Source> Source for FxSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        // L'étirement change la longueur des tranches : format constant, longueur libre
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
        self.out_idx = self.ch;
        self.wet = if self.bypass { 0.0 } else { 1.0 };
        self.drift = 0.0;
        self.xfade = 0;
        self.wait = 0;
        // Les trames sont recomptées à partir du point visé
        self.read = (pos.as_secs_f64() * self.sr as f64).round() as u64;
        self.base = self.read;
        self.play = self.read;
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

    fn buffer(ch: u16, secs: f64, f: impl Fn(f64, u16) -> f64) -> rodio::buffer::SamplesBuffer {
        let n = (secs * 44_100.0) as usize;
        let v: Vec<Sample> = (0..n).flat_map(|i| (0..ch).map(move |c| (i, c))).map(|(i, c)| f(i as f64 / 44_100.0, c) as Sample).collect();
        rodio::buffer::SamplesBuffer::new(ChannelCount::new(ch).unwrap(), SampleRate::new(44_100).unwrap(), v)
    }

    /// 440 Hz reste à 440 Hz quelle que soit la vitesse, sans clic, y compris au retour à 1
    #[test]
    fn hauteur_gardee() {
        for ch in [1u16, 2] {
            for rate in [1.06f32, 1.05, 1.004, 0.95] {
                let ctrl = FxCtrl::new();
                ctrl.set_rate(rate);
                let tone = |t: f64, c: u16| (t * 440.0 * std::f64::consts::TAU + c as f64).sin() * 0.8;
                let mut src = FxSource::new(buffer(ch, 8.0, tone), ctrl.clone());
                let mut out: Vec<f32> = Vec::new();
                for step in 0..6 {
                    // 3 s à cette vitesse, retour vers 1, puis 1 exactement
                    ctrl.set_rate(if step < 3 { rate } else { 1.0 + (rate - 1.0) * [0.5, 0.1, 0.0][step - 3] });
                    out.extend(src.by_ref().take(44_100 * ch as usize));
                }
                for c in 0..ch as usize {
                    let v: Vec<f32> = out.iter().skip(c).step_by(ch as usize).copied().collect();
                    let secs = v.len() as f32 / 44_100.0;
                    let hz = v.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 / secs;
                    assert!((hz - 440.0).abs() < 1.0, "vitesse {rate} : {hz} Hz");
                    let jump = v.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
                    let normal = 0.8 * 440.0 * std::f32::consts::TAU / 44_100.0;
                    assert!(jump < normal * 1.1, "vitesse {rate} : saut de {jump} (normal {normal})");
                }
            }
        }
    }

    /// Des grosses caisses jouées à 1,05 : aucune perdue ni doublée, toutes à l'heure
    #[test]
    fn attaques_gardees() {
        for rate in [1.05f64, 0.95] {
            let ctrl = FxCtrl::new();
            ctrl.set_rate(rate as f32);
            let kick = |t: f64, _: u16| {
                let d = t % 0.5;
                (-d * 25.0).exp() * (d * 60.0 * std::f64::consts::TAU).sin() * 0.8 + (t * 330.0 * std::f64::consts::TAU).sin() * 0.03
            };
            let v: Vec<f32> = FxSource::new(buffer(1, 20.0, kick), ctrl).collect();
            let env: Vec<f32> = v.chunks(88).map(|c| c.iter().fold(0f32, |m, x| m.max(x.abs()))).collect();
            let mut hits = vec![];
            let mut i = 1;
            while i < env.len() {
                if env[i] > 0.3 && env[i - 1] < 0.3 {
                    hits.push(i as f64 * 88.0 / 44_100.0);
                    i += 60;
                }
                i += 1;
            }
            assert_eq!(hits.len(), 40, "vitesse {rate}");
            for (k, h) in hits.iter().enumerate() {
                let err = h - k as f64 * 0.5 / rate;
                assert!(err.abs() < 0.025, "vitesse {rate}, coup {k} : {:.0} ms", err * 1000.0);
            }
        }
    }

    /// Sauts du WSOLA sur une basse : (nombre de sauts, écart maximal en trames) ; la vitesse
    /// change toutes les secondes selon `rates`
    fn sauts(freq: f64, rates: &[f32]) -> (usize, f64) {
        let ctrl = FxCtrl::new();
        let bass = move |t: f64, _: u16| (t * freq * std::f64::consts::TAU).sin() * 0.8;
        let mut src = FxSource::new(buffer(1, rates.len() as f64 + 1.0, bass), ctrl.clone());
        let len = (OVERLAP * 44_100.0) as usize;
        let (mut jumps, mut max) = (0, 0f64);
        for r in rates {
            ctrl.set_rate(*r);
            for _ in 0..44_100 {
                src.next().unwrap();
                jumps += (src.xfade == len - 1) as usize;
                max = max.max(src.drift.abs());
            }
        }
        (jumps, max)
    }

    /// Basses de 42 à 60 Hz : pas d'aller-retour (autant de sauts que l'écart à rattraper en
    /// demande, pas plus), et l'écart reste borné
    #[test]
    fn pas_d_aller_retour() {
        let sr = 44_100.0;
        for freq in [42.0, 50.0, 60.0] {
            for rate in [1.06f32, 0.94] {
                let (jumps, max) = sauts(freq, &[rate; 10]);
                // 10 s à ±6 % : 26 460 trames à rattraper, par sauts d'au moins JUMP.0
                let most = (10.0 * 0.06 / JUMP.0) as usize + 1;
                println!("{freq} Hz, vitesse {rate} : {jumps} sauts (max {most}), écart max {:.1} ms", max / sr * 1000.0);
                assert!((20..=most).contains(&jumps), "{freq} Hz, vitesse {rate} : {jumps} sauts");
                assert!(max < JUMP.1 * sr, "{freq} Hz, vitesse {rate} : écart {max}");
            }
        }
    }

    /// La vitesse repasse par 1 puis change de sens alors qu'il reste un écart : toujours borné
    #[test]
    fn ecart_borne_au_changement_de_sens() {
        for freq in [42.0, 50.0, 60.0, 440.0] {
            let (jumps, max) = sauts(freq, &[1.06, 1.0, 0.94, 1.0, 1.06, 0.94, 1.002, 0.998, 1.0]);
            println!("{freq} Hz : {jumps} sauts, écart max {:.1} ms", max / 44.1);
            assert!(max < JUMP.1 * 44_100.0, "{freq} Hz : écart {max}");
        }
    }

    /// Filtres coupés : le retour au son direct se fait sans marche (ici un son décalé, que
    /// le passe-haut recentre : sans fondu, la sortie sauterait de 0,5 d'un coup)
    #[test]
    fn retour_sans_marche() {
        let ctrl = FxCtrl::new();
        ctrl.set(300.0, LP_OFF);
        let sig = |t: f64, _: u16| 0.5 + (t * 100.0 * std::f64::consts::TAU).sin() * 0.2;
        let mut src = FxSource::new(buffer(1, 3.0, sig), ctrl.clone());
        let filtered: Vec<f32> = src.by_ref().take(44_100).collect();
        assert!(filtered[40_000..].iter().all(|x| x.abs() < 0.1), "le passe-haut doit recentrer le son");
        ctrl.reset();
        let out: Vec<f32> = src.by_ref().take(44_100).collect();
        let step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        println!("plus grande marche : {step:.4}");
        assert!(step < 0.01, "marche de {step}");
        // Et le son est bien redevenu direct (décalage revenu)
        assert!(out[40_000..].iter().all(|x| *x > 0.25), "son toujours filtré");
        assert!(src.bypass && src.wet == 0.0);
    }

    /// Un saut dans le titre efface l'état : le son repart exactement du point visé
    #[test]
    fn saut_remet_a_zero() {
        let ctrl = FxCtrl::new();
        ctrl.set_rate(1.06);
        let ramp = |t: f64, _: u16| t / 10.0;
        let mut src = FxSource::new(buffer(1, 10.0, ramp), ctrl.clone());
        src.by_ref().take(50_000).for_each(drop);
        ctrl.set_rate(1.0);
        src.try_seek(Duration::from_secs(5)).unwrap();
        src.frames = 0;
        let got: Vec<f32> = src.by_ref().take(1000).collect();
        let want: Vec<f32> = buffer(1, 10.0, ramp).skip(5 * 44_100).take(1000).collect();
        assert_eq!(got, want);
        assert!((ctrl.pos() - (5.0 + 999.0 / 44_100.0)).abs() < 1e-6);
    }
}
