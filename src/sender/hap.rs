//! hap.rs
//! HomeKit pairing, what AirPlay 2 receivers ask for (features bits 46 and 48), as pyatv and
//! aiohomekit do it. Messages are TLV8 records over `POST /pair-setup` and `/pair-verify`.
//!
//! Pair-setup, once per receiver: the receiver shows a PIN, both sides run SRP-6a (RFC 5054,
//! 3072-bit group, SHA-512, user "Pair-Setup", password the PIN), then swap their long-term
//! Ed25519 keys encrypted with ChaCha20-Poly1305 under a key HKDF draws from the SRP key.
//! Both keys are kept in the pairings file (`pairings.tsv`, readable by the user only).
//!
//! Pair-verify, at each connection: an X25519 exchange, each side signing both X25519 keys
//! with its long-term key. The X25519 secret then keys the rest of the session.
//!
//! Author: O. Booklage
//! Date: December 2026
//! Licence: MIT

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{bail, ensure, Context};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::ChaCha20Poly1305;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use num_bigint::BigUint;
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha512};
use x25519_dalek::{EphemeralSecret, PublicKey};

use super::rtsp::Rtsp;

// TLV8 record types.
const METHOD: u8 = 0;
const IDENTIFIER: u8 = 1;
const SALT: u8 = 2;
const PUBLIC_KEY: u8 = 3;
const PROOF: u8 = 4;
const ENCRYPTED: u8 = 5;
const STATE: u8 = 6;
const ERROR: u8 = 7;
const SIGNATURE: u8 = 10;

/// RFC 5054's 3072-bit group, generator 5.
const N_3072: &[u8] = b"FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DD\
EF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED\
EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F\
83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3B\
E39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6955817183995497CEA956AE515D2261898FA0510\
15728E5A8AAAC42DAD33170D04507A33A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7\
ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06D98A0864D87602733EC86A64521F2B18177B200C\
BBE117577A615D6C770988C0BAD946E208E24FA074E5AB3143DB5BFCE0FD108E4B82D120A93AD2CAFFFFFFFFFFFFFFFF";
const G: u32 = 5;

/// Who we are to every receiver: a pairing id and a long-term Ed25519 key.
pub struct Identity {
    pub id: String,
    pub key: SigningKey,
}

/// A receiver we paired with: its pairing id and long-term key.
pub struct Peer {
    pub id: Vec<u8>,
    pub key: VerifyingKey,
}

/// Pair-setup with the PIN the receiver shows: `ask_pin` is called once the receiver shows it.
/// Saves the receiver's key under `receiver` (its device id).
pub fn pair_setup(rtsp: &mut Rtsp, receiver: &str, ask_pin: impl FnOnce() -> anyhow::Result<String>) -> anyhow::Result<()> {
    rtsp.homekit = true;
    let me = identity()?;
    rtsp.ok("POST", "/pair-pin-start", "", &[])?;
    let m2 = post(rtsp, "/pair-setup", &[(METHOD, &[0]), (STATE, &[1])])?;
    let (salt, b_pub) = (take(&m2, SALT)?, take(&m2, PUBLIC_KEY)?);

    let mut a = [0; 32];
    OsRng.fill_bytes(&mut a);
    let srp = srp_client(ask_pin()?.trim(), &salt, &b_pub, &BigUint::from_bytes_be(&a))?;
    let m4 = post(rtsp, "/pair-setup", &[(STATE, &[3]), (PUBLIC_KEY, &srp.a_pub), (PROOF, &srp.m1)]).context("wrong PIN?")?;
    ensure!(take(&m4, PROOF)? == srp.m2, "pair-setup: the receiver's proof does not match");

    let encrypt = hkdf(&srp.key, b"Pair-Setup-Encrypt-Salt", b"Pair-Setup-Encrypt-Info");
    let ours = me.key.verifying_key().to_bytes();
    let signed = [&hkdf(&srp.key, b"Pair-Setup-Controller-Sign-Salt", b"Pair-Setup-Controller-Sign-Info")[..], me.id.as_bytes(), &ours].concat();
    let sub = tlv(&[(IDENTIFIER, me.id.as_bytes()), (PUBLIC_KEY, &ours), (SIGNATURE, &me.key.sign(&signed).to_bytes())]);
    let m6 = post(rtsp, "/pair-setup", &[(STATE, &[5]), (ENCRYPTED, &seal(&encrypt, b"PS-Msg05", &sub)?)])?;

    let sub = read_tlv(&open(&encrypt, b"PS-Msg06", &take(&m6, ENCRYPTED)?)?)?;
    let (id, key) = (take(&sub, IDENTIFIER)?, take(&sub, PUBLIC_KEY)?);
    let key = VerifyingKey::from_bytes(&key.as_slice().try_into().context("pair-setup: bad receiver key")?)?;
    let signed = [&hkdf(&srp.key, b"Pair-Setup-Accessory-Sign-Salt", b"Pair-Setup-Accessory-Sign-Info")[..], &id, key.as_bytes()].concat();
    key.verify(&signed, &signature(&sub)?).context("pair-setup: the receiver's signature does not match")?;
    save_peer(receiver, &Peer { id, key })
}

/// Pair-verify with a receiver paired before. Returns the X25519 secret.
pub fn pair_verify(rtsp: &mut Rtsp, receiver: &str) -> anyhow::Result<[u8; 32]> {
    rtsp.homekit = true;
    let me = identity()?;
    let peer = peer(receiver)?.with_context(|| format!("not paired with {receiver}: run sacast pair"))?;
    let ecdh = EphemeralSecret::random_from_rng(OsRng);
    let x_ours = PublicKey::from(&ecdh).to_bytes();
    let m2 = post(rtsp, "/pair-verify", &[(STATE, &[1]), (PUBLIC_KEY, &x_ours)])?;
    let x_theirs: [u8; 32] = take(&m2, PUBLIC_KEY)?.as_slice().try_into().context("pair-verify: bad receiver key")?;
    let secret = ecdh.diffie_hellman(&PublicKey::from(x_theirs)).to_bytes();
    let encrypt = hkdf(&secret, b"Pair-Verify-Encrypt-Salt", b"Pair-Verify-Encrypt-Info");

    let sub = read_tlv(&open(&encrypt, b"PV-Msg02", &take(&m2, ENCRYPTED)?)?)?;
    ensure!(take(&sub, IDENTIFIER)? == peer.id, "pair-verify: another receiver answered");
    peer.key
        .verify(&[&x_theirs[..], &peer.id, &x_ours].concat(), &signature(&sub)?)
        .context("pair-verify: the receiver's signature does not match")?;
    let signed = me.key.sign(&[&x_ours[..], me.id.as_bytes(), &x_theirs].concat()).to_bytes();
    let sub = tlv(&[(IDENTIFIER, me.id.as_bytes()), (SIGNATURE, &signed)]);
    post(rtsp, "/pair-verify", &[(STATE, &[3]), (ENCRYPTED, &seal(&encrypt, b"PV-Msg03", &sub)?)])?;
    Ok(secret)
}

/// One TLV8 request; fails on an error record (2: authentication, as with a wrong PIN).
fn post(rtsp: &mut Rtsp, path: &str, items: &[(u8, &[u8])]) -> anyhow::Result<HashMap<u8, Vec<u8>>> {
    let answer = read_tlv(&rtsp.ok("POST", path, "application/octet-stream", &tlv(items))?)?;
    if let Some(code) = answer.get(&ERROR) {
        bail!("{path}: the receiver refused, error {code:?}");
    }
    Ok(answer)
}

fn take(tlv: &HashMap<u8, Vec<u8>>, kind: u8) -> anyhow::Result<Vec<u8>> {
    tlv.get(&kind).cloned().with_context(|| format!("the receiver's answer has no record {kind}"))
}

fn signature(tlv: &HashMap<u8, Vec<u8>>) -> anyhow::Result<Signature> {
    Ok(Signature::from_bytes(&take(tlv, SIGNATURE)?.as_slice().try_into().context("bad signature length")?))
}

/// TLV8: type, length, value; a value over 255 bytes goes in consecutive pieces.
fn tlv(items: &[(u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (kind, value) in items {
        for piece in value.chunks(255) {
            out.extend_from_slice(&[*kind, piece.len() as u8]);
            out.extend_from_slice(piece);
        }
    }
    out
}

fn read_tlv(data: &[u8]) -> anyhow::Result<HashMap<u8, Vec<u8>>> {
    let mut map: HashMap<u8, Vec<u8>> = HashMap::new();
    let (mut at, mut last) = (0, None);
    while at < data.len() {
        let (kind, length) = (data[at], *data.get(at + 1).context("truncated TLV")? as usize);
        let value = data.get(at + 2..at + 2 + length).context("truncated TLV")?;
        if last == Some(kind) {
            map.entry(kind).or_default().extend_from_slice(value);
        } else {
            map.insert(kind, value.to_vec());
        }
        (at, last) = (at + 2 + length, Some(kind));
    }
    Ok(map)
}

struct Srp {
    a_pub: Vec<u8>,
    m1: [u8; 64],
    m2: [u8; 64],
    key: [u8; 64],
}

/// SRP-6a client side, with private value `a`: k = H(N | PAD(g)), u = H(PAD(A) | PAD(B)),
/// x = H(s | H("Pair-Setup:" PIN)), K = H(S), M1 = H(H(N) xor H(g) | H(I) | s | A | B | K).
fn srp_client(pin: &str, salt: &[u8], b_pub: &[u8], a: &BigUint) -> anyhow::Result<Srp> {
    let n = BigUint::parse_bytes(N_3072, 16).context("bad SRP group")?;
    let g = BigUint::from(G);
    let pad = |x: &BigUint| {
        let bytes = x.to_bytes_be();
        [vec![0; 384 - bytes.len()], bytes].concat()
    };
    let b = BigUint::from_bytes_be(b_pub);
    ensure!(&b % &n != BigUint::ZERO, "pair-setup: the receiver sent a bad SRP key");
    let a_pub = g.modpow(a, &n);
    let k = BigUint::from_bytes_be(&sha512(&[&n.to_bytes_be(), &pad(&g)]));
    let u = BigUint::from_bytes_be(&sha512(&[&pad(&a_pub), &pad(&b)]));
    let x = BigUint::from_bytes_be(&sha512(&[salt, &sha512(&[b"Pair-Setup:", pin.as_bytes()])]));
    let kgx = k * g.modpow(&x, &n) % &n;
    let s = ((&b + &n - kgx) % &n).modpow(&(a + u * x), &n);
    let key = sha512(&[&s.to_bytes_be()]);
    let (hn, hg) = (sha512(&[&n.to_bytes_be()]), sha512(&[&g.to_bytes_be()]));
    let xor: Vec<u8> = hn.iter().zip(hg).map(|(n, g)| n ^ g).collect();
    let a_pub = a_pub.to_bytes_be();
    let m1 = sha512(&[&xor, &sha512(&[b"Pair-Setup"]), salt, &a_pub, &b.to_bytes_be(), &key]);
    let m2 = sha512(&[&a_pub, &m1, &key]);
    Ok(Srp { a_pub, m1, m2, key })
}

fn sha512(parts: &[&[u8]]) -> [u8; 64] {
    parts.iter().fold(Sha512::new(), |h, p| h.chain_update(p)).finalize().into()
}

fn hkdf(secret: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    Hkdf::<Sha512>::new(Some(salt), secret).expand(info, &mut out).expect("32 bytes is a valid HKDF length");
    out
}

/// ChaCha20-Poly1305 with an 8-byte message label as nonce, after 4 zero bytes.
fn seal(key: &[u8; 32], label: &[u8; 8], data: &[u8]) -> anyhow::Result<Vec<u8>> {
    let nonce = [&[0; 4][..], label].concat();
    ChaCha20Poly1305::new(key.into()).encrypt(nonce.as_slice().into(), data).map_err(|_| anyhow::anyhow!("cannot encrypt"))
}

fn open(key: &[u8; 32], label: &[u8; 8], data: &[u8]) -> anyhow::Result<Vec<u8>> {
    let nonce = [&[0; 4][..], label].concat();
    ChaCha20Poly1305::new(key.into()).decrypt(nonce.as_slice().into(), data).map_err(|_| anyhow::anyhow!("cannot decrypt the receiver's message"))
}

/// The pairings file: our identity on a line `me`, then one line per receiver: its device id,
/// its pairing id and its key, in hex.
fn pairings_file() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    config.unwrap_or_else(std::env::temp_dir).join("sacast/pairings.tsv")
}

fn lines() -> Vec<Vec<String>> {
    std::fs::read_to_string(pairings_file()).unwrap_or_default().lines().map(|l| l.split('\t').map(str::to_string).collect()).collect()
}

/// Our identity, made and saved on first use.
fn identity() -> anyhow::Result<Identity> {
    if let Some([_, id, seed]) = lines().iter().find(|l| l[0] == "me").map(Vec::as_slice) {
        let seed: [u8; 32] = unhex(seed).and_then(|s| s.try_into().ok()).context("bad key in the pairings file")?;
        return Ok(Identity { id: id.clone(), key: SigningKey::from_bytes(&seed) });
    }
    let mut id = [0; 16];
    OsRng.fill_bytes(&mut id);
    let h = hex(&id).to_uppercase();
    let me = Identity { id: format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]), key: SigningKey::generate(&mut OsRng) };
    write_line("me", &[me.id.clone(), hex(&me.key.to_bytes())])?;
    Ok(me)
}

/// True when the pairings file has `receiver`'s key.
pub fn is_paired(receiver: &str) -> bool {
    lines().iter().any(|l| l[0] == receiver)
}

fn peer(receiver: &str) -> anyhow::Result<Option<Peer>> {
    let lines = lines();
    let Some([_, id, key]) = lines.iter().find(|l| l[0] == receiver).map(Vec::as_slice) else { return Ok(None) };
    let key: [u8; 32] = unhex(key).and_then(|k| k.try_into().ok()).context("bad key in the pairings file")?;
    Ok(Some(Peer { id: unhex(id).context("bad id in the pairings file")?, key: VerifyingKey::from_bytes(&key)? }))
}

fn save_peer(receiver: &str, peer: &Peer) -> anyhow::Result<()> {
    write_line(receiver, &[hex(&peer.id), hex(peer.key.as_bytes())])
}

/// Replace the line that starts with `name`, or add it. The file holds our private key: it is
/// created readable by the user only.
fn write_line(name: &str, fields: &[String]) -> anyhow::Result<()> {
    let mut lines: Vec<_> = lines().into_iter().filter(|l| l[0] != name).collect();
    lines.push([vec![name.to_string()], fields.to_vec()].concat());
    let path = pairings_file();
    std::fs::create_dir_all(path.parent().context("no config folder")?)?;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
    file.write_all(lines.iter().map(|l| l.join("\t") + "\n").collect::<String>().as_bytes())?;
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_long_tlv_values() {
        let long = vec![7; 384];
        let data = tlv(&[(STATE, &[2]), (PUBLIC_KEY, &long), (SALT, &[1, 2])]);
        let map = read_tlv(&data).unwrap();
        assert_eq!((map[&STATE].as_slice(), map[&PUBLIC_KEY].len(), map[&SALT].as_slice()), (&[2][..], 384, &[1, 2][..]));
    }

    /// The server side of SRP-6a, from RFC 5054, must reach the same key and accept the proof.
    #[test]
    fn srp_agrees_with_the_server_side() {
        let n = BigUint::parse_bytes(N_3072, 16).unwrap();
        let g = BigUint::from(G);
        let pad = |x: &BigUint| [vec![0; 384 - x.to_bytes_be().len()], x.to_bytes_be()].concat();
        let salt = [3; 16];
        let x = BigUint::from_bytes_be(&sha512(&[&salt, &sha512(&[b"Pair-Setup:", b"1234"])]));
        let v = g.modpow(&x, &n);
        let b = BigUint::from(123_456_789u64);
        let k = BigUint::from_bytes_be(&sha512(&[&n.to_bytes_be(), &pad(&g)]));
        let b_pub = (k * &v + g.modpow(&b, &n)) % &n;

        let srp = srp_client("1234", &salt, &b_pub.to_bytes_be(), &BigUint::from(987_654_321u64)).unwrap();
        let a_pub = BigUint::from_bytes_be(&srp.a_pub);
        let u = BigUint::from_bytes_be(&sha512(&[&pad(&a_pub), &pad(&b_pub)]));
        let s = (a_pub * v.modpow(&u, &n)).modpow(&b, &n);
        assert_eq!(srp.key, sha512(&[&s.to_bytes_be()]));
        assert_ne!(srp_client("4321", &salt, &b_pub.to_bytes_be(), &BigUint::from(987_654_321u64)).unwrap().key, srp.key);
    }

    #[test]
    fn seals_and_opens() {
        let sealed = seal(&[1; 32], b"PS-Msg05", b"hello").unwrap();
        assert_eq!(open(&[1; 32], b"PS-Msg05", &sealed).unwrap(), b"hello");
        assert!(open(&[1; 32], b"PS-Msg06", &sealed).is_err());
    }
}
