//! main.rs
//! sacast: cast the screen and sound of a Linux Wayland desktop to a screen mirroring receiver.
//! This file sets up the log, reads the command line and runs the command:
//!   capture/ (PC side), device/ (finding receivers), sender/ (the receiver protocol, a stub
//!   for now), menu/ (terminal interface), tray/ (icon in the notification area), session/ (how a
//!   cast runs).
//!
//! Author: O. Booklage
//! Date: October 2026
//! Licence: MIT

mod capture;
mod cli;
mod device;
mod menu;
mod sender;
mod session;
mod tray;

use std::io::{IsTerminal, Write};
use std::time::Duration;

use anyhow::bail;
use clap::Parser;
use cli::{Cli, Command};
use session::{pick_device, spin, stop_flag, Out};
use tracing_subscriber::EnvFilter;

/// Set while the menu runs: logs go to this file, opened once.
static MENU_LOG: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();

/// File `name` on the per-user tmpfs (private, cleared at logout): the logs of the menu and the tray.
fn runtime_file(name: &str) -> std::path::PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, Into::into).join(name)
}

fn main() -> anyhow::Result<()> {
    // RUST_LOG prints to stderr. The menu owns the terminal: it logs to a file instead, always,
    // so a problem seen in the menu can be read afterwards.
    let verbose = std::env::var_os("RUST_LOG").is_some();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("sacast=info")))
        .with_ansi(false)
        .with_writer(move || -> Box<dyn Write> {
            if let Some(file) = MENU_LOG.get() {
                Box::new(file)
            } else if verbose {
                Box::new(std::io::stderr())
            } else {
                Box::new(std::io::sink())
            }
        })
        .init();

    // `sacast` alone opens the cast menu.
    let cli = if std::env::args_os().len() == 1 { Cli::parse_from(["sacast", "cast"]) } else { Cli::parse() };
    match cli.command {
        Command::List { timeout } => {
            let devices = spin(session::SEARCHING, || device::discovery::discover(Duration::from_secs(timeout)))?;
            if devices.is_empty() {
                bail!("{}", device::discovery::NONE_FOUND);
            }
            for d in devices {
                println!("{}\t{}:{}\t{}\t{}\t{}", d.name, d.ip, d.port, d.model, d.id, if d.password { "password" } else if d.pin { "pin" } else { "-" });
            }
            Ok(())
        }
        Command::Info { device, raw } => {
            let device = pick_device(device.as_deref())?;
            let mut rtsp = sender::rtsp::Rtsp::connect(std::net::SocketAddr::from((device.ip, device.port)))?;
            let (info, plist) = sender::info::fetch(&mut rtsp)?;
            println!("{info}");
            // Shows which step an access code blocks, on a receiver that asks one.
            // HomeKit if we paired with it (sacast pair), else legacy pairing.
            let paired = if sender::hap::is_paired(&device.id) {
                sender::hap::pair_verify(&mut rtsp, &device.id).map(|_| ())
            } else {
                sender::pair::pair(&mut rtsp).map(|_| ())
            };
            match paired {
                Ok(_) => println!("pairing\tok"),
                Err(e) => println!("pairing\t{e:#}"),
            }
            if raw {
                plist.to_writer_xml(std::io::stdout())?;
                println!();
            }
            Ok(())
        }
        Command::Pair { device } => {
            let device = pick_device(device.as_deref())?;
            let address = std::net::SocketAddr::from((device.ip, device.port));
            sender::hap::pair_setup(&mut sender::rtsp::Rtsp::connect(address)?, &device.id, || {
                print!("PIN shown on {}: ", device.name);
                std::io::stdout().flush()?;
                let mut pin = String::new();
                std::io::stdin().read_line(&mut pin)?;
                Ok(pin)
            })?;
            // A new connection, as a cast will open: the saved keys must be enough.
            sender::hap::pair_verify(&mut sender::rtsp::Rtsp::connect(address)?, &device.id)?;
            println!("paired with {}", device.name);
            Ok(())
        }
        Command::Cast { device, audio_delay, stream } => {
            let settings = menu::Settings { stream, audio_delay };
            // In a terminal without --device, the menu picks the receiver and runs the casts.
            let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            if device.is_none() && interactive {
                return session::run_menu(settings);
            }
            // Find the receiver before the portal dialog, so a typo fails fast.
            let device = pick_device(device.as_deref())?;
            let screen = capture::ScreenCast::open()?;
            session::cast_screen(&device, &settings, &screen, stop_flag()?, &Out::Term)
        }
        Command::Tray => session::run_tray(),
    }
}
