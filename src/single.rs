//! Une seule instance : un second lancement réaffiche la fenêtre existante puis s'arrête.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

const PORT: u16 = 47391;
const HELLO: &[u8] = b"ytm-lite:show";
const ACK: &[u8] = b"ytm-lite:ok";

pub enum Instance {
    Primary(Option<TcpListener>),
    Secondary,
}

pub fn acquire() -> Instance {
    let addr = SocketAddr::from(([127, 0, 0, 1], PORT));
    match TcpListener::bind(addr) {
        Ok(l) => Instance::Primary(Some(l)),
        Err(_) => {
            // Le port est pris : est-ce bien EncoreTube qui répond ?
            if let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
                let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
                if s.write_all(HELLO).is_ok() {
                    let mut buf = [0u8; 16];
                    if let Ok(n) = s.read(&mut buf) {
                        if &buf[..n] == ACK {
                            return Instance::Secondary;
                        }
                    }
                }
            }
            // Autre programme sur ce port : on démarre quand même, sans verrou
            Instance::Primary(None)
        }
    }
}

pub fn listen(l: TcpListener, on_show: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
            let mut buf = [0u8; 32];
            if let Ok(n) = s.read(&mut buf) {
                if &buf[..n] == HELLO {
                    let _ = s.write_all(ACK);
                    on_show();
                }
            }
        }
    });
}
