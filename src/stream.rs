//! Lecture d'un fichier pendant qu'il se télécharge : quand la lecture rattrape le
//! téléchargement, on attend la suite au lieu de s'arrêter.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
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

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::Source;
    use std::io::Write;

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
