//! setup.rs
//! Session setup, after pairing: a `SETUP` with the key and the timing port, a `SETUP` with
//! the mirror stream, then `RECORD`. The first `SETUP` must come first: it creates the
//! session state the second one needs.
//!
//! Author: O. Booklage
//! Date: December 2026
//! Licence: MIT

use anyhow::Context;
use plist::{Dictionary, Value};
use rand_core::{OsRng, RngCore};

use super::pair::derive;
use super::rtsp::Rtsp;

const PLIST: &str = "application/x-apple-binary-plist";

/// The mirror stream's TCP port on the receiver, and its AES-128-CTR key and IV.
pub struct Stream {
    pub port: u16,
    pub key: [u8; 16],
    pub iv: [u8; 16],
}

/// Set up a mirror session on this paired connection. `secret` is pair-verify's X25519 secret,
/// `timing_port` the local UDP port the receiver sends its clock requests to.
pub fn start(rtsp: &mut Rtsp, secret: &[u8; 32], timing_port: u16) -> anyhow::Result<Stream> {
    let mut key = [0; 16];
    let mut eiv = [0; 16];
    OsRng.fill_bytes(&mut key);
    OsRng.fill_bytes(&mut eiv);
    // shortcut: the key goes in clear as a 16-byte `ekey`, which only the patched UxPlay accepts
    // (ROADMAP.md); a real receiver wants it wrapped by FairPlay in 72 bytes.
    let mut keys = Dictionary::new();
    keys.insert("ekey".into(), Value::Data(key.to_vec()));
    keys.insert("eiv".into(), Value::Data(eiv.to_vec()));
    keys.insert("timingProtocol".into(), "NTP".into());
    keys.insert("timingPort".into(), u64::from(timing_port).into());
    keys.insert("name".into(), "sacast".into());
    keys.insert("model".into(), "sacast".into());
    post_setup(rtsp, keys)?;

    let id = OsRng.next_u64();
    let mut mirror = Dictionary::new();
    mirror.insert("type".into(), 110u64.into());
    mirror.insert("streamConnectionID".into(), id.into());
    let mut streams = Dictionary::new();
    streams.insert("streams".into(), Value::Array(vec![mirror.into()]));
    let answer = post_setup(rtsp, streams)?;
    let port = answer
        .get("streams")
        .and_then(Value::as_array)
        .and_then(|s| s.iter().find_map(|s| s.as_dictionary().filter(|d| d.get("type").and_then(Value::as_unsigned_integer) == Some(110))))
        .and_then(|d| d.get("dataPort")?.as_unsigned_integer())
        .and_then(|p| u16::try_from(p).ok())
        .context("SETUP: no data port for the mirror stream")?;

    rtsp.ok("RECORD", "/", "", &[])?;
    let (key, iv) = stream_keys(&key, secret, id);
    Ok(Stream { port, key, iv })
}

/// The stream key and IV: the session key, hashed with the pair-verify secret, then with the
/// stream id written in decimal.
fn stream_keys(key: &[u8; 16], secret: &[u8; 32], id: u64) -> ([u8; 16], [u8; 16]) {
    let key = derive(key, secret);
    (derive(format!("AirPlayStreamKey{id}").as_bytes(), &key), derive(format!("AirPlayStreamIV{id}").as_bytes(), &key))
}

/// `SETUP` with `body` as a binary plist; returns the answer's dictionary (empty if no body).
fn post_setup(rtsp: &mut Rtsp, body: Dictionary) -> anyhow::Result<Dictionary> {
    let mut bytes = Vec::new();
    plist::to_writer_binary(&mut bytes, &Value::from(body))?;
    let answer = rtsp.ok("SETUP", "/", PLIST, &bytes)?;
    if answer.is_empty() {
        return Ok(Dictionary::new());
    }
    Value::from_reader(std::io::Cursor::new(answer))?.into_dictionary().context("SETUP: the answer is not a dictionary")
}
