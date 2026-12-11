//! discovery.rs
//! Find the receivers on the local network with mDNS. Used by `sacast list`, by `--device`
//! and by the menu's list.
//!
//! Author: O. Booklage
//! Date: October 2026
//! Licence: MIT

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use mdns_sd::{RecvTimeoutError, ResolvedService, ServiceDaemon, ServiceEvent};

/// Receivers that take video. Audio-only receivers use another type, not browsed.
const SERVICE_TYPE: &str = "_airplay._tcp.local.";

// mdns-sd asks at 0, 1, 3 and 7 s; the school network answers late: 12 s found 12 receivers,
// 20 s about 20, 30 s all 25.
pub const SCAN_TIMEOUT: Duration = Duration::from_secs(30);

/// A receiver, reached on its control port `port`.
#[derive(Debug, Clone, PartialEq)]
pub struct CastDevice {
    pub id: String,
    pub name: String,
    pub model: String,
    pub ip: Ipv4Addr,
    pub port: u16,
    /// The announcement says a password is asked (TXT `pw`, or the PasswordRequired status flag).
    pub password: bool,
    /// The announcement says a PIN is asked (TXT `pin`, or the PINRequired status flag).
    pub pin: bool,
}

impl CastDevice {
    fn from_service(info: &ResolvedService) -> Option<Self> {
        let txt = |key: &str| info.get_property_val_str(key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let instance = info.get_fullname().strip_suffix(SERVICE_TYPE).map(|n| n.trim_end_matches('.'));
        let ip = pick_address(info.get_addresses_v4().into_iter().collect(), local_address());
        Self::from_txt(txt, instance, ip, info.get_port())
    }

    /// A real Apple TV, from the model it announces. Receivers that are not one (Android boxes,
    /// interactive panels, PCs) announce "AppleTV3,2", the oldest model, since it takes the
    /// simplest protocol. At school, the 37 Apple TV HD ("AppleTV5,3") all ask a password.
    // Limit: a real Apple TV 3 (also "AppleTV3,2") counts as another receiver.
    pub fn is_apple_tv(&self) -> bool {
        self.model.starts_with("AppleTV") && self.model != "AppleTV3,2"
    }

    /// One line of the devices file: id, name, model, ip, port, password (0 or 1), pin (0 or 1),
    /// date of the last answer (Unix seconds), tab-separated.
    fn to_line(&self, seen: u64) -> String {
        let clean = |text: &str| text.replace(['\t', '\n'], " ");
        let (id, name, model) = (clean(&self.id), clean(&self.name), clean(&self.model));
        format!("{id}\t{name}\t{model}\t{}\t{}\t{}\t{}\t{seen}", self.ip, self.port, u8::from(self.password), u8::from(self.pin))
    }

    fn from_line(line: &str) -> Option<(Self, u64)> {
        let [id, name, model, ip, port, password, pin, seen]: [&str; 8] = line.split('\t').collect::<Vec<_>>().try_into().ok()?;
        let (ip, port) = (ip.parse().ok()?, port.parse().ok()?);
        let device = Self { id: id.into(), name: name.into(), model: model.into(), ip, port, password: password == "1", pin: pin == "1" };
        Some((device, seen.parse().ok()?))
    }

    /// Receiver from its TXT record, its instance name, its address (A record) and its SRV port.
    fn from_txt(txt: impl Fn(&str) -> Option<String>, instance: Option<&str>, ip: Option<Ipv4Addr>, port: u16) -> Option<Self> {
        let ip = ip?;
        let name = instance.filter(|n| !n.is_empty()).map_or_else(|| ip.to_string(), str::to_string);
        // deviceid is the receiver's MAC address: stable across address changes.
        let id = txt("deviceid").unwrap_or_else(|| format!("{ip}:{port}"));
        let model = txt("model").unwrap_or_else(|| "Receiver".into());
        let yes = |key: &str| txt(key).is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        // Status flags, a hex number like "0x4c": bit 3 is PINRequired, bit 7 PasswordRequired.
        let flags = txt("flags").and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()).unwrap_or(0);
        // Status flags, bit 3 is PINRequired, bit 7 PasswordRequired.
        let (password, pin) = (yes("pw") || flags & 0x80 != 0, yes("pin") || flags & 0x8 != 0);
        Some(Self { id, name, model, ip, port, password, pin })
    }
}

/// A device silent this long is forgotten: removed, or on a network not visited lately.
const FORGET_AFTER: u64 = 21 * 24 * 3600;
/// A date moves at most once a day, so answers every few seconds do not rewrite the file.
const DATE_STEP: u64 = 24 * 3600;

/// Remembered devices by id, with the date of their last answer.
type Memory = BTreeMap<String, (CastDevice, u64)>;

/// Devices seen before, kept because a busy network (a school at 10 am) may not let their
/// answers through: ~/.local/state/sacast/devices.tsv.
fn devices_file() -> std::path::PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".local/state")));
    state.unwrap_or_else(std::env::temp_dir).join("sacast/devices.tsv")
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The file's devices, minus those silent for `FORGET_AFTER`.
fn parse(text: &str, now: u64) -> Memory {
    text.lines()
        .filter_map(CastDevice::from_line)
        .filter(|(_, seen)| now.saturating_sub(*seen) < FORGET_AFTER)
        .map(|(d, seen)| (d.id.clone(), (d, seen)))
        .collect()
}

fn load(now: u64) -> Memory {
    parse(&std::fs::read_to_string(devices_file()).unwrap_or_default(), now)
}

/// Devices seen on earlier runs; none when the file is missing or unreadable.
pub fn remembered() -> Vec<CastDevice> {
    load(now()).into_values().map(|(d, _)| d).collect()
}

/// Date `device`'s answer in `memory`. True when its line changed: new device, new address
/// or name, or a date a day old.
fn update(memory: &mut Memory, device: &CastDevice, now: u64) -> bool {
    let fresh = |(old, seen): &(CastDevice, u64)| old.to_line(*seen) == device.to_line(*seen) && now.saturating_sub(*seen) < DATE_STEP;
    if memory.get(&device.id).is_some_and(fresh) {
        return false;
    }
    memory.insert(device.id.clone(), (device.clone(), now));
    true
}

/// `device` answered (mDNS or ping): remember it, and drop the devices silent for 3 weeks.
/// A failure only costs the memory, so it is logged and skipped.
pub fn seen(device: &CastDevice) {
    let now = now();
    let mut memory = load(now);
    if update(&mut memory, device, now) {
        save(&memory);
    }
}

/// Drop `ids` from the devices file: the user asked to forget them. They come back on their
/// next answer.
pub fn forget(ids: &[String]) {
    let mut memory = load(now());
    memory.retain(|id, _| !ids.contains(id));
    save(&memory);
}

fn save(memory: &Memory) {
    let path = devices_file();
    let text: String = memory.values().map(|(d, seen)| d.to_line(*seen) + "\n").collect();
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&path, text));
    if let Err(e) = written {
        tracing::warn!(path = %path.display(), "cannot remember the devices: {e}");
    }
}

/// Ids of the `devices` that answer one ping within 3 s, all pinged at once. 3 s: a loaded
/// school Wi-Fi answers late, not never. A school Wi-Fi drops most mDNS multicast but lets a
/// ping through.
// Limit: runs the system ping (iputils, in every Ubuntu); none answer if it is missing.
pub fn ping_all(devices: &[CastDevice]) -> Vec<String> {
    use std::process::{Command, Stdio};
    let children: Vec<_> = devices
        .iter()
        .filter_map(|d| {
            let child = Command::new("ping").args(["-c1", "-W3", &d.ip.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
            child.ok().map(|c| (&d.id, c))
        })
        .collect();
    children.into_iter().filter_map(|(id, mut c)| c.wait().ok().filter(|s| s.success()).map(|_| id.clone())).collect()
}

/// The PC's address on its network: the one a packet to the Internet would leave from.
/// Nothing is sent, connecting a UDP socket only picks the route.
fn local_address() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) => Some(ip),
        std::net::IpAddr::V6(_) => None,
    }
}

/// Of the addresses a receiver announces, the one on the PC's /24, else the lowest one.
/// UxPlay on this PC announced the Docker bridge address too, which a school PC cannot use.
/// ponytail: a /24 guess, read the interfaces' real masks if a school network is wider.
fn pick_address(mut addresses: Vec<Ipv4Addr>, local: Option<Ipv4Addr>) -> Option<Ipv4Addr> {
    addresses.sort();
    let same_network = |ip: &&Ipv4Addr| local.is_some_and(|local| ip.octets()[..3] == local.octets()[..3]);
    addresses.iter().find(same_network).or(addresses.first()).copied()
}

/// Browse the network for `timeout` and return the receivers found, sorted by name.
pub fn discover(timeout: Duration) -> anyhow::Result<Vec<CastDevice>> {
    let mut found = BTreeMap::new();
    browse(timeout, |device| {
        // Keyed by id: a receiver answers several times during the browse.
        found.insert(device.id.clone(), device);
        false
    })?;
    let mut devices: Vec<_> = found.into_values().collect();
    devices.sort_by_key(|d| d.name.to_lowercase());
    Ok(devices)
}

/// Find the receiver whose name (case-insensitive) or id is `query`.
/// Returns as soon as it answers, instead of waiting for the full timeout.
/// When it does not answer, the error lists the receivers seen during the same browse.
pub fn find(query: &str, timeout: Duration) -> anyhow::Result<CastDevice> {
    let mut hit = None;
    let mut seen = BTreeMap::new();
    browse(timeout, |device| {
        if is_named(&device, query) {
            hit = Some(device);
            return true;
        }
        seen.insert(device.id.clone(), device.name);
        false
    })?;
    if let Some(device) = hit {
        return Ok(device);
    }
    if seen.is_empty() {
        anyhow::bail!("{NONE_FOUND}");
    }
    let names: Vec<_> = seen.into_values().collect();
    anyhow::bail!("receiver {query:?} not found; available: {}", names.join(", "))
}

/// True when `query` is the receiver's id, or its name in any case (accented letters included).
fn is_named(device: &CastDevice, query: &str) -> bool {
    device.id == query || device.name.to_lowercase() == query.to_lowercase()
}

pub const NONE_FOUND: &str = "no receiver found (check that mDNS/UDP 5353 is not blocked)";

/// Call `on_device` for each resolved receiver until it returns true or `timeout` expires.
pub fn browse(timeout: Duration, mut on_device: impl FnMut(CastDevice) -> bool) -> anyhow::Result<()> {
    let mdns = ServiceDaemon::new()?;
    let browser = mdns.browse(SERVICE_TYPE)?;
    let deadline = Instant::now() + timeout;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match browser.recv_timeout(left) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                tracing::debug!(?info, "resolved");
                if CastDevice::from_service(&info).is_some_and(&mut on_device) {
                    break;
                }
            }
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = mdns.shutdown();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_names_in_any_case() {
        let device = CastDevice {
            id: "AA:BB:CC:DD:EE:FF".into(),
            name: "TÉLÉ Salle 12".into(),
            model: "Receiver".into(),
            ip: Ipv4Addr::LOCALHOST,
            port: 7000,
            password: false,
            pin: false,
        };
        assert!(is_named(&device, "télé salle 12"));
        assert!(is_named(&device, "AA:BB:CC:DD:EE:FF"));
        assert!(!is_named(&device, "Salle 12"));
    }

    #[test]
    fn reads_a_txt_record() {
        let record = [("deviceid", "AA:BB:CC:DD:EE:FF"), ("model", "TV1,1"), ("srcvers", "377.40.00")];
        let txt = |key: &str| record.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string());
        let device = CastDevice::from_txt(txt, Some("Salle 104"), Some(Ipv4Addr::new(10, 0, 0, 7)), 7000).unwrap();
        assert_eq!((device.id.as_str(), device.name.as_str(), device.model.as_str()), ("AA:BB:CC:DD:EE:FF", "Salle 104", "TV1,1"));
        // Without TXT keys nor instance name: the address as name and id.
        let bare = CastDevice::from_txt(|_| None, None, Some(Ipv4Addr::new(10, 0, 0, 8)), 7000).unwrap();
        assert_eq!((bare.name.as_str(), bare.id.as_str(), bare.model.as_str()), ("10.0.0.8", "10.0.0.8:7000", "Receiver"));
        assert!(CastDevice::from_txt(|_| None, None, None, 7000).is_none());
        assert!(!device.password && !device.pin && !bare.password && !bare.pin);
        // (key, value, password asked, PIN asked); 0xc and 0x4c are what some of the school's Apple TVs announce.
        let cases = [("pw", "true", true, false), ("pw", "false", false, false), ("pin", "1", false, true), ("flags", "0x4", false, false)]
            .into_iter()
            .chain([("flags", "0xc", false, true), ("flags", "0x4c", false, true), ("flags", "0x84", true, false), ("flags", "zz", false, false)]);
        for (key, value, password, pin) in cases {
            let txt = |k: &str| (k == key).then(|| value.to_string());
            let device = CastDevice::from_txt(txt, None, Some(Ipv4Addr::LOCALHOST), 7000).unwrap();
            assert_eq!((device.password, device.pin), (password, pin), "{key}={value}");
        }
    }

    #[test]
    fn tells_real_apple_tvs_from_the_receivers_that_imitate_them() {
        let model = |model: &str| CastDevice { id: String::new(), name: String::new(), model: model.into(), ip: Ipv4Addr::LOCALHOST, port: 7000, password: false, pin: false };
        assert!(model("AppleTV5,3").is_apple_tv());
        assert!(model("AppleTV14,1").is_apple_tv());
        for other in ["AppleTV3,2", "Mac14,2", "AirPort10,115", "Receiver", ""] {
            assert!(!model(other).is_apple_tv(), "{other}");
        }
    }

    #[test]
    fn forgets_devices_silent_for_three_weeks() {
        const DAY: u64 = 24 * 3600;
        let now = 1_800_000_000;
        let device = CastDevice { id: "AA:BB".into(), name: "TÉLÉ Salle 12".into(), model: "AppleTV3,2".into(), ip: Ipv4Addr::new(10, 0, 0, 7), port: 7000, password: false, pin: true };
        let line = device.to_line(now - 20 * DAY);
        let old = CastDevice { id: "old".into(), ..device.clone() }.to_line(now - 21 * DAY);
        let memory = parse(&[line.as_str(), &old, "AA:CC\tbroken"].join("\n"), now);
        assert_eq!(memory.keys().collect::<Vec<_>>(), ["AA:BB"]);
        assert_eq!(memory["AA:BB"], (device, now - 20 * DAY));
    }

    #[test]
    fn rewrites_a_date_once_a_day_and_any_change_at_once() {
        let now = 1_800_000_000;
        let device = CastDevice { id: "AA:BB".into(), name: "Salon".into(), model: "AppleTV3,2".into(), ip: Ipv4Addr::new(10, 0, 0, 7), port: 7000, password: false, pin: false };
        let mut memory = Memory::new();
        assert!(update(&mut memory, &device, now));
        assert!(!update(&mut memory, &device, now + 3600));
        let moved = CastDevice { ip: Ipv4Addr::new(10, 0, 0, 9), ..device.clone() };
        assert!(update(&mut memory, &moved, now + 3600));
        assert!(update(&mut memory, &moved, now + 3600 + 24 * 3600));
    }

    #[test]
    fn ping_finds_only_hosts_that_answer() {
        let at = |id: &str, ip| CastDevice { id: id.into(), name: String::new(), model: String::new(), ip, port: 7000, password: false, pin: false };
        // 192.0.2.1: TEST-NET-1, never routed.
        let devices = [at("here", Ipv4Addr::LOCALHOST), at("nowhere", Ipv4Addr::new(192, 0, 2, 1))];
        assert_eq!(ping_all(&devices), vec!["here".to_string()]);
    }

    #[test]
    fn picks_the_address_on_the_pc_network() {
        let (docker, lan) = (Ipv4Addr::new(172, 17, 0, 1), Ipv4Addr::new(192, 168, 33, 112));
        let local = Some(Ipv4Addr::new(192, 168, 33, 20));
        assert_eq!(pick_address(vec![docker, lan], local), Some(lan));
        // Nothing on the PC's network: the lowest address, the same at every browse.
        assert_eq!(pick_address(vec![lan, docker], Some(Ipv4Addr::new(10, 0, 0, 5))), Some(docker));
        assert_eq!(pick_address(vec![], local), None);
    }
}
