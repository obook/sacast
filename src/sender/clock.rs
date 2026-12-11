//! clock.rs
//! The sender's clock, and the answers to the receiver's NTP requests on the timing port, so
//! the receiver can map the frames' timestamps to its own time. Request and answer are 32
//! bytes: 0x80, type (0xd2 asked, 0xd3 answered), sequence number, then from byte 8 three
//! big-endian Q32.32 times: the request's send time, our receive time, our send time.
//! Layout read from UxPlay's receiver (GPL: no code copied).
//!
//! Author: O. Booklage
//! Date: December 2026
//! Licence: MIT

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// NTP counts from 1900; the frames' timestamps from 1970.
const NTP_EPOCH: u64 = 2_208_988_800 << 32;

/// Answers the receiver's clock requests until dropped.
pub struct Clock {
    pub port: u16,
    running: Arc<AtomicBool>,
}

impl Clock {
    pub fn start() -> anyhow::Result<Self> {
        let socket = UdpSocket::bind(("0.0.0.0", 0))?;
        // Bounded wait: the thread sees the stop flag at least twice a second.
        socket.set_read_timeout(Some(Duration::from_millis(500)))?;
        let port = socket.local_addr()?.port();
        let running = Arc::new(AtomicBool::new(true));
        let flag = Arc::clone(&running);
        std::thread::spawn(move || {
            let mut request = [0; 32];
            while flag.load(Ordering::Relaxed) {
                if let Ok((32, from)) = socket.recv_from(&mut request) {
                    let received = now() + NTP_EPOCH;
                    if let Err(e) = socket.send_to(&answer(&request, received, now() + NTP_EPOCH), from) {
                        tracing::debug!("clock answer not sent: {e}");
                    }
                }
            }
        });
        Ok(Self { port, running })
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

fn answer(request: &[u8; 32], received: u64, sent: u64) -> [u8; 32] {
    let mut answer = [0; 32];
    answer[0] = 0x80;
    answer[1] = 0xd3;
    answer[2..4].copy_from_slice(&request[2..4]);
    answer[8..16].copy_from_slice(&request[24..32]);
    answer[16..24].copy_from_slice(&received.to_be_bytes());
    answer[24..32].copy_from_slice(&sent.to_be_bytes());
    answer
}

/// Wall clock as Q32.32 seconds since 1970: the frames' timestamps.
pub fn now() -> u64 {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    (t.as_secs() << 32) | ((u64::from(t.subsec_nanos()) << 32) / 1_000_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_a_request() {
        let mut request = [0; 32];
        request[..4].copy_from_slice(&[0x80, 0xd2, 0, 7]);
        request[24..32].copy_from_slice(&0x1122_3344_5566_7788u64.to_be_bytes());
        let a = answer(&request, 5 << 32, 6 << 32);
        assert_eq!(a[..4], [0x80, 0xd3, 0, 7]);
        assert_eq!(a[8..16], 0x1122_3344_5566_7788u64.to_be_bytes());
        assert_eq!(a[16..24], (5u64 << 32).to_be_bytes());
        assert_eq!(a[24..32], (6u64 << 32).to_be_bytes());
    }
}
