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

use std::collections::BTreeMap;

use ksni::menu::{StandardItem, SubMenu};
use ksni::{MenuItem, ToolTip};

use crate::device::CastDevice;

/// What the user clicked.
pub enum Action {
    /// A listed receiver.
    Choose(CastDevice),
    /// Search the network again.
    Rescan,
    /// Forget the receivers that did not answer: asked first, then confirmed.
    Forget,
    Forgotten,
    TerminalMenu,
    Quit,
}

/// What the tray shows, built by the loop from the menu state.
#[derive(Clone, Default, PartialEq)]
pub struct View {
    /// Receivers found, each with whether it answered since the last scan.
    pub devices: Vec<(CastDevice, bool)>,
    pub status: String,
}

// Menu icons: PNG drawn from media/menu/*.svg (albert-go's line style), rendered at 32 px with
// `inkscape x.svg -w 32 -h 32 -o x.png`.
const ICON_DEVICE: &[u8] = include_bytes!("../../media/menu/device.png");
/// The same drawing in gray, for a receiver not answering.
const ICON_DEVICE_SILENT: &[u8] = include_bytes!("../../media/menu/device-silent.png");
/// The same two with an apple in the screen, for the real Apple TVs.
const ICON_APPLETV: &[u8] = include_bytes!("../../media/menu/appletv.png");
const ICON_APPLETV_SILENT: &[u8] = include_bytes!("../../media/menu/appletv-silent.png");
const ICON_TERMINAL: &[u8] = include_bytes!("../../media/menu/terminal.png");
const ICON_QUIT: &[u8] = include_bytes!("../../media/menu/quit.png");
const ICON_RESCAN: &[u8] = include_bytes!("../../media/menu/rescan.png");
const ICON_FORGET: &[u8] = include_bytes!("../../media/menu/forget.png");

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

    /// One receiver: its name, what it asks, and gray when it did not answer.
    fn device_item(&self, device: &CastDevice, answered: bool) -> MenuItem<Self> {
        let device = device.clone();
        let asks = match (device.password, device.pin) {
            (true, _) => " (password)",
            (_, true) => " (PIN)",
            _ => "",
        };
        let name = format!("{}{asks}", label(&device.name));
        StandardItem {
            // The menu shows these in dark gray: there before, silent now.
            label: if answered { name } else { format!("{name} (not answering)") },
            icon_data: match (device.is_apple_tv(), answered) {
                (true, true) => ICON_APPLETV,
                (true, false) => ICON_APPLETV_SILENT,
                (false, true) => ICON_DEVICE,
                (false, false) => ICON_DEVICE_SILENT,
            }
            .to_vec(),
            activate: Box::new(move |t: &mut Self| t.send(Action::Choose(device.clone()))),
            ..Default::default()
        }
        .into()
    }

    /// `entries` as one submenu per place, then the receivers of the small places as they are.
    fn grouped(&self, entries: Vec<&(CastDevice, bool)>, icon: &[u8]) -> Vec<MenuItem<Self>> {
        let mut places: BTreeMap<String, Vec<&(CastDevice, bool)>> = BTreeMap::new();
        for entry in entries {
            places.entry(group_of(&entry.0.name)).or_default().push(entry);
        }
        // A place of fewer than MIN_GROUP receivers does not get a submenu.
        let (mut places, small): (Vec<_>, Vec<_>) = places.into_iter().partition(|(_, members)| members.len() >= MIN_GROUP);
        places.sort_by_key(|(name, members)| (std::cmp::Reverse(members.len()), name.clone()));
        let mut items: Vec<MenuItem<Self>> = places
            .into_iter()
            .map(|(name, members)| {
                SubMenu {
                    label: format!("{} ({})", label(&name), members.len()),
                    icon_data: icon.to_vec(),
                    submenu: members.into_iter().map(|(device, answered)| self.device_item(device, *answered)).collect(),
                    ..Default::default()
                }
                .into()
            })
            .collect();
        let mut single: Vec<_> = small.into_iter().flat_map(|(_, members)| members).collect();
        single.sort_by_key(|(device, _)| device.name.to_lowercase());
        items.extend(single.into_iter().map(|(device, answered)| self.device_item(device, *answered)));
        items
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
        // The real Apple TVs first, in submenus by place: 75 receivers do not fit in one menu.
        // The others (Android boxes, panels, PCs, Macs) imitate them, and wait in one submenu.
        let (apple, others): (Vec<_>, Vec<_>) = self.view.devices.iter().partition(|(device, _)| device.is_apple_tv());
        let mut items = self.grouped(apple, ICON_APPLETV);
        if !others.is_empty() {
            items.push(
                SubMenu { label: format!("Other receivers ({})", others.len()), icon_data: ICON_DEVICE_SILENT.to_vec(), submenu: self.grouped(others, ICON_DEVICE), ..Default::default() }
                    .into(),
            );
        }
        if items.is_empty() {
            items.push(StandardItem { label: "Searching for Apple TVs...".into(), enabled: false, ..Default::default() }.into());
        }
        items.push(MenuItem::Separator);
        items.push(self.item("Search again", ICON_RESCAN, || Action::Rescan));
        if self.view.devices.iter().any(|(_, answered)| !answered) {
            items.push(self.item("Forget the receivers not answering...", ICON_FORGET, || Action::Forget));
        }
        items.push(self.item("Terminal menu", ICON_TERMINAL, || Action::TerminalMenu));
        items.push(self.item("Quit", ICON_QUIT, || Action::Quit));
        items
    }
}

/// A place with fewer receivers than this gets no submenu.
const MIN_GROUP: usize = 3;

/// The submenu of a receiver, from its name. At school the names carry the place: "Apple TV D02"
/// is in building D, "COL-A11-PROF" and "PRIM-CE2F" start with the school. "Apple TV X" groups by the
/// letter, the others by what comes before the first dash, space or digit.
// Limit: made for this school's names; elsewhere most receivers end up in "Others".
fn group_of(name: &str) -> String {
    let lower = name.to_lowercase();
    if let Some(rest) = lower.strip_prefix("apple tv") {
        return match rest.trim().chars().next().filter(char::is_ascii_alphabetic) {
            Some(letter) => format!("Apple TV {}", letter.to_ascii_uppercase()),
            None => "Apple TV".into(),
        };
    }
    let word = name.split(|c: char| c == '-' || c == ' ' || c.is_ascii_digit()).next().unwrap_or(name);
    // "COL", "Lyc" and "LYC" are one school.
    if word.len() <= 4 && word.is_ascii() {
        word.to_uppercase()
    } else {
        word.to_string()
    }
}

/// A menu label shows `text` as is: an underscore alone marks the access key.
fn label(text: &str) -> String {
    text.replace('_', "__")
}

/// Ask to confirm forgetting `count` receivers. False when refused, or when kdialog is missing.
pub fn confirm_forget(count: usize) -> bool {
    let text = format!("Forget the {count} receiver(s) not answering?\nA receiver comes back once it answers again.");
    match Command::new("kdialog").args(["--title", "sacast", "--warningyesno", &text]).status() {
        Ok(status) => status.success(),
        Err(e) => {
            tracing::warn!("kdialog: {e}");
            false
        }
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

    /// The menu as text: a submenu's items follow it, indented.
    fn labels(tray: &Tray) -> Vec<String> {
        fn flatten(items: Vec<MenuItem<Tray>>, indent: &str, out: &mut Vec<String>) {
            for item in items {
                match item {
                    MenuItem::Standard(i) => out.push(format!("{indent}{}", i.label)),
                    MenuItem::SubMenu(s) => {
                        out.push(format!("{indent}{} >", s.label));
                        flatten(s.submenu, &format!("{indent}  "), out);
                    }
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        flatten(tray.menu(), "", &mut out);
        out
    }

    fn device(name: &str, model: &str, password: bool, pin: bool) -> CastDevice {
        CastDevice { id: name.into(), name: name.into(), model: model.into(), ip: [10, 0, 0, 7].into(), port: 7000, password, pin }
    }

    #[test]
    fn groups_receivers_by_place() {
        assert_eq!(group_of("Apple TV D02"), "Apple TV D");
        assert_eq!(group_of("APPLE TV G04"), "Apple TV G");
        assert_eq!(group_of("Apple TV D04 (2)"), "Apple TV D");
        assert_eq!(group_of("COL-A11-PROF"), "COL");
        assert_eq!(group_of("Lyc-f12"), "LYC");
        assert_eq!(group_of("LYC-F11 (2)"), "LYC");
        assert_eq!(group_of("PRIM-CE2F"), "PRIM");
        assert_eq!(group_of("EShare-2288"), "EShare");
        assert_eq!(group_of("iiyamaShare2067"), "iiyamaShare");
        assert_eq!(group_of("Maternelle"), "Maternelle");
        assert_eq!(group_of("MacBook Air de Clara"), "MacBook");
        assert_eq!(group_of("Apple TV"), "Apple TV");
    }

    #[test]
    fn puts_the_real_apple_tvs_first_and_the_others_in_one_submenu() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut tray = Tray::new(tx);
        assert_eq!(labels(&tray), ["Searching for Apple TVs...", "Search again", "Terminal menu", "Quit"]);
        let hd = |name: &str| (device(name, "AppleTV5,3", true, false), true);
        tray.view.devices = vec![
            hd("Apple TV D02"),
            hd("Apple TV D03"),
            hd("Apple TV D04"),
            hd("APPLE TV PS1"),
            (device("COL-A14", "AppleTV3,2", false, false), true),
            (device("COL-A_15", "AppleTV3,2", false, false), true),
            (device("COL-B21", "AppleTV3,2", false, true), true),
            (device("LYC-F11", "AppleTV3,2", false, false), false),
        ];
        assert_eq!(
            labels(&tray),
            [
                "Apple TV D (3) >",
                "  Apple TV D02 (password)",
                "  Apple TV D03 (password)",
                "  Apple TV D04 (password)",
                "APPLE TV PS1 (password)",
                "Other receivers (4) >",
                "  COL (3) >",
                "    COL-A14",
                "    COL-A__15",
                "    COL-B21 (PIN)",
                "  LYC-F11 (not answering)",
                "Search again",
                "Forget the receivers not answering...",
                "Terminal menu",
                "Quit"
            ]
        );
        // All answering: nothing to forget.
        tray.view.devices[7].1 = true;
        assert!(!labels(&tray).iter().any(|l| l.starts_with("Forget")));
        // No Apple TV found yet: the others alone.
        tray.view.devices.retain(|(d, _)| !d.is_apple_tv());
        assert_eq!(labels(&tray)[0], "Other receivers (4) >");
    }
}
