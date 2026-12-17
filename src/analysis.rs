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
pub struct Analysis {
    /// Silence au début (s), 0 si négligeable
    pub lead: f64,
    /// Fin réelle du son (s) si le titre se termine par un long silence
    pub end: Option<f64>,
    /// Gain à appliquer pour égaliser le volume (linéaire)
    pub gain: f32,
}

impl Default for Analysis {
    fn default() -> Self {
        Self { lead: 0.0, end: None, gain: 1.0 }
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
    Some(Analysis { lead, end, gain })
}

#[cfg(test)]
mod tests {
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
