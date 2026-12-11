//! tray_loop.rs
//! Run the tray: take its clicks and the menu state (the receivers found) and show them on
//! the icon. Nothing is cast from it yet: a click on a receiver shows what it says about itself.
//!
//! Author: O. Booklage
//! Date: November 2026
//! Licence: MIT

use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context;
use ksni::blocking::TrayMethods;

use super::stop_flag;
use crate::menu;
use crate::tray::{self, Action};

/// Run the tray until Quit, or the end of the session.
pub fn run_tray() -> anyhow::Result<()> {
    let quit = stop_flag()?;
    // Started again from the application menu, a second tray would show a second icon.
    let lock = std::fs::File::create(crate::runtime_file("sacast-tray.lock"))?;
    if lock.try_lock().is_err() {
        eprintln!("sacast tray is already running.");
        return Ok(());
    }
    if let Ok(file) = std::fs::File::create(crate::runtime_file("sacast-tray.log")) {
        let _ = crate::MENU_LOG.set(file);
    }
    // Without it, the icon falls back to the installed application icon.
    if let Err(e) = tray::write_icons() {
        tracing::warn!("tray icons not written: {e}");
    }
    let (tx, actions) = mpsc::channel();
    // Started with the session, the tray may come before the desktop's panel: it waits for it.
    let icon = tray::Tray::new(tx.clone()).assume_sni_available(true).spawn().context("no notification area")?;
    let mut menu = menu::Menu::new();
    let mut shown = None;
    'run: while !quit.load(Ordering::SeqCst) {
        menu.poll();
        while let Ok(action) = actions.try_recv() {
            match action {
                Action::Choose(device) => tray::notify(&format!(
                    "{}\n{} at {}\n{}\nCasting is not written yet.",
                    device.name,
                    device.model,
                    device.ip,
                    match (device.password, device.pin) {
                        (true, _) => "Asks a password",
                        (_, true) => "Asks a PIN",
                        _ => "Asks nothing",
                    }
                )),
                Action::Rescan => menu.scan(),
                Action::Forget => {
                    let (count, tx) = (menu.devices().iter().filter(|(_, answered)| !answered).count(), tx.clone());
                    // In a thread: the icon keeps answering while the box is open.
                    std::thread::spawn(move || {
                        if tray::confirm_forget(count) {
                            let _ = tx.send(Action::Forgotten);
                        }
                    });
                }
                Action::Forgotten => menu.forget_silent(),
                Action::TerminalMenu => terminal_menu(),
                Action::Quit => break 'run,
            }
        }
        let view = view(&menu);
        if shown.as_ref() != Some(&view) {
            if icon.update(|t| t.view = view.clone()).is_none() {
                break;
            }
            shown = Some(view);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    icon.shutdown().wait();
    Ok(())
}

/// What the icon shows of the menu state.
fn view(menu: &menu::Menu) -> tray::View {
    let devices = menu.devices();
    let status = match (menu.scanning(), devices.len()) {
        (true, n) => format!("Searching, {n} found"),
        (false, n) => format!("{n} receivers"),
    };
    tray::View { devices, status }
}

/// Open the terminal menu in the first terminal emulator found.
fn terminal_menu() {
    // The desktop's choice first (xdg-terminal-exec, Debian alternatives), then the usual ones.
    // gnome-terminal wants "--" where the others take "-e".
    const TERMINALS: &[(&str, &[&str])] = &[
        ("xdg-terminal-exec", &[]),
        ("x-terminal-emulator", &["-e"]),
        ("konsole", &["-e"]),
        ("gnome-terminal", &["--"]),
        ("xfce4-terminal", &["-e"]),
        ("kitty", &["-e"]),
        ("alacritty", &["-e"]),
        ("foot", &["-e"]),
        ("xterm", &["-e"]),
    ];
    // After an upgrade, the running file is gone: the one installed then.
    let sacast = std::env::current_exe().ok().filter(|exe| exe.exists()).unwrap_or_else(|| "sacast".into());
    for (terminal, args) in TERMINALS {
        match Command::new(terminal).args(*args).arg(&sacast).spawn() {
            Ok(mut child) => return drop(std::thread::spawn(move || child.wait())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return tray::notify(&format!("{terminal} did not start: {e}")),
        }
    }
    tray::notify("No terminal emulator found: install konsole, gnome-terminal or xterm");
}
