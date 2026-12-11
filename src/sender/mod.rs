//! sender/
//! The receiver protocol, step by step (ROADMAP.md): the receiver's info (info.rs), pairing
//! without PIN (pair.rs), session setup (setup.rs), then the video (mirror.rs). No sound yet,
//! and no FairPlay: the video reaches only the patched UxPlay.
//!
//! Author: O. Booklage
//! Date: October 2026
//! Licence: MIT

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use gstreamer as gst;
use gstreamer::prelude::*;

use crate::capture::{Capture, ScreenCast};
use crate::menu::{Settings, Status};
use crate::session::Out;

pub mod info;
pub mod mirror;
pub mod pair;
pub mod rtsp;
pub mod setup;

pub const NO_VIDEO: &str = "no video sent: frames are captured, then dropped";

/// Cast `screen` to `receiver` until `stop`. If the session cannot start, the capture runs
/// anyway and drops its frames, so the menu's stats (bitrate, lost frames, CPU) still work.
pub fn cast(receiver: SocketAddr, name: &str, s: &Settings, screen: &ScreenCast, stop: &AtomicBool, out: &Out) -> anyhow::Result<()> {
    let mut session = match start(receiver, s.stream.resolution) {
        Ok(session) => Some(session),
        Err(e) => {
            tracing::warn!(%receiver, name, "{NO_VIDEO}: {e:#}");
            out.say(&format!("{name}: {NO_VIDEO} ({e:#})"));
            None
        }
    };
    let capture = Capture::start(screen, &s.stream, s.audio_delay)?;
    let sink = capture.element("sink").context("no video appsink in the pipeline")?;
    let bytes = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&bytes);
    out.send(Status::Served(Box::new(move || counted.load(Ordering::Relaxed))));
    out.send(Status::Dropped(Arc::clone(&capture.dropped)));
    while !stop.load(Ordering::SeqCst) {
        // Timed pull: the stop flag is checked at least every 100 ms.
        let Some(sample) = sink.emit_by_name::<Option<gst::Sample>>("try-pull-sample", &[&100_000_000u64]) else { continue };
        let Some(buffer) = sample.buffer() else { continue };
        bytes.fetch_add(buffer.size() as u64, Ordering::Relaxed);
        if let Some(Session { rtsp, mirror, feedback, .. }) = session.as_mut() {
            mirror.send(buffer.map_readable()?.as_slice()).context("the receiver stopped taking the video")?;
            // The receiver drops a sender that stays silent: UxPlay expects this every 2 s.
            if feedback.elapsed() >= Duration::from_secs(2) {
                rtsp.ok("POST", "/feedback", "", &[])?;
                *feedback = Instant::now();
            }
        }
    }
    Ok(())
}

/// What a cast keeps open: the RTSP connection (closing it ends the session), the timing socket
/// and the video stream, and when the last feedback went.
struct Session {
    rtsp: rtsp::Rtsp,
    _timing: UdpSocket,
    mirror: mirror::Mirror,
    feedback: Instant,
}

fn start(receiver: SocketAddr, size: (u32, u32)) -> anyhow::Result<Session> {
    let mut rtsp = rtsp::Rtsp::connect(receiver)?;
    let (info, _) = info::fetch(&mut rtsp)?;
    tracing::info!(%receiver, ?info, access = ?info.access(), "receiver info");
    let secret = pair::pair(&mut rtsp)?;
    // shortcut: the receiver's clock requests go unanswered; answer them for audio sync.
    let timing = UdpSocket::bind(("0.0.0.0", 0))?;
    let stream = setup::start(&mut rtsp, &secret, timing.local_addr()?.port())?;
    let mirror = mirror::Mirror::connect(receiver.ip(), &stream, size)?;
    tracing::info!(%receiver, port = stream.port, "mirror stream open");
    Ok(Session { rtsp, _timing: timing, mirror, feedback: Instant::now() })
}
