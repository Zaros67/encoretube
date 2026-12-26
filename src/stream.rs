//! Lecture d'un fichier pendant qu'il se télécharge : quand la lecture rattrape le
//! téléchargement, on attend la suite au lieu de s'arrêter. L'attente se fait dans un fil de
//! décodage (`Buffered`), jamais dans le rappel audio : celui-ci joue du silence en attendant.

use rodio::source::SeekError;
use rodio::{ChannelCount, Sample, SampleRate, Source};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Attente maximale de nouvelles données avant d'abandonner (connexion coupée…)
const STALL: Duration = Duration::from_secs(20);

pub struct GrowingFile {
    file: File,
    done: Arc<AtomicBool>,
}

impl GrowingFile {
    pub fn open(path: &Path, done: Arc<AtomicBool>) -> std::io::Result<Self> {
        Ok(Self { file: File::open(path)?, done })
    }
}

impl Read for GrowingFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let since = Instant::now();
        loop {
            let n = self.file.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            // Fin du fichier : vraie fin si le téléchargement est terminé
            if self.done.load(Ordering::Relaxed) {
                // Dernière lecture : des octets ont pu arriver juste avant la fin
                return self.file.read(buf);
            }
            if since.elapsed() > STALL {
                return Ok(0);
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

impl Seek for GrowingFile {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        // La fin n'est pas encore connue : seuls les sauts relatifs au début ou à la position marchent
        if matches!(pos, SeekFrom::End(_)) && !self.done.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "fichier en cours de téléchargement"));
        }
        self.file.seek(pos)
    }
}

/// Échantillons décodés d'avance (puissance de 2 : ≈ 1,5 s en stéréo, 512 Ko)
const AHEAD: usize = 1 << 17;

/// Anneau à un écrivain (fil de décodage) et un lecteur (rappel audio), sans verrou
struct Ring {
    buf: Box<[AtomicU32]>,
    /// Nombre d'échantillons écrits et lus depuis le début
    written: AtomicUsize,
    taken: AtomicUsize,
    /// Fin de la source
    done: AtomicBool,
    /// Lecteur disparu (titre changé) : le fil de décodage s'arrête
    closed: AtomicBool,
}

/// Source décodée dans un fil à part. Le rappel audio n'attend jamais : si le décodage n'a pas
/// suivi (téléchargement rattrapé), il reçoit des trames de silence au lieu d'être bloqué, et
/// les autres titres (fondu en cours) comme les commandes continuent.
// shortcut: le silence d'attente compte dans la position du titre (décalée de la durée du
// trou) ; à revoir si les trous deviennent fréquents malgré les 20 s d'avance au départ.
pub struct Buffered {
    ring: Arc<Ring>,
    ch: ChannelCount,
    sr: SampleRate,
    dur: Option<Duration>,
    taken: usize,
    /// Échantillons restants de la trame en cours, et si c'est une trame de silence
    left: usize,
    gap: bool,
}

impl Buffered {
    #[allow(clippy::unnecessary_cast)] // Sample peut être f64 selon les options de rodio
    pub fn new(src: impl Source + Send + 'static) -> Self {
        let ring = Arc::new(Ring {
            buf: (0..AHEAD).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicUsize::new(0),
            taken: AtomicUsize::new(0),
            done: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        });
        let me = Self { ring: ring.clone(), ch: src.channels(), sr: src.sample_rate(), dur: src.total_duration(), taken: 0, left: 0, gap: false };
        let r = ring.clone();
        let spawned = std::thread::Builder::new().name("flux".into()).spawn(move || {
            let mut w = 0usize;
            for x in src {
                // Anneau plein : on attend que la lecture avance (ou que le titre soit quitté)
                while w - r.taken.load(Ordering::Acquire) >= AHEAD {
                    if r.closed.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                if r.closed.load(Ordering::Relaxed) {
                    return;
                }
                r.buf[w & (AHEAD - 1)].store((x as f32).to_bits(), Ordering::Relaxed);
                w += 1;
                r.written.store(w, Ordering::Release);
            }
            r.done.store(true, Ordering::Release);
        });
        if let Err(e) = spawned {
            crate::config::log(&format!("Fil de décodage du flux impossible : {e}"));
            ring.done.store(true, Ordering::Release);
        }
        me
    }
}

impl Drop for Buffered {
    fn drop(&mut self) {
        self.ring.closed.store(true, Ordering::Relaxed);
    }
}

impl Iterator for Buffered {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        if self.left == 0 {
            // Début d'une trame : entière ou rien, pour ne jamais décaler les canaux
            let (ch, taken, ring) = (self.ch.get() as usize, self.taken, &*self.ring);
            let ready = || ring.written.load(Ordering::Acquire) - taken >= ch;
            let gap = !ready();
            // `done` est posé après la dernière écriture : on revérifie une fois qu'il est vu
            if gap && ring.done.load(Ordering::Acquire) && !ready() {
                return None;
            }
            self.gap = gap;
            self.left = ch;
        }
        self.left -= 1;
        if self.gap {
            return Some(0.0);
        }
        let x = f32::from_bits(self.ring.buf[self.taken & (AHEAD - 1)].load(Ordering::Relaxed));
        self.taken += 1;
        self.ring.taken.store(self.taken, Ordering::Release);
        Some(x as Sample)
    }
}

impl Source for Buffered {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        self.ch
    }
    fn sample_rate(&self) -> SampleRate {
        self.sr
    }
    fn total_duration(&self) -> Option<Duration> {
        self.dur
    }
    fn try_seek(&mut self, _: Duration) -> Result<(), SeekError> {
        // Le lecteur rouvre le fichier complet pour se déplacer (voir `Engine::seek`)
        Err(SeekError::NotSupported { underlying_source: "flux en cours de téléchargement" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::Source;
    use std::io::Write;

    /// Source lente (comme un téléchargement rattrapé) : `next` rend du silence tout de suite
    /// au lieu d'attendre, puis tout arrive, dans l'ordre et sans décaler les canaux
    #[test]
    fn silence_au_lieu_d_attendre() {
        struct Slow(u32);
        impl Iterator for Slow {
            type Item = Sample;
            fn next(&mut self) -> Option<Sample> {
                // Un trou de 300 ms au milieu d'une trame
                if self.0 == 1001 {
                    std::thread::sleep(Duration::from_millis(300));
                }
                self.0 += 1;
                (self.0 <= 300_000).then_some(self.0 as Sample)
            }
        }
        impl Source for Slow {
            fn current_span_len(&self) -> Option<usize> {
                None
            }
            fn channels(&self) -> ChannelCount {
                ChannelCount::new(2).unwrap()
            }
            fn sample_rate(&self) -> SampleRate {
                SampleRate::new(44_100).unwrap()
            }
            fn total_duration(&self) -> Option<Duration> {
                None
            }
        }
        let mut src = Buffered::new(Slow(0));
        let (mut got, mut silent, mut slowest) = (Vec::new(), 0usize, Duration::ZERO);
        let start = Instant::now();
        loop {
            let t = Instant::now();
            let frame = (src.next(), src.next());
            slowest = slowest.max(t.elapsed());
            match frame {
                (Some(a), Some(b)) if a == 0.0 && b == 0.0 => {
                    silent += 1;
                    std::thread::sleep(Duration::from_micros(200));
                }
                (Some(a), Some(b)) => got.extend([a, b]),
                _ => break,
            }
            assert!(start.elapsed() < Duration::from_secs(30), "lecture bloquée");
        }
        println!("{} échantillons, {silent} trames de silence, appel le plus long {slowest:?}", got.len());
        assert!(silent > 0, "le trou devait donner du silence");
        assert!(slowest < Duration::from_millis(100), "le rappel audio a attendu {slowest:?}");
        assert!(got.len() == 300_000 && got.iter().enumerate().all(|(i, x)| *x == (i + 1) as Sample), "échantillons perdus ou décalés");
    }

    /// Décode un fichier copié petit à petit (comme un téléchargement) : tout doit être lu
    #[test]
    fn lit_pendant_la_copie() {
        let Ok(src) = std::env::var("YTM_TEST_FRAG") else { return };
        let data = std::fs::read(&src).unwrap();
        let full: usize = rodio::Decoder::try_from(File::open(&src).unwrap()).unwrap().count();
        let dst = std::env::temp_dir().join("ytm-growing.m4a");
        let mut out = File::create(&dst).unwrap();
        // Les 40 premiers Ko d'abord, puis le reste par petits bouts
        out.write_all(&data[..40_000]).unwrap();
        out.flush().unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let (d2, rest) = (done.clone(), data[40_000..].to_vec());
        let writer = std::thread::spawn(move || {
            for chunk in rest.chunks(8_000) {
                std::thread::sleep(Duration::from_millis(5));
                out.write_all(chunk).unwrap();
                out.flush().unwrap();
            }
            d2.store(true, Ordering::Relaxed);
        });
        let f = GrowingFile::open(&dst, done).unwrap();
        let dec = rodio::decoder::DecoderBuilder::new().with_data(f).with_hint("m4a").with_seekable(false).build().unwrap();
        let sr = dec.sample_rate();
        let got = dec.count();
        writer.join().unwrap();
        println!("complet {full} / pendant la copie {got} échantillons ({sr:?})");
        assert!(got as f64 > full as f64 * 0.98, "lecture tronquée : {got} sur {full}");
    }
}
