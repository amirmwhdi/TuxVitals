//! Taking what identifies a machine or a person out of a hardware dump.
//!
//! Three layers, because sysfs repeats the same identifier under many names
//! (a drive's serial number is also in its NVMe subsystem name, a Wi-Fi
//! card's address also in `phy0/macaddress`) and new kernels add more:
//!
//! 1. files whose name says what they hold are not copied ([`is_private`]);
//! 2. files with a known layout are rewritten line by line: `uevent`,
//!    `cpuinfo`, `mountinfo`, `swaps`;
//! 3. everything that is copied, file and folder names and link targets
//!    included, has hardware addresses and UUIDs replaced wherever they
//!    look like one, and the serial numbers, names and interface names
//!    found on this machine replaced by value.
//!
//! What is replaced gets a stand-in that is the same everywhere in the
//! dump, so two files that named the same thing still do.

use crate::SysRoot;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// File names never copied, for what [`is_private`]'s rules do not cover.
const PRIVATE: &[&str] = &[
    "address",
    "addresses",
    "address_mask",
    "perm_addr",
    "broadcast",
    "group_addr",
    "bridge_id",
    "root_id",
    "designated_root",
    "designated_bridge",
    "phys_port_id",
    "phys_switch_id",
    "sas_address",
    "wwid",
    "wwn",
    "eui",
    "nguid",
    // An InfiniBand or RoCE card's, made from its hardware address.
    "node_guid",
    "sys_image_guid",
    "port_guid",
    "cid",
    "unique_id",
    "uniq",
    "subsysnqn",
    "hostnqn",
    "hostid",
    "ifalias",
    // Who a bond asks whether its link works: the router, as a rule.
    "arp_ip_target",
    "ns_ip6_target",
    "backing_file",
    "vpd_pg80",
    "vpd_pg83",
    "vpd_pg89",
    "inquiry",
    "edid",
    "rom",
    "config",
    "vbios.bin",
];

/// Whether a file identifies a machine or a person. `path`: where it is.
pub(super) fn is_private(path: &Path) -> bool {
    let name = file_name(path);
    // The device mapper's names: volume groups are named after people and
    // computers, encrypted ones after their UUID.
    if path.parent().is_some_and(|dir| dir.ends_with("dm")) {
        return true;
    }
    let name = name.to_ascii_lowercase();
    PRIVATE.contains(&name.as_str())
        || ["serial", "uuid", "secret", "macaddr", "asset_tag"]
            .iter()
            .any(|part| name.contains(part))
}

/// Firmware's stand-ins for a serial number, shared by many machines.
fn is_placeholder(value: &str) -> bool {
    let v = value.to_ascii_lowercase();
    // One character repeated: 00000000, FFFFFFFF, "........".
    v.chars().all(|c| v.starts_with(c))
        || [
            "none",
            "default string",
            "to be filled",
            "not specified",
            "not applicable",
            "system serial number",
            "chassis serial number",
            "unknown",
            "123456789",
        ]
        .iter()
        .any(|p| v.starts_with(p))
}

/// Whether a serial number is found again by its value. A short one
/// ("0001", "1000") is also a speed, a clock or a part of a model's name,
/// and would take those out with it: only the file that holds it is left out
/// then. So is one shaped like a PCI address, which a USB controller gives as
/// its own.
fn is_distinct(serial: &str) -> bool {
    let letters = serial.bytes().any(|b| b.is_ascii_alphabetic());
    let digits = serial.bytes().any(|b| b.is_ascii_digit());
    (serial.len() >= 8 || (serial.len() >= 6 && letters && digits)) && !is_pci_address(serial)
}

/// `0000:00:14.0`.
fn is_pci_address(text: &str) -> bool {
    let hex =
        |part: &str, len: usize| part.len() == len && part.bytes().all(|b| b.is_ascii_hexdigit());
    let parts: Vec<&str> = text.split([':', '.']).collect();
    matches!(parts.as_slice(), [domain, bus, device, function]
        if hex(domain, 4) && hex(bus, 2) && hex(device, 2) && hex(function, 1))
}

/// Words a path in `mountinfo` or `swaps` may keep: they say how the
/// machine is laid out, not whose it is.
const PATH_WORDS: &[&str] = &[
    "@",
    "@home",
    "@root",
    "@srv",
    "@log",
    "@cache",
    "@tmp",
    "@var",
    "@swap",
    "@snapshots",
    ".snapshots",
    "bin",
    "boot",
    "cache",
    "containers",
    "credentials",
    "data",
    "deploy",
    "dev",
    "docker",
    "efi",
    "etc",
    "flatpak",
    "games",
    "gvfs",
    "home",
    "hugepages",
    "lib",
    "lib64",
    "log",
    "mapper",
    "media",
    "mnt",
    "mqueue",
    "nix",
    "opt",
    "ostree",
    "overlay2",
    "proc",
    "pts",
    "root",
    "run",
    "sbin",
    "shm",
    "snap",
    "srv",
    "store",
    "subvolumes",
    "swap",
    "swapfile",
    "swap.img",
    "sys",
    "sysroot",
    "tmp",
    "user",
    "usr",
    "var",
    "volumes",
    // Pools and datasets the ZFS installers name.
    "bpool",
    "rpool",
    "tank",
    "zroot",
    "BOOT",
    "ROOT",
    "USERDATA",
];

/// The kernel's names for drives and partitions: `sda1`, `nvme0n1p2`,
/// `dm-3`, `mmcblk0p1`. Only their exact form: `srikanth` and `sdcard` are
/// names a person chose.
fn is_block_device(name: &str) -> bool {
    /// What is left after the number `text` starts with.
    fn after_number(text: &str) -> Option<&str> {
        let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
        (rest.len() < text.len()).then_some(rest)
    }
    let number = |text: &str| after_number(text) == Some("");
    // "", or a partition: "p2".
    let partition = |rest: &str| rest.is_empty() || rest.strip_prefix('p').is_some_and(number);

    // A letter or more for the drive, a number for the partition.
    let lettered = ["sd", "hd", "vd", "xvd"].iter().any(|p| {
        name.strip_prefix(p).is_some_and(|rest| {
            let digits = rest.trim_start_matches(|c: char| c.is_ascii_lowercase());
            let letters = rest.len() - digits.len();
            (1..=2).contains(&letters) && (digits.is_empty() || number(digits))
        })
    });
    let numbered = [
        "mmcblk", "loop", "dm-", "md", "sr", "zram", "nbd", "ram", "bcache", "zd",
    ]
    .iter()
    .any(|p| {
        name.strip_prefix(p)
            .and_then(after_number)
            .is_some_and(partition)
    });
    let nvme = name
        .strip_prefix("nvme")
        .and_then(after_number)
        .and_then(|rest| after_number(rest.strip_prefix('n')?))
        .is_some_and(partition);
    lettered || numbered || nvme || name == "fuse"
}

/// Beginnings of interface names that say what an interface is; TuxVitals
/// goes by some of them, so a stand-in keeps them.
const INTERFACES: &[&str] = &[
    "tailscale",
    "docker",
    "nebula",
    "virbr",
    "vmnet",
    "bond",
    "dummy",
    "team",
    "veth",
    "vlan",
    "vnet",
    "wlan",
    "wwan",
    "eth",
    "ppp",
    "tap",
    "tun",
    "usb",
    "vpn",
    "br",
    "en",
    "wg",
    "wl",
    "ww",
    "zt",
];

/// Beginnings of the names systemd makes from an adapter's hardware address
/// (`wlxa45e60123456`): wired, Wi-Fi and mobile ones, mostly on USB.
const MAC_NAMES: [&str; 3] = ["enx", "wlx", "wwx"];

/// Names the kernel, systemd or a container engine gives by itself:
/// `enp3s0`, `wlan0`, `eth0.10`, `br-5f2c…`. One a person chose
/// (`wg-company`) is not.
fn is_generated_interface(name: &str) -> bool {
    name == "lo"
        || INTERFACES.iter().any(|p| {
            name.strip_prefix(p).is_some_and(|rest| {
                let rest = rest.trim_start_matches('-');
                rest.bytes()
                    .all(|b| b.is_ascii_digit() || b"abcdefpsunoxv.:@".contains(&b))
            })
        })
}

/// One value to take out wherever it shows up.
struct Known {
    value: String,
    stand_in: String,
    /// The name of a person or of the computer. It can be an ordinary word
    /// ("power", "core"), so it is replaced only beside other text, never
    /// where it is the whole file name or value, or part of `power_now`.
    person: bool,
}

/// Replaces what identifies the machine, by value and by shape.
#[derive(Default)]
pub(super) struct Scrubber {
    /// Serial numbers, user, host and interface names, longest first.
    known: Vec<Known>,
    macs: HashMap<String, usize>,
    uuids: HashMap<String, usize>,
    guids: HashMap<String, usize>,
    names: PathNames,
}

/// Stand-ins for the parts of paths that are nobody's business: folders,
/// volumes and datasets a person named. The same one for the same name.
#[derive(Default)]
pub(crate) struct PathNames(HashMap<String, usize>);

impl PathNames {
    /// `/run/media/zara/Photos` → `/run/media/name1/name2`.
    pub(crate) fn scrub(&mut self, path: &str) -> String {
        path.split('/')
            .map(|part| {
                let kept = part.is_empty()
                    || PATH_WORDS.contains(&part)
                    || is_block_device(part)
                    || part.bytes().all(|b| b.is_ascii_digit());
                if kept {
                    return part.to_owned();
                }
                let n = self.0.len() + 1;
                let n = *self.0.entry(part.to_owned()).or_insert(n);
                format!("name{n}")
            })
            .collect::<Vec<_>>()
            .join("/")
    }
}

/// An interface's name, or a stand-in with its number for one a person chose
/// (`wg-acme`) or one made from its hardware address.
pub(crate) fn interface_name(name: &str, number: usize) -> String {
    if MAC_NAMES.iter().any(|p| name.starts_with(p)) || !is_generated_interface(name) {
        interface_stand_in(name, number)
    } else {
        name.to_owned()
    }
}

/// The beginning that says what kind of interface it is, and a number.
fn interface_stand_in(name: &str, number: usize) -> String {
    let prefix = INTERFACES
        .iter()
        .find(|p| name.starts_with(**p))
        .unwrap_or(&"net");
    format!("{prefix}-dump{number}")
}

impl Scrubber {
    /// Collect what identifies the machine under `root`, before anything
    /// is copied.
    pub fn new(root: &SysRoot) -> Self {
        let mut s = Self::default();
        let mut serials = Vec::new();
        for (dir, below) in [
            ("class/dmi/id", ""),
            ("class/nvme", "*"),
            ("class/nvme-subsystem", "*"),
            ("class/power_supply", "*"),
            ("class/hwmon", "*/device"),
            ("block", "*/device"),
            ("block", "*"),
            ("bus/usb/devices", "*"),
            ("bus/pci/devices", "*"),
            ("bus/mmc/devices", "*"),
        ] {
            for dir in expand(&root.sys_path(dir), below) {
                serials_in(&dir, &mut serials);
            }
        }
        if let Ok(text) = root.read_proc("cpuinfo") {
            serials.extend(cpuinfo_serial(&text).map(str::to_owned));
        }
        if let Ok(text) = fs::read_to_string(root.run_path("udev/data/+dmi:id")) {
            serials.extend(
                text.lines()
                    .filter_map(|l| l.split_once('='))
                    .filter(|(k, _)| private_key(k))
                    .map(|(_, v)| v.trim().to_owned()),
            );
        }
        for serial in serials.iter().filter(|s| is_distinct(s.trim())) {
            s.know(serial, "SERIAL");
        }
        for (i, name) in bluetooth_names(root).into_iter().enumerate() {
            s.known.push(Known {
                value: name,
                stand_in: format!("Bluetooth device {}", i + 1),
                person: false,
            });
        }
        for (i, name) in people(root).into_iter().enumerate() {
            s.know(&name, if i == 0 { "host" } else { "user" });
        }
        let interfaces = expand(&root.sys_path("class/net"), "*");
        for (i, path) in interfaces.iter().enumerate() {
            let name = file_name(path);
            if !is_generated_interface(&name) {
                s.known.push(Known {
                    stand_in: interface_stand_in(&name, i),
                    value: name,
                    person: false,
                });
            }
        }
        s.known
            .sort_by(|a, b| (b.value.len(), &a.value).cmp(&(a.value.len(), &b.value)));
        s.known.dedup_by(|a, b| a.value == b.value);
        s
    }

    /// Values under four characters are left alone: they turn up by chance.
    fn know(&mut self, value: &str, what: &str) {
        let value = value.trim();
        if value.len() >= 4 && !is_placeholder(value) {
            self.known.push(Known {
                value: value.to_owned(),
                stand_in: format!("{what}{}", self.known.len() + 1),
                person: what != "SERIAL",
            });
        }
    }

    /// A file's text without what identifies the machine. `path`: where it
    /// is in the dump (`proc/self/mountinfo`).
    pub fn text(&mut self, path: &Path, text: &str) -> String {
        let name = file_name(path);
        let in_proc = path.starts_with("proc");
        let text = match name.as_str() {
            "uevent" => keep_lines(text, |l| {
                !l.split_once('=').is_some_and(|(k, _)| private_key(k))
            }),
            "cpuinfo" => keep_lines(text, |l| cpuinfo_serial(l).is_none()),
            "mountinfo" => self.mountinfo(text),
            "swaps" => self.swaps(text),
            _ => text.to_owned(),
        };
        self.replace(&text, in_proc)
    }

    /// One file or folder name, or a link target's component.
    pub fn name(&mut self, name: &str) -> String {
        self.replace(name, false)
    }

    /// Whole words that are known values, then everything shaped like a
    /// hardware address or a UUID. `numbers`: a file of counters, where a
    /// serial number made of digits is only a number like any other.
    fn replace(&mut self, text: &str, numbers: bool) -> String {
        let mut text = text.to_owned();
        for known in &self.known {
            let value = known.value.as_str();
            if (numbers && value.bytes().all(|b| b.is_ascii_digit()))
                || (known.person && text.trim() == value)
            {
                continue;
            }
            if text.contains(value) {
                text = replace_word(&text, known);
            }
        }
        let text = self.replace_uuids(&text);
        let text = self.replace_guids(&text);
        self.replace_macs(&text)
    }

    fn replace_uuids(&mut self, text: &str) -> String {
        replace_shape(text, uuid_len, |found| {
            let n = self.uuids.len() + 1;
            let n = *self.uuids.entry(found.to_ascii_lowercase()).or_insert(n);
            format!("00000000-0000-4000-8000-{n:012}")
        })
    }

    fn replace_macs(&mut self, text: &str) -> String {
        replace_shape(text, mac_len, |found| {
            let prefix = MAC_NAMES.iter().find(|p| found.starts_with(**p));
            let key: String = found[prefix.map_or(0, |p| p.len())..]
                .chars()
                .filter(char::is_ascii_hexdigit)
                .collect::<String>()
                .to_ascii_lowercase();
            // "No address" and "everyone" say nothing about the machine.
            if key == "000000000000" || key == "ffffffffffff" {
                return found.to_owned();
            }
            let n = self.macs.len() + 1;
            let n = *self.macs.entry(key).or_insert(n);
            match prefix {
                Some(prefix) => format!("{prefix}0200000000{:02x}", n & 0xff),
                None => format!("02:00:00:00:{:02x}:{:02x}", (n >> 8) & 0xff, n & 0xff),
            }
        })
    }

    /// InfiniBand's GUIDs and whole IPv6 addresses.
    fn replace_guids(&mut self, text: &str) -> String {
        replace_shape(text, guid_len, |found| {
            if found.bytes().all(|b| b == b'0' || b == b':') {
                return found.to_owned();
            }
            let n = self.guids.len() + 1;
            let n = *self.guids.entry(found.to_ascii_lowercase()).or_insert(n);
            format!("0200:0000:0000:{n:04x}")
        })
    }

    /// Mounts keep their structure (what is mounted where, on which kind
    /// of filesystem, read-only or not); folder, dataset and volume names a
    /// person chose become `name1`, `name2`, and the options, which hold
    /// servers' addresses and user names, are left out.
    fn mountinfo(&mut self, text: &str) -> String {
        let mut out = String::new();
        for line in text.lines() {
            let f: Vec<&str> = line.split(' ').collect();
            let Some(sep) = f.iter().skip(6).position(|w| *w == "-").map(|p| p + 6) else {
                continue;
            };
            if f.len() < sep + 3 {
                continue;
            }
            let mode = |options: &str| {
                if options.split(',').any(|o| o == "ro") {
                    "ro"
                } else {
                    "rw"
                }
            };
            let local = f[sep + 2].starts_with("/dev/") || f[sep + 1] == "zfs";
            let source = if local {
                self.names.scrub(f[sep + 2])
            } else {
                // A server's name, or a word that says no more than the type.
                f[sep + 1].to_owned()
            };
            out.push_str(&format!(
                "{} {} {} {} {} {} - {} {source} {}\n",
                f[0],
                f[1],
                f[2],
                self.names.scrub(f[3]),
                self.names.scrub(f[4]),
                mode(f[5]),
                f[sep + 1],
                f.get(sep + 3).map_or("rw", |o| mode(o)),
            ));
        }
        out
    }

    fn swaps(&mut self, text: &str) -> String {
        let mut out = String::new();
        for line in text.lines() {
            match line.split_once(char::is_whitespace) {
                Some((file, rest)) if file.starts_with('/') => {
                    out.push_str(&format!("{} {rest}\n", self.names.scrub(file)));
                }
                _ => out.push_str(&format!("{line}\n")),
            }
        }
        out
    }
}

/// uevent and udev keys whose value identifies the device or its owner.
fn private_key(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    [
        "SERIAL",
        "UUID",
        "UNIQ",
        "ASSET_TAG",
        "PARTNAME",
        "DM_NAME",
        "TRADDR",
        "TRSVCID",
        "HOST_IFACE",
        "NQN",
        "WWN",
        "WWID",
        "MAC_ADDR",
    ]
    .iter()
    .any(|k| key.contains(k))
}

/// The value of a `Serial : …` line (Raspberry Pi and other ARM boards).
fn cpuinfo_serial(text: &str) -> Option<&str> {
    text.lines().find_map(|l| {
        let (key, value) = l.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case("serial")
            .then_some(value.trim())
    })
}

/// The serial numbers and the like in one device's folder: the files that
/// are not copied, and the private lines of its `uevent`.
fn serials_in(dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = file_name(&entry.path());
        let serial = name.to_ascii_lowercase().contains("serial")
            || matches!(name.as_str(), "wwid" | "cid" | "unique_id" | "hostid");
        if name != "uevent" && !serial {
            continue;
        }
        // A folder ("serial" the subsystem) is not read by read_to_string.
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        if serial {
            out.push(text.trim().to_owned());
        } else {
            out.extend(
                text.lines()
                    .filter_map(|l| l.split_once('='))
                    .filter(|(k, _)| private_key(k) && !k.contains("PARTNAME"))
                    .map(|(_, v)| v.trim().to_owned()),
            );
        }
    }
}

/// The names of the Bluetooth mice, keyboards and controllers there are. Their
/// owners name them ("Zara's Mouse"), and a battery, an input device and the
/// device itself repeat the name.
fn bluetooth_names(root: &SysRoot) -> Vec<String> {
    let mut names = Vec::new();
    for (dir, below) in [("bus/hid/devices", "*"), ("class/power_supply", "*/device")] {
        for device in expand(&root.sys_path(dir), below) {
            let Ok(text) = fs::read_to_string(device.join("uevent")) else {
                continue;
            };
            let value = |key: &str| text.lines().find_map(|l| l.strip_prefix(key));
            // The bus Bluetooth is for the kernel's HID drivers.
            if !value("HID_ID=").is_some_and(|id| id.starts_with("0005:")) {
                continue;
            }
            let name = value("HID_NAME=").unwrap_or_default().trim().to_owned();
            if name.len() >= 2 && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// The host's name, then the names of the people with an account.
fn people(root: &SysRoot) -> Vec<String> {
    let mut names = vec![root
        .read_proc("sys/kernel/hostname")
        .map(|h| h.trim().to_owned())
        .unwrap_or_default()];
    if root.is_host() {
        names.extend(["USER", "SUDO_USER"].iter().filter_map(|v| {
            let name = std::env::var(v).ok()?;
            (name != "root").then_some(name)
        }));
        let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
        names.extend(
            crate::process::parse_passwd(&passwd)
                .into_iter()
                .filter(|(uid, _)| (1000..65_000).contains(uid))
                .map(|(_, name)| name),
        );
    }
    names
}

/// `dir` itself (`below` empty), its children (`*`), or a file of each.
fn expand(dir: &Path, below: &str) -> Vec<std::path::PathBuf> {
    if below.is_empty() {
        return vec![dir.to_path_buf()];
    }
    let rest = below.trim_start_matches('*').trim_start_matches('/');
    let mut found: Vec<_> = fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.path().join(rest)).collect())
        .unwrap_or_default();
    found.sort();
    if rest.is_empty() {
        // join("") leaves a trailing slash, which has no file name problem
        // but reads badly.
        found = found.iter().map(|p| p.components().collect()).collect();
    }
    found
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn keep_lines(text: &str, keep: impl Fn(&str) -> bool) -> String {
    text.split_inclusive('\n')
        .filter(|l| keep(l.trim_end()))
        .collect()
}

/// Replace a known value where no letter or digit touches it.
fn replace_word(text: &str, known: &Known) -> String {
    let word = known.value.as_str();
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for (at, _) in text.match_indices(word) {
        let end = at + word.len();
        // An underscore joins words ("…_<serial>" in an NVMe subsystem's
        // name), but "power_now" is one word.
        let touches =
            |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || (known.person && c == '_'));
        if at < done
            || touches(text[..at].chars().next_back())
            || touches(text[end..].chars().next())
        {
            continue;
        }
        out.push_str(&text[done..at]);
        out.push_str(&known.stand_in);
        done = end;
    }
    out.push_str(&text[done..]);
    out
}

/// Replace every stretch for which `len_at` gives a length.
fn replace_shape(
    text: &str,
    len_at: fn(&[u8], usize) -> Option<usize>,
    mut with: impl FnMut(&str) -> String,
) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut done, mut at) = (0, 0);
    while at < bytes.len() {
        match len_at(bytes, at) {
            Some(len) => {
                out.push_str(&text[done..at]);
                out.push_str(&with(&text[at..at + len]));
                at += len;
                done = at;
            }
            None => at += 1,
        }
    }
    out.push_str(&text[done..]);
    out
}

fn is_hex(b: Option<&u8>) -> bool {
    b.is_some_and(u8::is_ascii_hexdigit)
}

/// `a4:5e:60:12:34:56` or with dashes; or `enxa45e60123456`, a name made
/// from it ([`MAC_NAMES`]). All stretches found are ASCII, so
/// they start and end on character boundaries.
fn mac_len(b: &[u8], at: usize) -> Option<usize> {
    if at > 0 && b[at - 1].is_ascii_alphanumeric() {
        return None;
    }
    if MAC_NAMES.iter().any(|p| b[at..].starts_with(p.as_bytes())) {
        let hex = b[at + 3..]
            .iter()
            .take_while(|c| c.is_ascii_hexdigit())
            .count();
        return (hex == 12).then_some(15);
    }
    let separator = *b.get(at + 2)?;
    if separator != b':' && separator != b'-' {
        return None;
    }
    // Longer addresses (InfiniBand's 20 bytes) are taken whole.
    let mut len = 0;
    let mut pairs = 0;
    while is_hex(b.get(at + len)) && is_hex(b.get(at + len + 1)) {
        pairs += 1;
        len += 2;
        if b.get(at + len) != Some(&separator) || !is_hex(b.get(at + len + 1)) {
            break;
        }
        len += 1;
    }
    let ends = !b.get(at + len).is_some_and(u8::is_ascii_alphanumeric);
    (pairs >= 6 && ends).then_some(len)
}

/// Four groups of four hexadecimal digits (`7c10:c903:00aa:bbcc`), or more:
/// an IPv6 address written out.
fn guid_len(b: &[u8], at: usize) -> Option<usize> {
    if at > 0 && (b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b':') {
        return None;
    }
    let group = |from: usize| (0..4).all(|i| is_hex(b.get(from + i)));
    let mut groups = 0;
    let mut end = at;
    while group(end) {
        groups += 1;
        end += 4;
        if b.get(end) != Some(&b':') || !group(end + 1) {
            break;
        }
        end += 1;
    }
    let ends = !b
        .get(end)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b':');
    (groups >= 4 && ends).then_some(end - at)
}

/// `8-4-4-4-12` hexadecimal digits.
fn uuid_len(b: &[u8], at: usize) -> Option<usize> {
    if at > 0 && b[at - 1].is_ascii_hexdigit() {
        return None;
    }
    let mut pos = at;
    for (i, digits) in [8, 4, 4, 4, 12].into_iter().enumerate() {
        if i > 0 {
            if b.get(pos) != Some(&b'-') {
                return None;
            }
            pos += 1;
        }
        if !(0..digits).all(|d| is_hex(b.get(pos + d))) {
            return None;
        }
        pos += digits;
    }
    (!is_hex(b.get(pos))).then_some(pos - at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_uuids_by_their_shape() {
        let mut s = Scrubber::default();
        assert_eq!(
            s.name("hid-a4:5e:60:12:34:56-battery"),
            "hid-02:00:00:00:00:01-battery"
        );
        // The same one again, in capitals: the same stand-in.
        assert_eq!(s.name("A4-5E-60-12-34-56"), "02:00:00:00:00:01");
        for prefix in MAC_NAMES {
            assert_eq!(
                s.name(&format!("{prefix}a45e60123456")),
                format!("{prefix}020000000001")
            );
        }
        // An InfiniBand card's GUID, and an IPv6 address written out.
        assert_eq!(s.name("7c10:c903:00aa:bbcc"), "0200:0000:0000:0001");
        assert_eq!(
            s.name("fe80:0000:0000:0000:7c10:c903:00aa:bbcc"),
            "0200:0000:0000:0002"
        );
        assert_eq!(
            s.name("luks-0B7D1C3E-5F6A-4b2c-9d8e-0123456789ab"),
            "luks-00000000-0000-4000-8000-000000000001"
        );
        // Not addresses: a PCI address, no address, a clock, SCSI's.
        for kept in [
            "0000:01:00.0",
            "0000:0000:0000:0000",
            "0005:05AC:0269.0003",
            "00:00:00:00:00:00",
            "12:30:45",
            "0:0:0:0",
            "cpu:type:x86,ven0000fam0006",
        ] {
            assert_eq!(s.name(kept), kept);
        }
    }

    #[test]
    fn known_values_are_replaced_as_whole_words() {
        let mut s = Scrubber::default();
        s.know("S4EWNX0R1234", "SERIAL");
        s.know("48213377", "SERIAL");
        assert_eq!(
            s.name("nqn.2014.08:Samsung_S4EWNX0R1234"),
            "nqn.2014.08:Samsung_SERIAL1"
        );
        assert_eq!(s.name("S4EWNX0R12345"), "S4EWNX0R12345");
        // A counter that happens to equal a serial number stays a counter.
        assert_eq!(
            s.text(Path::new("proc/stat"), "cpu 48213377 1\n"),
            "cpu 48213377 1\n"
        );
        assert_eq!(s.text(Path::new("sys/x"), "48213377\n"), "SERIAL2\n");
    }

    #[test]
    fn a_name_that_is_an_ordinary_word_breaks_nothing() {
        let mut s = Scrubber::default();
        s.know("power", "user");
        assert_eq!(s.name("power"), "power");
        assert_eq!(s.name("power_now"), "power_now");
        assert_eq!(s.text(Path::new("sys/x"), "power\n"), "power\n");
        assert_eq!(s.name("power-laptop"), "user1-laptop");
    }

    #[test]
    fn placeholders_are_not_serial_numbers() {
        let mut s = Scrubber::default();
        for p in [
            "None",
            "Default string",
            "00000000",
            "To Be Filled By O.E.M.",
        ] {
            s.know(p, "SERIAL");
        }
        assert!(s.known.is_empty());
    }

    #[test]
    fn a_serial_number_that_could_be_anything_is_not_looked_for() {
        for plain in ["0001", "1000", "12345", "A100", "0000:00:14.0"] {
            assert!(!is_distinct(plain), "{plain}");
        }
        for serial in ["S4EWNX0R1234", "48213377", "BAT51X"] {
            assert!(is_distinct(serial), "{serial}");
        }
    }

    #[test]
    fn drives_by_the_exact_form_of_their_names() {
        for drive in [
            "sda",
            "sda1",
            "sdab12",
            "vdb2",
            "xvda1",
            "nvme0n1",
            "nvme0n1p2",
            "mmcblk0p1",
            "dm-3",
            "md127",
            "md0p1",
            "sr0",
            "loop12",
            "zram0",
            "zd16p1",
            "nbd0",
            "bcache0",
            "fuse",
        ] {
            assert!(is_block_device(drive), "{drive}");
        }
        for name in [
            "srikanth",
            "ramonfotos",
            "sdcard",
            "mdbackup",
            "vdrive",
            "nvme",
            "fusebox",
        ] {
            assert!(!is_block_device(name), "{name}");
        }
    }

    #[test]
    fn private_file_names() {
        for name in [
            "node_guid",
            "sys_image_guid",
            "arp_ip_target",
            "serial",
            "dbc_serial",
            "board_asset_tag",
            "macaddress",
            "product_uuid",
            "subsysnqn",
            "sys/block/dm-0/dm/name",
        ] {
            assert!(is_private(Path::new(name)), "{name}");
        }
        for name in ["model", "temp1_input", "uevent", "speed", "type"] {
            assert!(!is_private(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn interface_names_people_choose() {
        for name in [
            "lo",
            "enp3s0",
            "wlan0",
            "eth0.10",
            "br0",
            "br-5f2c01ab",
            "docker0",
        ] {
            assert!(is_generated_interface(name), "{name}");
        }
        for name in ["wg-acme", "corp", "tun-berlin"] {
            assert!(!is_generated_interface(name), "{name}");
        }
    }
}
