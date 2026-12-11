//! tray/
//! Icon in the desktop's notification area (StatusNotifierItem, through ksni): the Apple TVs
//! found and a few actions. Its items send actions to session/tray_loop.rs; this file only
//! shows what the loop gives it. Errors and details show as KDE notifications.
//!
//! Author: O. Booklage
//! Date: November 2026
//! Licence: MIT

use std::process::Command;
use std::sync::mpsc::Sender;

use ksni::menu::StandardItem;
use ksni::{MenuItem, ToolTip};

use crate::device::CastDevice;

/// What the user clicked.
pub enum Action {
    /// A listed receiver.
    Choose(CastDevice),
    /// Search the network again.
    Rescan,
    TerminalMenu,
    Quit,
}

/// What the tray shows, built by the loop from the menu state.
#[derive(Clone, Default, PartialEq)]
pub struct View {
    pub devices: Vec<CastDevice>,
    pub status: String,
}

// Menu icons: PNG drawn from media/menu/*.svg (albert-go's line style), rendered at 32 px with
// `inkscape x.svg -w 32 -h 32 -o x.png`.
const ICON_DEVICE: &[u8] = include_bytes!("../../media/menu/device.png");
const ICON_TERMINAL: &[u8] = include_bytes!("../../media/menu/terminal.png");
const ICON_QUIT: &[u8] = include_bytes!("../../media/menu/quit.png");
const ICON_RESCAN: &[u8] = include_bytes!("../../media/menu/rescan.png");

pub struct Tray {
    pub view: View,
    actions: Sender<Action>,
}

impl Tray {
    pub fn new(actions: Sender<Action>) -> Self {
        Self { view: View::default(), actions }
    }

    fn item(&self, label: &str, icon: &[u8], action: fn() -> Action) -> MenuItem<Self> {
        StandardItem {
            label: label.into(),
            icon_data: icon.to_vec(),
            activate: Box::new(move |t: &mut Self| t.send(action())),
            ..Default::default()
        }
        .into()
    }

    fn send(&self, action: Action) {
        // The loop is gone only when sacast quits.
        let _ = self.actions.send(action);
    }
}

impl ksni::Tray for Tray {
    // A left click opens the menu too: the tray has no window to show.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "sacast".into()
    }

    fn title(&self) -> String {
        "sacast".into()
    }

    // Monochrome icon the desktop recolors for a light or a dark panel, written by
    // write_icons(). Given as IconThemePath, Plasma reads it with a new icon loader: its own,
    // made before write_icons(), kept showing the application icon until it restarted.
    fn icon_theme_path(&self) -> String {
        icon_dir().map(|dir| dir.to_string_lossy().into_owned()).unwrap_or_default()
    }

    fn icon_name(&self) -> String {
        "sacast-tray-apple-symbolic".into()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip { title: "sacast".into(), description: self.view.status.clone(), ..Default::default() }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = self
            .view
            .devices
            .iter()
            .map(|device| {
                let device = device.clone();
                StandardItem {
                    label: format!("{}{}", label(&device.name), access(&device).map_or(String::new(), |a| format!(" ({a})"))),
                    icon_data: ICON_DEVICE.to_vec(),
                    activate: Box::new(move |t: &mut Self| t.send(Action::Choose(device.clone()))),
                    ..Default::default()
                }
                .into()
            })
            .collect();
        if items.is_empty() {
            items.push(StandardItem { label: "Searching for Apple TVs...".into(), enabled: false, ..Default::default() }.into());
        }
        items.push(MenuItem::Separator);
        items.push(self.item("Search again", ICON_RESCAN, || Action::Rescan));
        items.push(self.item("Terminal menu", ICON_TERMINAL, || Action::TerminalMenu));
        items.push(self.item("Quit", ICON_QUIT, || Action::Quit));
        items
    }
}

/// A menu label shows `text` as is: an underscore alone marks the access key.
fn label(text: &str) -> String {
    text.replace('_', "__")
}

/// What the receiver asks before a cast, from its announcement. At school, the password given
/// at the start of the year is the PIN.
pub fn access(device: &CastDevice) -> Option<&'static str> {
    match (device.password, device.pin) {
        (true, _) => Some("password"),
        (_, true) => Some("PIN"),
        _ => None,
    }
}

/// Show `text` as a desktop notification for a few seconds, without waiting for it.
pub fn notify(text: &str) {
    let text = text.to_string();
    std::thread::spawn(move || {
        if let Err(e) = Command::new("kdialog").args(["--title", "sacast", "--icon", "sacast", "--passivepopup", &text, "8"]).status() {
            tracing::warn!("kdialog: {e}");
        }
    });
}

/// The user's icons: ~/.local/share/icons. Plasma 6.8 reads an IconThemePath only through
/// the usual icon directories, and a name it does not find falls back to "sacast", the
/// colored application icon.
fn icon_dir() -> Option<std::path::PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".local/share")));
    data.map(|data| data.join("icons"))
}

/// Write the tray icon to the user's hicolor theme.
pub fn write_icons() -> std::io::Result<()> {
    // Drawn on a 22 px grid, the size of a Plasma panel icon.
    const ICONS: [(&str, &str); 1] = [("sacast-tray-apple-symbolic.svg", include_str!("../../media/tray/sacast-tray-apple-symbolic.svg"))];
    let dir = icon_dir().ok_or(std::io::ErrorKind::NotFound)?.join("hicolor/scalable/status");
    std::fs::create_dir_all(&dir)?;
    // Rewritten only when different: rewriting at each start made Plasma miss them and show
    // the application icon.
    ICONS
        .iter()
        .filter(|(name, svg)| !std::fs::read_to_string(dir.join(name)).is_ok_and(|old| old == *svg))
        .try_for_each(|(name, svg)| std::fs::write(dir.join(name), svg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray as _;

    fn labels(tray: &Tray) -> Vec<String> {
        tray.menu()
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Standard(i) => Some(i.label),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn lists_the_apple_tvs_and_what_they_ask() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut tray = Tray::new(tx);
        assert_eq!(labels(&tray), ["Searching for Apple TVs...", "Search again", "Terminal menu", "Quit"]);
        let device = |name: &str, password, pin| CastDevice {
            id: name.into(),
            name: name.into(),
            model: "AppleTV3,2".into(),
            ip: [10, 0, 0, 7].into(),
            port: 7000,
            password,
            pin,
        };
        tray.view.devices = vec![device("COL_A22", false, true), device("LYC-F11", false, false), device("PROF", true, true)];
        assert_eq!(
            labels(&tray),
            ["COL__A22 (PIN)", "LYC-F11", "PROF (password)", "Search again", "Terminal menu", "Quit"]
        );
    }
}
