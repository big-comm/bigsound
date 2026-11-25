//! The redaction every text handed to someone else goes through: what
//! identifies the person or the machine is taken out, and each removal
//! leaves a marker in its place, so the reader sees that something was
//! there.

use std::net::Ipv6Addr;
use std::sync::LazyLock;

use regex::Regex;

/// What identifies the person and the machine in a text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// The host name.
    pub host: String,
    /// The login name.
    pub user: String,
    /// The home directory, without a trailing slash.
    pub home: String,
    /// The serial numbers of the devices plugged in.
    pub serials: Vec<String>,
    /// The words of the person's real name: people name their headphones
    /// and phones after themselves.
    pub real_name: Vec<String>,
}

impl Identity {
    /// The identity of the session this process runs in, with the serial
    /// numbers the USB devices give. It reads sysfs: off any main loop.
    #[must_use]
    #[expect(
        clippy::disallowed_methods,
        reason = "kept: sysfs serial numbers, never a FIFO"
    )]
    pub fn of_this_session() -> Self {
        let mut serials = Vec::new();
        if let Ok(devices) = std::fs::read_dir("/sys/bus/usb/devices") {
            for device in devices.flatten() {
                if let Ok(serial) = std::fs::read_to_string(device.path().join("serial")) {
                    serials.push(serial.trim().to_owned());
                }
            }
        }
        Identity {
            host: glib::host_name().to_string(),
            user: glib::user_name().to_string_lossy().into_owned(),
            home: glib::home_dir()
                .to_string_lossy()
                .trim_end_matches('/')
                .to_owned(),
            serials,
            real_name: real_name_words(&glib::real_name().to_string_lossy()),
        }
    }
}

/// The words of `real_name` long enough to name someone: GLib gives
/// "Unknown" when the password database has no name.
fn real_name_words(real_name: &str) -> Vec<String> {
    if real_name == "Unknown" {
        return Vec::new();
    }
    real_name
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|word| word.chars().count() >= 3)
        .map(str::to_owned)
        .collect()
}

/// What a removal leaves in its place, in the person's language. A home
/// directory becomes `~`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Markers {
    /// For an IPv4 or IPv6 address.
    pub ip: String,
    /// For a MAC or Bluetooth address.
    pub mac: String,
    /// For the host name.
    pub host: String,
    /// For the login name.
    pub user: String,
    /// For a serial number.
    pub serial: String,
}

impl Markers {
    /// The markers in English, for the text a terminal shows.
    #[must_use]
    pub fn english() -> Self {
        Markers {
            ip: "[IP removed]".into(),
            mac: "[MAC removed]".into(),
            host: "[computer]".into(),
            user: "[user]".into(),
            serial: "[serial number removed]".into(),
        }
    }
}

/// A removal while the text is still scanned: a private-use character no
/// later scan matches, replaced by its marker at the end.
#[derive(Clone, Copy)]
enum Removed {
    Ip = 0xE000,
    Mac,
    Host,
    User,
    Serial,
}

impl Removed {
    const ALL: [Removed; 5] = [
        Removed::Ip,
        Removed::Mac,
        Removed::Host,
        Removed::User,
        Removed::Serial,
    ];

    fn placeholder(self) -> char {
        char::from_u32(self as u32).unwrap_or(char::REPLACEMENT_CHARACTER)
    }
}

/// `text` with every match of `found` replaced by `with`. `found` is given
/// the text and a position, and says how many bytes match from there.
fn replace_where(text: &str, with: char, found: impl Fn(&str, usize) -> Option<usize>) -> String {
    let mut replaced = String::with_capacity(text.len());
    let mut skip_to = 0;
    for (at, character) in text.char_indices() {
        if at < skip_to {
            continue;
        }
        match found(text, at).filter(|len| *len > 0) {
            Some(len) => {
                replaced.push(with);
                skip_to = at + len;
            }
            None => replaced.push(character),
        }
    }
    replaced
}

/// The character before position `at`.
fn before(text: &str, at: usize) -> Option<char> {
    text.get(..at)?.chars().next_back()
}

/// The character at position `at`.
fn at_position(text: &str, at: usize) -> Option<char> {
    text.get(at..)?.chars().next()
}

/// A home directory at `at`, where a path starts: `home` itself, or any
/// `/home/<name>`.
fn home_len(text: &str, at: usize, home: &str) -> Option<usize> {
    let rest = text.get(at..)?;
    let in_path = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    if before(text, at).is_some_and(in_path) {
        return None;
    }
    if !home.is_empty()
        && rest.starts_with(home)
        && !at_position(rest, home.len()).is_some_and(in_path)
    {
        return Some(home.len());
    }
    let name = rest.strip_prefix("/home/")?;
    let len = name.find(|c: char| !in_path(c)).unwrap_or(name.len());
    (len > 0).then_some("/home/".len() + len)
}

/// The MAC, Bluetooth and IP addresses in a text, and the words and
/// numbers no address starts inside: each match starts where the last one
/// ended, so an address starts only where a word does. The character after
/// an address, which could not continue it, belongs to the match.
static ADDRESSES: LazyLock<Regex> = LazyLock::new(|| {
    let end = "(?:[^0-9A-Za-z]|$)";
    let octet = "(?:25[0-5]|2[0-4][0-9]|[01]?[0-9]?[0-9])";
    let ipv4 = format!(r"{octet}(?:\.{octet}){{3}}");
    let h16 = "[0-9A-Fa-f]{1,4}";
    let ls32 = format!("(?:{h16}:{h16}|{ipv4})");
    let before = |most: u8| format!("(?:(?:{h16}:){{0,{most}}}{h16})?");
    // IPv6address of RFC 3986 section 3.2.2, its forms in its order.
    let ipv6 = [
        format!("(?:{h16}:){{6}}{ls32}"),
        format!("::(?:{h16}:){{5}}{ls32}"),
        format!("(?:{h16})?::(?:{h16}:){{4}}{ls32}"),
        format!("{}::(?:{h16}:){{3}}{ls32}", before(1)),
        format!("{}::(?:{h16}:){{2}}{ls32}", before(2)),
        format!("{}::{h16}:{ls32}", before(3)),
        format!("{}::{ls32}", before(4)),
        format!("{}::{h16}", before(5)),
        format!("{}::", before(6)),
    ]
    .join("|");
    let pattern = [
        // Six or more pairs joined by `:`, `-` or `_`, as a node name writes
        // them, or twelve hexadecimal digits alone or in a network interface's name.
        format!(
            "(?:enx|wlx)?(?P<mac>[0-9A-Fa-f]{{12}}|[0-9A-Fa-f]{{2}}(?:[:_-][0-9A-Fa-f]{{2}}){{5,}}){end}"
        ),
        // Six groups of one or two digits joined by `:`, as ether_ntoa writes
        // them; a `:` before a group or another `:` would make it IPv6.
        "(?P<unpadded_mac>[0-9A-Fa-f]{1,2}(?::[0-9A-Fa-f]{1,2}){5})(?:[^0-9A-Za-z:]|:[^0-9A-Fa-f:]|:?$)"
            .to_owned(),
        // A library's version, before or after `.so`, is no address.
        format!(r"[0-9]+(?:\.[0-9]+)*\.so(?:\.[0-9]+)*{end}"),
        r"so(?:\.[0-9]+)+[0-9A-Za-z]*".to_owned(),
        // A dotted run holding overlapping addresses goes whole.
        format!(r"(?P<ipv4>{ipv4}(?:\.{octet})*){end}"),
        // A `:` before a group would continue the address.
        format!("(?P<ipv6>{ipv6})(?:[^0-9A-Za-z:]|:[^0-9A-Fa-f]|:?$)"),
        // A version, and a word with the `::` of a path in code.
        r"[0-9]+(?:\.[0-9]+)+[0-9A-Za-z]*".to_owned(),
        "[0-9A-Za-z]+(?:::[0-9A-Za-z]+)*".to_owned(),
    ]
    .join("|");
    Regex::new(&pattern).unwrap_or_else(|e| panic!("the address pattern: {e}"))
});

/// Whether `address`, as [`ADDRESSES`] matched it, is the loopback or the
/// unspecified one, which say nothing of the machine. A dotted run is read
/// by its first four parts, which may carry the leading zeros `Ipv4Addr`
/// refuses.
fn says_nothing(address: &str) -> bool {
    if address.contains(':') {
        return address
            .parse::<Ipv6Addr>()
            .is_ok_and(|address| address.is_loopback() || address.is_unspecified());
    }
    let octets: Vec<u8> = address
        .split('.')
        .take(4)
        .filter_map(|octet| octet.parse().ok())
        .collect();
    matches!(octets[..], [127, ..] | [0, 0, 0, 0])
}

/// `text` with every MAC, Bluetooth and IP address replaced by its
/// placeholder, but the loopback and the unspecified one.
fn replace_addresses(text: &str) -> String {
    let mut replaced = String::with_capacity(text.len());
    let mut kept = 0;
    for found in ADDRESSES.captures_iter(text) {
        let ip = found.name("ipv4").or_else(|| found.name("ipv6"));
        let mac = found.name("mac").or_else(|| found.name("unpadded_mac"));
        let (address, removed) = match (mac, ip) {
            (Some(mac), _) => (mac, Removed::Mac),
            (None, Some(ip)) if !says_nothing(ip.as_str()) => (ip, Removed::Ip),
            _ => continue,
        };
        replaced.push_str(&text[kept..address.start()]);
        replaced.push(removed.placeholder());
        kept = address.end();
    }
    replaced.push_str(&text[kept..]);
    replaced
}

/// Whether `a` and `b` are one letter in any case. The first character of
/// each case mapping decides, so `İ`, `I` and `i` are one letter, as are
/// `ı` and `I`.
fn same_letter(a: char, b: char) -> bool {
    a.to_lowercase().next() == b.to_lowercase().next()
        || a.to_uppercase().next() == b.to_uppercase().next()
}

/// `word` at `at` as a whole word: `inside` says which characters would
/// make it part of a longer one.
fn word_len(
    text: &str,
    at: usize,
    (word, ignore_case): (&str, bool),
    inside: fn(char) -> bool,
) -> Option<usize> {
    let rest = text.get(at..)?;
    let len = if ignore_case {
        // A letter's cases can differ in length, as `İ` and `i` do.
        let mut found = rest.chars();
        let mut len = 0;
        for expected in word.chars() {
            let character = found.next().filter(|c| same_letter(*c, expected))?;
            len += character.len_utf8();
        }
        len
    } else {
        rest.starts_with(word).then_some(word.len())?
    };
    let whole =
        !before(text, at).is_some_and(inside) && !at_position(text, at + len).is_some_and(inside);
    whole.then_some(len)
}

/// The value at `at` of a field named for a serial number, as
/// `device.serial = "…"` or `Serial Number: …` write it.
fn labeled_serial_len(text: &str, at: usize) -> Option<usize> {
    let in_value = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    if !at_position(text, at).is_some_and(in_value) {
        return None;
    }
    let label = text
        .get(..at)?
        .trim_end_matches(['"', '\'', ' '])
        .strip_suffix([':', '='])?
        .trim_end_matches(['"', '\'', ' ']);
    let tail = label.get(label.floor_char_boundary(label.len().saturating_sub(16))..)?;
    let tail: String = tail
        .chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-' | '.'))
        .collect::<String>()
        .to_ascii_lowercase();
    if !["serial", "serialnumber", "serialno", "serialshort"]
        .iter()
        .any(|name| tail.ends_with(name))
    {
        return None;
    }
    let rest = text.get(at..)?;
    Some(rest.find(|c: char| !in_value(c)).unwrap_or(rest.len()))
}

/// `text` without what identifies the person or the machine: home
/// directories become `~`; MAC, Bluetooth and IP addresses, serial numbers,
/// the host name, the login name and the words of the real name become
/// their marker. The loopback addresses stay. The names go only as whole
/// words, in any case, and the host name `localhost` stays.
#[must_use]
pub fn redact(text: &str, identity: &Identity, markers: &Markers) -> String {
    let placeholders = Removed::ALL.map(Removed::placeholder);
    let mut text: String = text.chars().filter(|c| !placeholders.contains(c)).collect();
    text = replace_where(&text, '~', |text, at| home_len(text, at, &identity.home));
    let word = |c: char| c.is_alphanumeric();
    for serial in &identity.serials {
        // udev writes a serial into a node name with `_` for what it cannot keep.
        let in_names: String = serial
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        for serial in [serial.as_str(), in_names.as_str()] {
            // Shorter ones, as "1" or "0000", match what is no serial number.
            if serial.len() >= 6 {
                text = replace_where(&text, Removed::Serial.placeholder(), |text, at| {
                    word_len(text, at, (serial, false), word)
                });
            }
        }
    }
    // After the serials, which can end in what reads as an address.
    text = replace_addresses(&text);
    text = replace_where(&text, Removed::Serial.placeholder(), labeled_serial_len);
    if !identity.host.is_empty() && !identity.host.eq_ignore_ascii_case("localhost") {
        text = replace_where(&text, Removed::Host.placeholder(), |text, at| {
            let inside = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
            word_len(text, at, (&identity.host, true), inside)
        });
    }
    let person = std::iter::once(&identity.user).chain(&identity.real_name);
    for name in person.filter(|name| !name.is_empty()) {
        text = replace_where(&text, Removed::User.placeholder(), |text, at| {
            let inside = |c: char| c.is_alphanumeric() || c == '_';
            word_len(text, at, (name, true), inside)
        });
    }
    for (removed, marker) in [
        (Removed::Ip, &markers.ip),
        (Removed::Mac, &markers.mac),
        (Removed::Host, &markers.host),
        (Removed::User, &markers.user),
        (Removed::Serial, &markers.serial),
    ] {
        text = text.replace(removed.placeholder(), marker);
    }
    text
}

/// Print `message` on stderr as a warning of BigSound's, redacted for
/// this session in English: a terminal's lines end up pasted into a report,
/// between the doctor's redacted ones. The first one reads the identity.
#[expect(
    clippy::disallowed_macros,
    reason = "the owner of the warnings on stderr"
)]
pub fn warn(message: &str) {
    eprintln!("{}", warning(message));
}

/// `message` as [`warn`] prints it.
fn warning(message: &str) -> String {
    static SESSION: LazyLock<Identity> = LazyLock::new(Identity::of_this_session);
    format!(
        "bigsound: {}",
        redact(message, &SESSION, &Markers::english())
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use super::*;

    pub(crate) fn identity() -> Identity {
        Identity {
            host: "nave".into(),
            user: "ana".into(),
            home: "/home/ana".into(),
            serials: vec!["797_2020_01_17_45672".into(), "AB12 CD34".into()],
            real_name: vec!["Ana".into(), "Souza".into()],
        }
    }

    pub(crate) fn markers() -> Markers {
        Markers {
            ip: "[IP]".into(),
            mac: "[MAC]".into(),
            host: "[host]".into(),
            user: "[user]".into(),
            serial: "[serial]".into(),
        }
    }

    /// Each row is a text and what is left of it.
    fn check(table: &[(&str, &str)]) {
        for (text, left) in table {
            assert_eq!(redact(text, &identity(), &markers()), *left, "{text}");
        }
    }

    /// Oracle: RFC 791 dotted quads; a version or a PCI address is none.
    #[test]
    fn ipv4_addresses_removed() {
        check(&[
            ("client 192.168.1.20 closed", "client [IP] closed"),
            ("192.168.1.20:4713 refused", "[IP]:4713 refused"),
            ("reached 10.0.0.7.", "reached [IP]."),
            ("mask 10.0.0.7/24", "mask [IP]/24"),
            (
                "listening on 127.0.0.1 and 0.0.0.0",
                "listening on 127.0.0.1 and 0.0.0.0",
            ),
            (
                "PipeWire 1.6.10, kernel 7.2.15-5-big",
                "PipeWire 1.6.10, kernel 7.2.15-5-big",
            ),
            ("hw:0,0 at 0000:00:1f.3", "hw:0,0 at 0000:00:1f.3"),
            ("999.1.1.1 and 1.2.3.4567", "999.1.1.1 and 1.2.3.4567"),
            ("tcp:192.168.1.20:4713", "tcp:[IP]:4713"),
            ("inet addr:192.168.1.20", "inet addr:[IP]"),
            (
                "raop_sink.Living.local.192.168.1.40.7000",
                "raop_sink.Living.local.[IP].7000",
            ),
            ("abcd.192.168.1.40", "abcd.[IP]"),
            ("libfoo.so.1.2.3.4", "libfoo.so.1.2.3.4"),
            ("libfoo.so.1.2.3.4.5", "libfoo.so.1.2.3.4.5"),
            ("remote:192.168.1.20", "remote:[IP]"),
            ("source:192.168.1.20:4713", "source:[IP]:4713"),
            ("ip: 10.0.0.5, ipv4:10.0.0.6", "ip: [IP], ipv4:[IP]"),
            ("eth0.192.168.1.40", "eth0.[IP]"),
            ("host-1.192.168.1.40", "host-[IP]"),
            (
                "pipewire-1.6.10 and gtk4.18.5",
                "pipewire-1.6.10 and gtk4.18.5",
            ),
            ("IP地址192.168.1.20", "IP地址[IP]"),
            ("192.168.1.20に接続 é192.168.1.20", "[IP]に接続 é[IP]"),
            ("v1.2.3.4", "v1.2.3.4"),
            ("cafe:192.168.1.20 fd:10.0.0.5", "cafe:[IP] fd:[IP]"),
            ("192.168.001.020 127.000.000.001", "[IP] 127.000.000.001"),
        ]);
    }

    /// Oracle: the text forms of RFC 4291 section 2.2 and RFC 4007's zone.
    #[test]
    fn ipv6_addresses_removed() {
        check(&[
            ("2001:0db8:85a3:0000:0000:8a2e:0370:7334", "[IP]"),
            ("peer 2001:db8::1.", "peer [IP]."),
            ("prefix 2001:db8:: given", "prefix [IP] given"),
            ("fe80::1ff:fe23:4567:890a%wlan0 up", "[IP]%wlan0 up"),
            ("[2001:db8::1]:4713", "[[IP]]:4713"),
            ("::ffff:192.168.0.1", "[IP]"),
            ("on ::1 and ::", "on ::1 and ::"),
            ("x:fe80::1ff:fe23:4567:890a", "x:[IP]"),
            ("ipv6:2001:db8::1", "ipv6:[IP]"),
            ("inet6:fe80::1ff:fe23:4567:890a", "inet6:[IP]"),
            ("device:fe80::1", "device:[IP]"),
            ("cafe:2001:0db8:85a3:0000:0000:8a2e:0370:7334", "cafe:[IP]"),
            ("peer fe80::1: closed", "peer [IP]: closed"),
            ("Self::add and dead::beef", "Self::add and [IP]"),
            (
                "std::string pw::node at 10:11:12",
                "std::string pw::node at 10:11:12",
            ),
        ]);
    }

    /// Oracle: IEEE 802 notation with `:` and `-`, and BlueZ's `_` in node
    /// names and object paths.
    #[test]
    fn mac_addresses_removed() {
        check(&[
            ("AA:BB:CC:DD:EE:FF", "[MAC]"),
            ("aa-bb-cc-dd-ee-ff lost", "[MAC] lost"),
            ("bluez_output.AA_BB_CC_DD_EE_FF.1", "bluez_output.[MAC].1"),
            (
                "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF",
                "/org/bluez/hci0/dev_[MAC]",
            ),
            ("00:11:22:33:44:55:66:77", "[MAC]"),
            ("at 12:34:56", "at 12:34:56"),
            ("enx00e04c680001 up", "enx[MAC] up"),
            ("wlx001122334455", "wlx[MAC]"),
            ("id 001122334455, AABBCCDDEEFF", "id [MAC], [MAC]"),
            ("0011223344556 x001122334455", "0011223344556 x001122334455"),
            ("ether 0:1a:2b:3c:d:5e up", "ether [MAC] up"),
            ("peer 0:1a:2b:3c:d:5e: closed", "peer [MAC]: closed"),
            ("1:2:3:4:5:6:7:8 and 1:2:3:4:5:6::9", "[IP] and [IP]"),
            ("0:0:0:0:0:0:0:1", "0:0:0:0:0:0:0:1"),
            (
                "alsa_output.pci-0000_00_1f.3.analog-stereo",
                "alsa_output.pci-0000_00_1f.3.analog-stereo",
            ),
        ]);
    }

    #[test]
    fn home_paths_become_tilde() {
        check(&[
            (
                "failed to load /home/ana/.config/pipewire/x.conf: no",
                "failed to load ~/.config/pipewire/x.conf: no",
            ),
            ("HOME=/home/ana", "HOME=~"),
            ("\"/home/ana\"", "\"~\""),
            ("file:///home/ana/x.wav", "file://~/x.wav"),
            ("/home/anabela/x", "~/x"),
            ("/srv/home/ana/x", "/srv/home/[user]/x"),
        ]);
        let elsewhere = Identity {
            home: "/var/home/ana".into(),
            ..identity()
        };
        assert_eq!(
            redact("state in /var/home/ana/.local", &elsewhere, &markers()),
            "state in ~/.local"
        );
    }

    #[test]
    fn user_name_removed_as_word() {
        check(&[
            ("/run/media/ana/disk", "/run/media/[user]/disk"),
            (
                "session of ana (ana) opened",
                "session of [user] ([user]) opened",
            ),
            (
                "banana anabela ana_backup Ana ANA",
                "banana anabela ana_backup [user] [user]",
            ),
        ]);
    }

    /// A device a person named after themselves carries their real name.
    #[test]
    fn real_name_removed_as_word() {
        check(&[
            ("AirPods de Ana Souza", "AirPods de [user] [user]"),
            ("SOUZA's speaker", "[user]'s speaker"),
            ("Souzana and souzas", "Souzana and souzas"),
        ]);
        let accented = Identity {
            real_name: real_name_words("José Ana-Maria"),
            ..identity()
        };
        assert_eq!(
            redact("JOSÉ, josé and Maria", &accented, &markers()),
            "[user], [user] and [user]"
        );
        let turkish = Identity {
            real_name: real_name_words("İrem Işıl"),
            ..identity()
        };
        assert_eq!(
            redact("IREM, irem, İrem; IŞIL, ışıl", &turkish, &markers()),
            "[user], [user], [user]; [user], [user]"
        );
    }

    /// A four-part version cannot be told from an address; beside `.so` it
    /// names a library.
    #[test]
    fn versions_beside_so_kept() {
        check(&[
            ("firmware 1.2.3.4", "firmware [IP]"),
            (
                "libfoo-1.2.3.4.so and libfoo.so.1.2.3.4",
                "libfoo-1.2.3.4.so and libfoo.so.1.2.3.4",
            ),
            ("libpipewire-0.3.so.0.1.2.3", "libpipewire-0.3.so.0.1.2.3"),
        ]);
    }

    #[test]
    fn host_name_removed_as_word() {
        check(&[
            ("nave pipewire[1]: x", "[host] pipewire[1]: x"),
            ("NAVE.local answered", "[host].local answered"),
            ("navegador nave-2 nave_x", "navegador nave-2 nave_x"),
        ]);
        let local = Identity {
            host: "localhost".into(),
            ..identity()
        };
        assert_eq!(redact("on localhost", &local, &markers()), "on localhost");
    }

    /// The serials the devices give, as they are and as udev writes them
    /// into a node name, and the value of a field named for one.
    #[test]
    fn serial_numbers_removed() {
        check(&[
            (
                "alsa_input.usb-Blue_Yeti_797_2020_01_17_45672-00.analog-stereo",
                "alsa_input.usb-Blue_Yeti_[serial]-00.analog-stereo",
            ),
            ("found AB12 CD34", "found [serial]"),
            ("usb-Maker_AB12_CD34-00", "usb-Maker_[serial]-00"),
            (
                "device.serial = \"XYZ-0099\"",
                "device.serial = \"[serial]\"",
            ),
            ("Serial Number: 0042", "Serial Number: [serial]"),
            ("ID_SERIAL_SHORT=77", "ID_SERIAL_SHORT=[serial]"),
            ("serial port: opened", "serial port: opened"),
            (
                "\"device.serial\": \"XYZ-0099\"",
                "\"device.serial\": \"[serial]\"",
            ),
        ]);
        let short = Identity {
            serials: vec!["0000".into()],
            ..identity()
        };
        assert_eq!(
            redact("pci-0000_00_1f.3", &short, &markers()),
            "pci-0000_00_1f.3"
        );
        // A serial number ending in twelve hexadecimal digits is no MAC.
        let ending_in_hex = Identity {
            serials: vec!["6E3F2A10-1234-5678-9ABC-001122334455".into()],
            ..identity()
        };
        assert_eq!(
            redact(
                "serial 6E3F2A10-1234-5678-9ABC-001122334455",
                &ending_in_hex,
                &markers()
            ),
            "serial [serial]"
        );
    }

    #[test]
    fn warning_redacted_for_this_session() {
        let home = glib::home_dir();
        let user = glib::user_name().to_string_lossy().into_owned();
        let message = format!(
            "ignoring {}: and /run/media/{user}/x.json",
            home.join(".config/bigsound/x.json").display()
        );
        assert_eq!(
            warning(&message),
            "bigsound: ignoring ~/.config/bigsound/x.json: and /run/media/[user]/x.json"
        );
    }

    /// The CPU time this thread has used. Unlike the wall clock it does not
    /// grow while the thread waits for a core on a loaded machine.
    fn thread_cpu_time() -> Duration {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: clock_gettime writes the timespec it is given, which lives through the call.
        let read = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
        assert_eq!(read, 0, "the thread CPU clock reads");
        let seconds = u64::try_from(now.tv_sec).expect("a thread's CPU time is not negative");
        let nanoseconds = u32::try_from(now.tv_nsec).expect("nanoseconds fit below a second");
        Duration::new(seconds, nanoseconds)
    }

    /// The CPU time [`redact`] takes on `unit` repeated to `bytes` and then
    /// `tail`, the best of three runs.
    fn redaction_time(unit: &str, bytes: usize, tail: &str) -> Duration {
        let text = format!("{}{tail}", unit.repeat(bytes / unit.len()));
        let run = || {
            let started = thread_cpu_time();
            std::hint::black_box(redact(&text, &identity(), &markers()));
            thread_cpu_time().saturating_sub(started)
        };
        (0..3).map(|_| run()).min().unwrap()
    }

    /// Device names and versions any PipeWire client can publish: a scan
    /// that walks a run again from each position in it grows with the square
    /// of the run, 256 times as long for sixteen times the text.
    #[test]
    fn long_runs_redacted_in_linear_time() {
        let spaced = format!("{}x", " ".repeat(10_000));
        check(&[
            (&"1.".repeat(5000), "[IP]."),
            (&format!("eth0.{}", "1.".repeat(5000)), "eth0.[IP]."),
            (&spaced, &spaced),
        ]);
        for (unit, tail) in [
            ("1.", ""),
            ("999.", ""),
            ("aa:", "aaa"),
            ("aa_", "aaa"),
            (" ", "x"),
        ] {
            let small = redaction_time(unit, 8_000, tail);
            let large = redaction_time(unit, 128_000, tail);
            assert!(
                large < small * 48,
                "{unit:?}: {small:?} for 8 KB, {large:?} for 128 KB"
            );
        }
    }

    /// A marker's own words are not redacted again, and a placeholder
    /// character in the text cannot pass for a removal.
    #[test]
    fn markers_stay_whole() {
        let named_mac = Identity {
            host: "mac".into(),
            ..identity()
        };
        let markers = Markers {
            mac: "[MAC removed]".into(),
            ..markers()
        };
        assert_eq!(
            redact("aa:bb:cc:dd:ee:ff on mac\u{e001}", &named_mac, &markers),
            "[MAC removed] on [host]"
        );
    }
}
