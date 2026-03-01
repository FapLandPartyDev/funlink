// SPDX-License-Identifier: LGPL-3.0-or-later

use std::fmt;
use std::hash::{Hash, Hasher};
use std::net::{IpAddr, Ipv6Addr};

use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

use crate::{Error, ErrorCode};

/// Ports a hub may bind, in order. `FUNLINK_PORT` replaces them with one port.
pub const DEFAULT_PORTS: [u16; 10] = [
    37420, 37421, 37422, 37423, 37424, 37425, 37426, 37427, 37428, 37429,
];

const MAX_ICON: usize = 64 * 1024;

macro_rules! protocols {
    ($($(#[$doc:meta])* $variant:ident = $name:literal => [$($scheme:literal),+],)+) => {
        /// A service protocol: one from the Funlink registry, or a custom one.
        ///
        /// Strings do not convert into protocols, so a misspelled name cannot slip in.
        /// Name a protocol of your own explicitly with [`Protocol::custom`]:
        ///
        /// ```
        /// use funlink::Protocol;
        /// assert_eq!(Protocol::OfsWs.as_str(), "ofs-ws");
        /// assert_eq!(Protocol::Edi.schemes(), ["http"]);
        /// let sync = Protocol::custom("acme", "sync-ws").unwrap();
        /// assert_eq!(sync.as_str(), "x-acme-sync-ws");
        /// ```
        ///
        /// ```compile_fail
        /// let typo: funlink::Protocol = "ofs-wss".into();
        /// ```
        #[derive(Debug, Clone)]
        #[non_exhaustive]
        pub enum Protocol {
            $($(#[$doc])* $variant,)+
            /// An unregistered protocol: one from [`Protocol::custom`], or one a hub or peer
            /// named that this version does not know.
            Custom(CustomProtocol),
        }

        impl Protocol {
            /// Every registered protocol, in registry order.
            pub const REGISTERED: &'static [Protocol] = &[$(Protocol::$variant),+];

            /// The wire name, such as `ofs-ws`.
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $name,)+
                    Self::Custom(name) => &name.0,
                }
            }

            /// The endpoint schemes the registry allows. Empty for custom protocols.
            pub fn schemes(&self) -> &'static [&'static str] {
                match self {
                    $(Self::$variant => &[$($scheme),+],)+
                    Self::Custom(_) => &[],
                }
            }
        }

        impl Protocol {
            /// A protocol named by another app. Unknown names are kept, as the specification requires.
            pub(crate) fn from_wire(name: &str) -> Self {
                match name {
                    $($name => Self::$variant,)+
                    _ => Self::Custom(CustomProtocol(name.to_owned())),
                }
            }
        }
    };
}

protocols! {
    /// `ofs-ws`: OpenFunscripter WebSocket API.
    OfsWs = "ofs-ws" => ["ws", "wss"],
    /// `ofs-ws-extended`: OpenFunscripter WebSocket API with device state and range edits.
    OfsWsExtended = "ofs-ws-extended" => ["ws", "wss"],
    /// `ofs-ws-fapland`: alias of `ofs-ws-extended` that FapLand announces.
    OfsWsFapland = "ofs-ws-fapland" => ["ws", "wss"],
    /// `buttplug-ws`: Buttplug protocol server, such as Intiface.
    ButtplugWs = "buttplug-ws" => ["ws", "wss"],
    /// `vlc-http`: VLC HTTP interface.
    VlcHttp = "vlc-http" => ["http"],
    /// `mpc-http`: MPC-HC web interface.
    MpcHttp = "mpc-http" => ["http"],
    /// `whirligig-tcp`: Whirligig timecode server.
    WhirligigTcp = "whirligig-tcp" => ["tcp"],
    /// `tcode-ws`: TCode device over WebSocket.
    TcodeWs = "tcode-ws" => ["ws", "wss"],
    /// `tcode-tcp`: TCode device over TCP.
    TcodeTcp = "tcode-tcp" => ["tcp"],
    /// `tcode-udp`: TCode device over UDP.
    TcodeUdp = "tcode-udp" => ["udp"],
    /// `edi`: a game that expects an EDI server at the endpoint.
    Edi = "edi" => ["http"],
    /// `mpv-ipc`: an mpv player's JSON IPC socket.
    MpvIpc = "mpv-ipc" => ["unix"],
    /// `tcode-serial`: a TCode device on a serial port of this machine.
    TcodeSerial = "tcode-serial" => ["serial"],
}

/// The name of an unregistered protocol. Only [`Protocol::custom`] makes one for your own services.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CustomProtocol(String);

impl CustomProtocol {
    /// The wire name, such as `x-acme-sync-ws`.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Protocol {
    /// Names an unregistered protocol `x-<vendor>-<name>`. Use it only for a protocol of your own
    /// that the registry does not list; hubs only connect to it if they support the same name.
    ///
    /// `vendor` is lowercase letters and digits; `name` is lowercase words joined by `-`.
    pub fn custom(vendor: &str, name: &str) -> Result<Self, Error> {
        let word = |part: &str| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        };
        if !word(vendor) {
            return Err(invalid("vendor must be lowercase letters and digits"));
        }
        if !name.split('-').all(word) {
            return Err(invalid("name must be lowercase words joined by -"));
        }
        let protocol = format!("x-{vendor}-{name}");
        if protocol.len() > 64 {
            return Err(invalid("a protocol name has at most 64 characters"));
        }
        Ok(Self::Custom(CustomProtocol(protocol)))
    }

    /// Whether the protocol is in the Funlink registry.
    pub fn is_registered(&self) -> bool {
        !matches!(self, Self::Custom(_))
    }
}

impl PartialEq for Protocol {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Protocol {}

impl Hash for Protocol {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Protocol {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// One endpoint that a peer offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Service {
    /// The protocol to speak at the endpoint.
    pub protocol: Protocol,
    /// Absolute URL on a loopback host, such as `ws://127.0.0.1:8080/ofs`.
    pub endpoint: String,
    /// Up to 16 optional capabilities.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

impl Service {
    /// A service without features.
    pub fn new(protocol: Protocol, endpoint: impl Into<String>) -> Self {
        Self {
            protocol,
            endpoint: endpoint.into(),
            features: Vec::new(),
        }
    }

    /// Adds a feature, such as `fapland-native`.
    pub fn feature(mut self, feature: impl Into<String>) -> Self {
        self.features.push(feature.into());
        self
    }
}

/// What a peer tells hubs about itself. The library adds the session.
///
/// ```
/// use funlink::{Announcement, Protocol, Service};
/// let announcement = Announcement::new("my-player", "My Player")
///     .version("1.0.0")
///     .service(Protocol::OfsWs, "ws://127.0.0.1:8080/ofs")
///     .with_service(Service::new(Protocol::custom("acme", "sync")?, "tcp://127.0.0.1:9000").feature("beta"))
///     .ext("org.example", serde_json::json!({ "theme": "dark" }));
/// assert_eq!(announcement.services.len(), 2);
/// # Ok::<(), funlink::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Serialize)]
#[non_exhaustive]
pub struct Announcement {
    /// Stable for one installation: 1 to 64 characters from `A-Z a-z 0-9 . _ -`.
    pub id: String,
    /// Display name, 1 to 64 characters.
    pub name: String,
    /// Display version, up to 32 characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// `data:image/png;base64,...`, at most 64 KiB.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// 1 to 8 services.
    pub services: Vec<Service>,
    /// Application data under reverse domain keys such as `org.example`.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub ext: Map<String, Value>,
}

impl Announcement {
    /// An announcement without services yet. Add at least one before announcing.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            version: None,
            icon: None,
            services: Vec::new(),
            ext: Map::new(),
        }
    }

    /// Sets the display version.
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    /// Sets the icon, a `data:image/png;base64,...` URI.
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Adds a service without features.
    pub fn service(self, protocol: Protocol, endpoint: impl Into<String>) -> Self {
        self.with_service(Service::new(protocol, endpoint))
    }

    /// Adds a service.
    pub fn with_service(mut self, service: Service) -> Self {
        self.services.push(service);
        self
    }

    /// Sets application data under a reverse domain key such as `org.example`.
    pub fn ext(mut self, key: impl Into<String>, value: Value) -> Self {
        self.ext.insert(key.into(), value);
        self
    }
}

/// What a hub thinks of a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum PeerState {
    /// The hub knows the peer and may offer it to the user.
    Available,
    /// The hub is connected to one of the peer's services.
    Connected,
    /// The user declined for this session.
    Dismissed,
    /// The hub cannot use any of the announced services.
    Unsupported,
}

impl PeerState {
    /// The state as it appears on the wire, such as `available`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Connected => "connected",
            Self::Dismissed => "dismissed",
            Self::Unsupported => "unsupported",
        }
    }

    /// Unknown states count as available.
    pub(crate) fn from_wire(state: &str) -> Self {
        match state {
            "connected" => Self::Connected,
            "dismissed" => Self::Dismissed,
            "unsupported" => Self::Unsupported,
            _ => Self::Available,
        }
    }
}

impl fmt::Display for PeerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Who a hub is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct HubInfo {
    /// Stable or random hub ID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Display version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// A hub's answer to an announce.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HubStatus {
    /// The hub that answered.
    pub hub: HubInfo,
    /// The protocols the hub can connect to.
    pub supported: Vec<Protocol>,
    /// What the hub thinks of this peer.
    pub state: PeerState,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidAnnounce, message)
}

fn text(value: &Value, min: usize, max: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|text| (min..=max).contains(&text.chars().count()))
}

fn optional_text(
    value: Option<&Value>,
    max: usize,
    message: &str,
) -> Result<Option<String>, Error> {
    value
        .map(|value| {
            text(value, 0, max)
                .map(str::to_owned)
                .ok_or_else(|| invalid(message))
        })
        .transpose()
}

fn is_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_session(session: &str) -> bool {
    (8..=32).contains(&session.len()) && session.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn is_protocol_name(name: &str) -> bool {
    name.len() <= 64
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn is_reverse_domain(key: &str) -> bool {
    key.contains('.')
        && key.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Splits an absolute URL with an authority into its lowercase scheme and host.
fn scheme_and_host(url: &str) -> Option<(String, String)> {
    let (scheme, span) = host_span(url)?;
    Some((scheme, url[span].to_ascii_lowercase()))
}

/// Replaces the host of an absolute URL, such as `ws://0.0.0.0:80/` to `ws://10.0.0.2:80/`.
pub(crate) fn replace_host(url: &str, host: &str) -> Option<String> {
    let (_, span) = host_span(url)?;
    Some(format!("{}{host}{}", &url[..span.start], &url[span.end..]))
}

/// The lowercase scheme of a URL, such as `serial` for `serial:///dev/ttyUSB0`.
pub(crate) fn scheme(url: &str) -> Option<String> {
    url.split_once(':')
        .map(|(scheme, _)| scheme.to_ascii_lowercase())
}

/// The port of an absolute URL, or the default port of `http`, `ws` and their secure forms.
pub(crate) fn url_port(url: &str) -> Option<u16> {
    let (scheme, span) = host_span(url)?;
    let rest = &url[span.end..];
    match rest.strip_prefix(':') {
        Some(rest) => rest[..rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len())]
            .parse()
            .ok(),
        None => match scheme.as_str() {
            "http" | "ws" => Some(80),
            "https" | "wss" => Some(443),
            _ => None,
        },
    }
}

/// Splits an absolute URL with an authority into its lowercase scheme and the byte range of its host.
fn host_span(url: &str) -> Option<(String, std::ops::Range<usize>)> {
    let (scheme, rest) = url.split_once(':')?;
    let mut chars = scheme.chars();
    let valid = chars.next()?.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    let rest = rest.strip_prefix("//").filter(|_| valid)?;
    let authority = &rest[..rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len())];
    let host_start = authority.rfind('@').map_or(0, |at| at + 1);
    let host_port = &authority[host_start..];
    let split = if host_port.starts_with('[') {
        host_port.find(']')? + 1
    } else {
        host_port.find(':').unwrap_or(host_port.len())
    };
    let (host, port) = host_port.split_at(split);
    let port = match port.strip_prefix(':') {
        Some(digits) => digits,
        None if port.is_empty() => "",
        None => return None,
    };
    if !port.is_empty()
        && !(port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok())
    {
        return None;
    }
    let start = scheme.len() + 3 + host_start;
    (!host.is_empty()).then(|| (scheme.to_ascii_lowercase(), start..start + host.len()))
}

fn is_loopback(host: &str) -> bool {
    if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return v6.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback());
    }
    let octets: Vec<&str> = host.split('.').collect();
    octets.len() == 4
        && octets[0] == "127"
        && octets.iter().all(|octet| {
            (1..=3).contains(&octet.len())
                && octet.bytes().all(|b| b.is_ascii_digit())
                && octet.parse::<u16>().is_ok_and(|n| n <= 255)
        })
}

fn is_custom_name(name: &str) -> bool {
    name.strip_prefix("x-")
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(vendor, rest)| !vendor.is_empty() && !rest.is_empty())
}

fn parse_service(
    value: &Value,
    at: &str,
    outgoing: bool,
    check_host: bool,
) -> Result<Service, Error> {
    let Some(service) = value.as_object() else {
        return Err(invalid(format!("{at} must be an object")));
    };
    let protocol = match service.get("protocol").and_then(Value::as_str) {
        Some(name) if is_protocol_name(name) => Protocol::from_wire(name),
        _ => return Err(invalid(format!("{at}.protocol must be a protocol name"))),
    };
    // Received records may name protocols from newer registries; our own may not.
    if outgoing && !protocol.is_registered() && !is_custom_name(protocol.as_str()) {
        return Err(invalid(format!(
            "{at}.protocol {protocol} is not registered; name your own with Protocol::custom"
        )));
    }
    let Some(endpoint) = service.get("endpoint").and_then(Value::as_str) else {
        return Err(invalid(format!("{at}.endpoint must be a URL")));
    };
    let Some((scheme, host)) = scheme_and_host(endpoint) else {
        return Err(invalid(format!("{at}.endpoint must be an absolute URL")));
    };
    if check_host && !is_loopback(&host) {
        return Err(invalid(format!("{at}.endpoint must use a loopback host")));
    }
    let schemes = protocol.schemes();
    if !schemes.is_empty() && !schemes.contains(&scheme.as_str()) {
        return Err(invalid(format!(
            "{at}.endpoint must use {} for {protocol}",
            schemes.join(" or ")
        )));
    }
    let features = match service.get("features") {
        None => Vec::new(),
        Some(features) => features
            .as_array()
            .filter(|items| items.len() <= 16)
            .and_then(|items| {
                items
                    .iter()
                    .map(|feature| text(feature, 1, 64).map(str::to_owned))
                    .collect()
            })
            .ok_or_else(|| invalid(format!("{at}.features must be up to 16 strings")))?,
    };
    Ok(Service {
        protocol,
        endpoint: endpoint.to_owned(),
        features,
    })
}

/// Checks a record against Funlink v1 and returns its session and announcement without unknown fields.
pub(crate) fn parse_record(
    value: &Value,
    require_session: bool,
) -> Result<(String, Announcement), Error> {
    parse_record_with(value, require_session, true)
}

/// Checks a record heard on the local network from `source`, as a hub does: drops `icon` and
/// services without a network socket, points every endpoint at `source` and validates the rest.
pub(crate) fn parse_lan_record(
    value: &Value,
    source: IpAddr,
) -> Result<(String, Announcement), Error> {
    let Some(record) = value.as_object() else {
        return Err(invalid("the record must be an object"));
    };
    let mut record = record.clone();
    record.remove("icon");
    let host = match source {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => format!("[{ip}]"),
    };
    if let Some(Value::Array(services)) = record.get_mut("services") {
        if (1..=8).contains(&services.len()) {
            let mut kept = Vec::new();
            for mut service in services.drain(..) {
                let endpoint = service.get("endpoint").and_then(Value::as_str);
                if endpoint
                    .and_then(scheme)
                    .is_some_and(|scheme| scheme == "unix" || scheme == "serial")
                {
                    continue;
                }
                if let Some(endpoint) = endpoint.and_then(|url| replace_host(url, &host)) {
                    service["endpoint"] = endpoint.into();
                }
                kept.push(service);
            }
            if kept.is_empty() {
                return Err(invalid("the record has no service on a network socket"));
            }
            *services = kept;
        }
    }
    parse_record_with(&Value::Object(record), true, false)
}

fn parse_record_with(
    value: &Value,
    require_session: bool,
    check_hosts: bool,
) -> Result<(String, Announcement), Error> {
    let Some(record) = value.as_object() else {
        return Err(invalid("the record must be an object"));
    };
    let id = match record.get("id").and_then(Value::as_str) {
        Some(id) if is_id(id) => id,
        _ => {
            return Err(invalid(
                "id must be 1 to 64 characters from A-Z a-z 0-9 . _ -",
            ))
        }
    };
    let session = record.get("session").and_then(Value::as_str);
    if require_session && !session.is_some_and(is_session) {
        return Err(invalid(
            "session must be 8 to 32 characters from A-Z a-z 0-9",
        ));
    }
    let Some(name) = record.get("name").and_then(|name| text(name, 1, 64)) else {
        return Err(invalid("name must be 1 to 64 characters"));
    };
    let version = optional_text(
        record.get("version"),
        32,
        "version must be up to 32 characters",
    )?;
    let icon = match record.get("icon") {
        None => None,
        Some(Value::String(icon))
            if icon.starts_with("data:image/png;base64,") && icon.len() <= MAX_ICON =>
        {
            Some(icon.clone())
        }
        Some(_) => {
            return Err(invalid(
                "icon must be a data:image/png;base64 URI of at most 64 KiB",
            ))
        }
    };
    let services = match record.get("services").and_then(Value::as_array) {
        Some(services) if (1..=8).contains(&services.len()) => services,
        _ => return Err(invalid("services must hold 1 to 8 services")),
    };
    let ext = match record.get("ext") {
        None => Map::new(),
        Some(Value::Object(ext)) if ext.keys().all(|key| is_reverse_domain(key)) => ext.clone(),
        Some(_) => {
            return Err(invalid(
                "ext keys must be reverse domain names such as org.example",
            ))
        }
    };
    let services = services
        .iter()
        .enumerate()
        .map(|(i, service)| {
            parse_service(
                service,
                &format!("services[{i}]"),
                !require_session,
                check_hosts,
            )
        })
        .collect::<Result<_, _>>()?;
    let announcement = Announcement {
        id: id.to_owned(),
        name: name.to_owned(),
        version,
        icon,
        services,
        ext,
    };
    Ok((session.unwrap_or_default().to_owned(), announcement))
}

/// The ports to use: an explicit one, else `FUNLINK_PORT` when set, else [`DEFAULT_PORTS`].
pub(crate) fn ports(explicit: Option<u16>) -> Vec<u16> {
    let env = std::env::var("FUNLINK_PORT")
        .ok()
        .and_then(|raw| raw.trim().parse::<u16>().ok());
    match explicit.or(env) {
        Some(port) if port > 0 => vec![port],
        _ => DEFAULT_PORTS.to_vec(),
    }
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|error| {
        Error::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            error.to_string(),
        ))
    })?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A random session for one launch: 32 hexadecimal characters.
pub(crate) fn new_session() -> Result<String, Error> {
    random::<16>().map(|bytes| hex(&bytes))
}

/// A random UUID v4.
pub(crate) fn new_uuid() -> Result<String, Error> {
    let mut bytes = random::<16>()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex(&bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let host = |url: &str| scheme_and_host(url).map(|(_, host)| host);
        assert_eq!(
            host("ws://127.0.0.1:8080/ofs").as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(host("ws://user@[::1]:80").as_deref(), Some("[::1]"));
        assert_eq!(
            host("unix://127.0.0.1/run/mpv.sock").as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(host("ws://127.0.0.1:99999/"), None);
        assert_eq!(host("not a url"), None);
        assert!(is_loopback("127.1.2.3") && is_loopback("[::1]"));
        assert!(
            !is_loopback("127.0.0.256") && !is_loopback("10.0.0.1") && !is_loopback("localhost")
        );
    }

    #[test]
    fn records() {
        let record = serde_json::json!({
            "id": "a", "session": "abcdefgh", "name": "A", "unknown": 1,
            "services": [{ "protocol": "x-acme-thing", "endpoint": "foo://127.0.0.1/", "features": ["f"] }],
        });
        let (session, announcement) = parse_record(&record, true).unwrap();
        assert_eq!(session, "abcdefgh");
        assert_eq!(
            announcement.services[0].protocol,
            Protocol::custom("acme", "thing").unwrap()
        );
        let bad = serde_json::json!({ "id": "a", "session": "short", "name": "A", "services": [] });
        assert!(parse_record(&bad, true)
            .unwrap_err()
            .to_string()
            .starts_with("session"));
        assert_eq!(new_uuid().unwrap().len(), 36);
        assert_eq!(new_session().unwrap().len(), 32);
    }

    #[test]
    fn only_registered_or_explicit_custom_protocols_go_out() {
        let record = |protocol: &str| {
            serde_json::json!({
                "id": "a", "session": "abcdefgh", "name": "A",
                "services": [{ "protocol": protocol, "endpoint": "ws://127.0.0.1/" }],
            })
        };
        // Received records keep protocols this version does not know.
        assert!(parse_record(&record("future-thing"), true).is_ok());
        let error = parse_record(&record("future-thing"), false).unwrap_err();
        assert!(error
            .to_string()
            .contains("name your own with Protocol::custom"));
        assert!(parse_record(&record("x-acme-thing"), false).is_ok());

        assert!(Protocol::custom("Acme", "thing").is_err());
        assert!(Protocol::custom("acme", "-thing").is_err());
        assert!(Protocol::custom("acme", &"a".repeat(64)).is_err());
        let custom = Protocol::custom("acme", "sync-ws").unwrap();
        assert!(!custom.is_registered());
        assert_eq!(custom.to_string(), "x-acme-sync-ws");
    }
}
