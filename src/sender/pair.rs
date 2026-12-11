//! pair.rs
//! Legacy pairing, without PIN: `/pair-setup` swaps Ed25519 keys, then `/pair-verify` agrees an
//! X25519 secret and each side signs both X25519 keys, the signatures encrypted with AES-128-CTR
//! keyed from that secret. Layout read from UxPlay's receiver (GPL: no code copied).
//!
//! Author: O. Booklage
//! Date: December 2026
//! Licence: MIT

use aes::cipher::{KeyIvInit, StreamCipher};
use anyhow::Context;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand_core::OsRng;
use sha2::{Digest, Sha512};
use x25519_dalek::{EphemeralSecret, PublicKey};

use super::rtsp::Rtsp;

pub type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;

/// Pair on this connection. Returns the X25519 secret, which later steps hash into stream keys.
pub fn pair(rtsp: &mut Rtsp) -> anyhow::Result<[u8; 32]> {
    // shortcut: a new Ed25519 key each time, enough for an open receiver; keep one per receiver for PIN pairing.
    let ours = SigningKey::generate(&mut OsRng);
    handshake(&ours, |path, body| rtsp.ok("POST", path, "application/octet-stream", body))
}

/// The two steps, with `post(path, body)` sending one request and returning the answer's body.
fn handshake(ours: &SigningKey, mut post: impl FnMut(&str, &[u8]) -> anyhow::Result<Vec<u8>>) -> anyhow::Result<[u8; 32]> {
    let ed_ours = ours.verifying_key().to_bytes();
    let answer = post("/pair-setup", &ed_ours)?;
    let ed_theirs = VerifyingKey::from_bytes(&answer.as_slice().try_into().context("pair-setup: expected a 32-byte key")?)?;

    let ecdh = EphemeralSecret::random_from_rng(OsRng);
    let x_ours = PublicKey::from(&ecdh).to_bytes();
    // First byte 1: step one; the rest of the 4-byte header is zero.
    let answer = post("/pair-verify", &[&[1, 0, 0, 0][..], &x_ours, &ed_ours].concat())?;
    anyhow::ensure!(answer.len() == 96, "pair-verify: expected 96 bytes, got {}", answer.len());
    let x_theirs: [u8; 32] = answer[..32].try_into()?;
    let secret = ecdh.diffie_hellman(&PublicKey::from(x_theirs)).to_bytes();

    // One keystream: the receiver's signature takes its first 64 bytes, ours the next 64.
    let mut cipher = Aes128Ctr::new(&derive(b"Pair-Verify-AES-Key", &secret).into(), &derive(b"Pair-Verify-AES-IV", &secret).into());
    let mut theirs: [u8; 64] = answer[32..].try_into()?;
    cipher.apply_keystream(&mut theirs);
    ed_theirs
        .verify(&[x_theirs, x_ours].concat(), &Signature::from_bytes(&theirs))
        .context("pair-verify: the receiver's signature does not match")?;
    let mut mine = ours.sign(&[x_ours, x_theirs].concat()).to_bytes();
    cipher.apply_keystream(&mut mine);
    post("/pair-verify", &[&[0, 0, 0, 0][..], &mine].concat())?;
    Ok(secret)
}

/// First 16 bytes of SHA-512(salt + secret): the pair-verify keys, then the stream keys.
pub fn derive(salt: &[u8], secret: &[u8]) -> [u8; 16] {
    Sha512::new().chain_update(salt).chain_update(secret).finalize()[..16].try_into().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A receiver written from the same layout: both sides must agree on the secret and accept
    /// each other's signature.
    #[test]
    fn pairs_with_a_fake_receiver() {
        let receiver = SigningKey::generate(&mut OsRng);
        let mut state: Option<([u8; 32], [u8; 32], VerifyingKey, Aes128Ctr)> = None;
        let mut theirs_secret = [0; 32];
        let ours = SigningKey::generate(&mut OsRng);
        let secret = handshake(&ours, |path, body| match (path, body.first()) {
            ("/pair-setup", _) => Ok(receiver.verifying_key().to_bytes().to_vec()),
            ("/pair-verify", Some(1)) => {
                let ecdh = EphemeralSecret::random_from_rng(OsRng);
                let x_mine = PublicKey::from(&ecdh).to_bytes();
                let x_sender: [u8; 32] = body[4..36].try_into().unwrap();
                theirs_secret = ecdh.diffie_hellman(&PublicKey::from(x_sender)).to_bytes();
                let mut cipher = Aes128Ctr::new(&derive(b"Pair-Verify-AES-Key", &theirs_secret).into(), &derive(b"Pair-Verify-AES-IV", &theirs_secret).into());
                let mut sig = receiver.sign(&[x_mine, x_sender].concat()).to_bytes();
                cipher.apply_keystream(&mut sig);
                let ed_sender = VerifyingKey::from_bytes(&body[36..68].try_into().unwrap()).unwrap();
                state = Some((x_mine, x_sender, ed_sender, cipher));
                Ok([&x_mine[..], &sig].concat())
            }
            ("/pair-verify", Some(0)) => {
                let (x_mine, x_sender, ed_sender, cipher) = state.as_mut().unwrap();
                let mut sig: [u8; 64] = body[4..].try_into().unwrap();
                cipher.apply_keystream(&mut sig);
                ed_sender.verify(&[*x_sender, *x_mine].concat(), &Signature::from_bytes(&sig))?;
                Ok(Vec::new())
            }
            _ => anyhow::bail!("unexpected {path}"),
        })
        .unwrap();
        assert_eq!(secret, theirs_secret);
    }
}
