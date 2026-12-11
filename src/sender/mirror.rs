//! mirror.rs
//! The video stream on the mirror TCP port. Each packet is a 128-byte header then a payload.
//! Header, little-endian: payload size (4), type (1: 0 frame, 1 SPS/PPS), 0x10 for a key
//! frame (1), option (2), timestamp (8, Q32.32 seconds), then for SPS/PPS the size of the
//! image as floats. A frame's NAL units are length-prefixed and encrypted with AES-128-CTR,
//! one keystream across all frames; SPS/PPS go in clear, as an avcC record, just before the
//! key frame and with its timestamp. Layout read from UxPlay's receiver (GPL: no code copied).
//!
//! Author: O. Booklage
//! Date: December 2026
//! Licence: MIT

use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aes::cipher::{KeyIvInit, StreamCipher};
use anyhow::Context;

use super::pair::Aes128Ctr;
use super::setup::Stream;

const NAL_SPS: u8 = 7;
const NAL_PPS: u8 = 8;
const NAL_IDR: u8 = 5;
const NAL_AUD: u8 = 9;

pub struct Mirror {
    socket: TcpStream,
    cipher: Aes128Ctr,
    size: (u32, u32),
}

impl Mirror {
    /// Open the mirror stream on `ip` with the port and keys from `SETUP`, for frames of `size`.
    pub fn connect(ip: std::net::IpAddr, stream: &Stream, size: (u32, u32)) -> anyhow::Result<Self> {
        let address = SocketAddr::new(ip, stream.port);
        let socket = TcpStream::connect_timeout(&address, Duration::from_secs(5)).with_context(|| format!("cannot open the mirror stream on {address}"))?;
        socket.set_nodelay(true)?;
        Ok(Self { socket, cipher: Aes128Ctr::new(&stream.key.into(), &stream.iv.into()), size })
    }

    /// Send one access unit, as the encoder gives it (Annex B: start codes between NAL units).
    pub fn send(&mut self, access_unit: &[u8]) -> anyhow::Result<()> {
        let time = now();
        let packets = packets(access_unit, time, self.size, &mut self.cipher);
        for packet in packets {
            self.socket.write_all(&packet)?;
        }
        Ok(())
    }
}

/// The packets for one access unit: SPS/PPS first if it has them, then the frame.
fn packets(access_unit: &[u8], time: u64, size: (u32, u32), cipher: &mut Aes128Ctr) -> Vec<Vec<u8>> {
    let units = nal_units(access_unit);
    let find = |kind| units.iter().find(|u| u[0] & 0x1f == kind);
    let mut packets = Vec::new();
    if let (Some(sps), Some(pps)) = (find(NAL_SPS), find(NAL_PPS)) {
        // avcC: version, profile, compatibility, level, 4-byte lengths, one SPS, one PPS.
        let mut avcc = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1];
        avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(sps);
        avcc.push(1);
        avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(pps);
        let mut head = header(avcc.len(), 1, 0, time);
        // Option 0x16: the stream runs (0x56 would pause it).
        head[6] = 0x16;
        head[7] = 0x01;
        let (w, h) = (size.0 as f32, size.1 as f32);
        for (at, value) in [(16, w), (20, h), (40, w), (44, h), (56, w), (60, h)] {
            head[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        packets.push([head.as_slice(), &avcc].concat());
    }
    let mut payload = Vec::new();
    for unit in units.iter().filter(|u| ![NAL_SPS, NAL_PPS, NAL_AUD].contains(&(u[0] & 0x1f))) {
        payload.extend_from_slice(&(unit.len() as u32).to_be_bytes());
        payload.extend_from_slice(unit);
    }
    if !payload.is_empty() {
        let key_frame = if find(NAL_IDR).is_some() { 0x10 } else { 0 };
        cipher.apply_keystream(&mut payload);
        packets.push([header(payload.len(), 0, key_frame, time).as_slice(), &payload].concat());
    }
    packets
}

fn header(payload: usize, kind: u8, key_frame: u8, time: u64) -> [u8; 128] {
    let mut head = [0; 128];
    head[..4].copy_from_slice(&(payload as u32).to_le_bytes());
    head[4] = kind;
    head[5] = key_frame;
    head[8..16].copy_from_slice(&time.to_le_bytes());
    head
}

/// The NAL units of an Annex B stream, without their start codes.
fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i..i + 3] == [0, 0, 1] {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let ends = starts.iter().skip(1).map(|&s| s - 3).chain([stream.len()]);
    starts
        .iter()
        .zip(ends)
        // A NAL unit never ends with a zero byte: trailing zeros belong to the next start code.
        .map(|(&s, e)| {
            let mut unit = &stream[s..e];
            while let [rest @ .., 0] = unit {
                unit = rest;
            }
            unit
        })
        .filter(|u| !u.is_empty())
        .collect()
}

/// Wall clock as Q32.32 seconds since 1970.
fn now() -> u64 {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    (t.as_secs() << 32) | ((u64::from(t.subsec_nanos()) << 32) / 1_000_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_annex_b() {
        let stream = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4];
        assert_eq!(nal_units(&stream), [&[0x67, 1, 2][..], &[0x68, 3], &[0x65, 4]]);
    }

    #[test]
    fn sends_sps_pps_in_clear_then_the_frame_encrypted() {
        let key_frame = [0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1, 0x67, 0x64, 0, 0x28, 0xac, 0, 0, 0, 1, 0x68, 0xee, 0, 0, 1, 0x65, 0x88, 0x84];
        let mut cipher = Aes128Ctr::new(&[7; 16].into(), &[9; 16].into());
        let p = packets(&key_frame, 42, (1920, 1080), &mut cipher);
        assert_eq!(p.len(), 2);
        // SPS/PPS: avcC with the SPS's profile and level, the image size, the same timestamp.
        assert_eq!((p[0][4], &p[0][8..16]), (1, &42u64.to_le_bytes()[..]));
        assert_eq!(f32::from_le_bytes(p[0][16..20].try_into().unwrap()), 1920.0);
        assert_eq!(&p[0][128..], [1, 0x64, 0, 0x28, 0xff, 0xe1, 0, 5, 0x67, 0x64, 0, 0x28, 0xac, 1, 0, 2, 0x68, 0xee]);
        // Frame: no AUD, IDR flag, length-prefixed then encrypted.
        assert_eq!((p[1][4], p[1][5], u32::from_le_bytes(p[1][..4].try_into().unwrap())), (0, 0x10, 7));
        let mut payload = p[1][128..].to_vec();
        Aes128Ctr::new(&[7; 16].into(), &[9; 16].into()).apply_keystream(&mut payload);
        assert_eq!(payload, [0, 0, 0, 3, 0x65, 0x88, 0x84]);
    }
}
