# SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception
## Builds and checks Funlink v1 records and hub answers. FunlinkPeer uses it;
## games normally do not need it directly.
extends RefCounted

## The registered protocols and the URL schemes each allows.
const PROTOCOLS := {
	"ofs-ws": ["ws", "wss"],
	"ofs-ws-extended": ["ws", "wss"],
	"ofs-ws-fapland": ["ws", "wss"],
	"buttplug-ws": ["ws", "wss"],
	"vlc-http": ["http"],
	"mpc-http": ["http"],
	"whirligig-tcp": ["tcp"],
	"tcode-ws": ["ws", "wss"],
	"tcode-tcp": ["tcp"],
	"tcode-udp": ["udp"],
	"edi": ["http"],
	"mpv-ipc": ["unix"],
	"tcode-serial": ["serial"],
}
## The ports hubs listen on, from first to last.
const FIRST_PORT := 37420
const PORT_COUNT := 10
## The beacon's UDP port and multicast group.
const LAN_PORT := 37420
const BEACON_GROUP := "239.255.37.20"
const BROADCAST := "255.255.255.255"
const MAX_ICON := 65536
const MAX_LAN_RECORD := 1200
const STATES := ["available", "connected", "dismissed", "unsupported"]
const _ALPHABET := "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"


## A random session for one launch: 16 letters and digits.
static func new_session() -> String:
	var bytes := Crypto.new().generate_random_bytes(16)
	var session := ""
	for byte in bytes:
		session += _ALPHABET[byte % _ALPHABET.length()]
	return session


## The ports to announce to: `FUNLINK_PORT` when set, otherwise 37420 to 37429.
static func ports() -> Array[int]:
	var single := _env_port("FUNLINK_PORT")
	if single > 0:
		return [single]
	var all: Array[int] = []
	for offset in PORT_COUNT:
		all.append(FIRST_PORT + offset)
	return all


## The beacon port: `FUNLINK_LAN_PORT` when set, otherwise 37420.
static func lan_port() -> int:
	var port := _env_port("FUNLINK_LAN_PORT")
	return port if port > 0 else LAN_PORT


static func _env_port(name: String) -> int:
	var raw := OS.get_environment(name)
	if raw.is_valid_int() and int(raw) > 0 and int(raw) < 65536:
		return int(raw)
	return 0


static func _matches(pattern: String, text: String) -> bool:
	var regex := RegEx.new()
	regex.compile(pattern)
	return regex.search(text) != null


static func _is_text(value: Variant, min_length: int, max_length: int) -> bool:
	return value is String and value.length() >= min_length and value.length() <= max_length


## Splits an absolute URL into `scheme`, `host` (IPv6 in brackets), `port`
## (a string, maybe empty) and `rest` (path, query and fragment). Returns an
## empty dictionary for anything else, including URLs with user information.
static func parse_url(url: String) -> Dictionary:
	var separator := url.find("://")
	if separator <= 0:
		return {}
	var scheme := url.substr(0, separator).to_lower()
	if not _matches("^[a-z][a-z0-9+.-]*$", scheme):
		return {}
	var after := url.substr(separator + 3)
	var end := after.length()
	for mark in ["/", "?", "#"]:
		var index := after.find(mark)
		if index != -1 and index < end:
			end = index
	var authority := after.substr(0, end)
	if authority.contains("@"):
		return {}
	var host := authority
	var port := ""
	if authority.begins_with("["):
		var close := authority.find("]")
		if close == -1:
			return {}
		host = authority.substr(0, close + 1)
		var tail := authority.substr(close + 1)
		if tail != "":
			if not tail.begins_with(":"):
				return {}
			port = tail.substr(1)
	else:
		var colon := authority.rfind(":")
		if colon != -1:
			host = authority.substr(0, colon)
			port = authority.substr(colon + 1)
	if port != "" and (not port.is_valid_int() or int(port) < 0 or int(port) > 65535):
		return {}
	return {"scheme": scheme, "host": host.to_lower(), "port": port, "rest": after.substr(end)}


## Whether `host` is `[::1]` or in 127.0.0.0/8.
static func is_loopback(host: String) -> bool:
	if host == "[::1]":
		return true
	if not _matches("^127(\\.\\d{1,3}){3}$", host):
		return false
	for octet in host.split("."):
		if int(octet) > 255:
			return false
	return true


## Checks one service of our own record. Returns "" when it is valid,
## otherwise what is wrong.
static func check_service(service: Variant, at: String) -> String:
	if not service is Dictionary:
		return "%s must be a dictionary" % at
	var protocol: Variant = service.get("protocol")
	if not protocol is String or protocol.length() > 64 \
			or not _matches("^[a-z0-9]+(-[a-z0-9]+)*$", protocol):
		return "%s.protocol must be a protocol name" % at
	if not PROTOCOLS.has(protocol) and not _matches("^x-[a-z0-9]+-[a-z0-9]+(-[a-z0-9]+)*$", protocol):
		return "%s.protocol %s is not registered; name your own x-<vendor>-<name>" % [at, protocol]
	var endpoint: Variant = service.get("endpoint")
	if not endpoint is String:
		return "%s.endpoint must be a URL" % at
	var url := parse_url(endpoint)
	if url.is_empty():
		return "%s.endpoint must be an absolute URL" % at
	if not is_loopback(url.host):
		return "%s.endpoint must use a loopback host such as 127.0.0.1" % at
	if PROTOCOLS.has(protocol) and not PROTOCOLS[protocol].has(url.scheme):
		return "%s.endpoint must use %s for %s" % [at, " or ".join(PROTOCOLS[protocol]), protocol]
	var features: Variant = service.get("features")
	if features != null:
		if not (features is Array or features is PackedStringArray) or features.size() > 16:
			return "%s.features must be up to 16 strings" % at
		for feature in features:
			if not _is_text(feature, 1, 64):
				return "%s.features must be up to 16 strings" % at
	return ""


## Checks our own record. Returns "" when it is valid, otherwise what is wrong.
static func check_record(record: Dictionary) -> String:
	var id: Variant = record.get("id")
	if not id is String or not _matches("^[A-Za-z0-9._-]{1,64}$", id):
		return "id must be 1 to 64 characters from A-Z a-z 0-9 . _ -"
	var session: Variant = record.get("session")
	if not session is String or not _matches("^[A-Za-z0-9]{8,32}$", session):
		return "session must be 8 to 32 letters and digits"
	if not _is_text(record.get("name"), 1, 64):
		return "name must be 1 to 64 characters"
	if record.has("version") and not _is_text(record.version, 0, 32):
		return "version must be up to 32 characters"
	if record.has("icon"):
		var icon: Variant = record.icon
		if not icon is String or not icon.begins_with("data:image/png;base64,") \
				or icon.length() > MAX_ICON:
			return "icon must be a PNG data URI of at most 64 KiB"
	var services: Variant = record.get("services")
	if not services is Array or services.is_empty() or services.size() > 8:
		return "services must hold 1 to 8 services"
	for index in services.size():
		var problem := check_service(services[index], "services[%d]" % index)
		if problem != "":
			return problem
	if record.has("ext"):
		if not record.ext is Dictionary:
			return "ext must be a dictionary"
		for key in record.ext:
			if not key is String or not _matches("(?i)^[a-z0-9-]+(\\.[a-z0-9-]+)+$", key):
				return "ext keys must be reverse domain names such as org.example"
	return ""


## The record to send: only the fields Funlink knows, in the usual order.
static func make_record(id: String, session: String, name: String, version: String,
		services: Array, icon: String, ext: Dictionary) -> Dictionary:
	var record := {"id": id, "session": session, "name": name}
	if version != "":
		record.version = version
	if icon != "":
		record.icon = icon
	var copied: Array = []
	for service in services:
		if not service is Dictionary:
			copied.append(service)
			continue
		var entry := {"protocol": service.get("protocol"), "endpoint": service.get("endpoint")}
		if service.get("features") != null:
			entry.features = Array(service.features)
		copied.append(entry)
	record.services = copied
	if not ext.is_empty():
		record.ext = ext
	return record


## The beacon announce of a record: no icon, endpoint hosts `0.0.0.0`, no
## `unix` or `serial` services. Returns {"bytes": PackedByteArray} or
## {"error": String}.
static func lan_announce(record: Dictionary) -> Dictionary:
	var services: Array = []
	for service in record.services:
		var url := parse_url(service.endpoint)
		if url.scheme == "unix" or url.scheme == "serial":
			continue
		var entry: Dictionary = service.duplicate()
		var authority: String = "0.0.0.0" + (":" + url.port if url.port != "" else "")
		entry.endpoint = "%s://%s%s" % [url.scheme, authority, url.rest]
		services.append(entry)
	if services.is_empty():
		return {"error": "the local network needs a service that is not unix or serial"}
	var beacon := {"funlink": 1, "type": "announce", "id": record.id, "session": record.session,
		"name": record.name}
	if record.has("version"):
		beacon.version = record.version
	beacon.services = services
	if record.has("ext"):
		beacon.ext = record.ext
	var bytes := JSON.stringify(beacon, "", false).to_utf8_buffer()
	if bytes.size() > MAX_LAN_RECORD:
		return {"error": "the local network record exceeds 1200 bytes"}
	return {"bytes": bytes}


## The beacon bye of a record.
static func lan_bye(record: Dictionary) -> PackedByteArray:
	return JSON.stringify({"funlink": 1, "type": "bye", "id": record.id,
		"session": record.session}, "", false).to_utf8_buffer()


## Reads a hub's answer: {"hub": {"id", "name", "version"?}, "supported",
## "state"}. Returns an empty dictionary when it is none.
static func parse_hub_status(value: Variant) -> Dictionary:
	if not value is Dictionary:
		return {}
	var hub: Variant = value.get("hub")
	if not hub is Dictionary or not hub.get("id") is String or not hub.get("name") is String:
		return {}
	var info := {"id": hub.id, "name": hub.name}
	if hub.get("version") is String:
		info.version = hub.version
	var supported: Array[String] = []
	if value.get("supported") is Array:
		for protocol in value.supported:
			if protocol is String:
				supported.append(protocol)
	var state: Variant = value.get("state")
	return {"hub": info, "supported": supported,
		"state": state if state is String and STATES.has(state) else "available"}


## Parses one beacon datagram. Returns an empty dictionary for anything that
## is not a Funlink v1 beacon object of at most 1200 bytes.
static func parse_beacon(bytes: PackedByteArray) -> Dictionary:
	if bytes.size() > MAX_LAN_RECORD:
		return {}
	var value: Variant = JSON.parse_string(bytes.get_string_from_utf8())
	if not value is Dictionary or not value.get("type") is String:
		return {}
	var version: Variant = value.get("funlink")
	if not (version is float or version is int) or version != 1:
		return {}
	return value


## A PNG data URI of a texture, scaled down to at most 128 pixels on each
## side. Returns "" when there is no image to read.
static func icon_uri(texture: Texture2D) -> String:
	if texture == null:
		return ""
	var image := texture.get_image()
	if image == null or image.is_empty():
		return ""
	image = image.duplicate()
	if image.is_compressed():
		image.decompress()
	if image.get_width() > 128 or image.get_height() > 128:
		var scale := 128.0 / maxf(image.get_width(), image.get_height())
		image.resize(maxi(1, roundi(image.get_width() * scale)),
			maxi(1, roundi(image.get_height() * scale)), Image.INTERPOLATE_LANCZOS)
	return "data:image/png;base64," + Marshalls.raw_to_base64(image.save_png_to_buffer())


## Reads an address typed by the user: an IP address, maybe with a port, such
## as `192.168.2.40`, `192.168.2.40:37420`, `fe80::1` or `[fe80::1]:37420`.
## Returns {"address", "port"} or an empty dictionary.
static func parse_host(host: String, default_port: int) -> Dictionary:
	host = host.strip_edges()
	var address := host
	var port := str(default_port)
	if host.begins_with("["):
		var close := host.find("]")
		if close == -1:
			return {}
		address = host.substr(1, close - 1)
		var tail := host.substr(close + 1)
		if tail != "":
			if not tail.begins_with(":"):
				return {}
			port = tail.substr(1)
	elif host.count(":") == 1:
		address = host.get_slice(":", 0)
		port = host.get_slice(":", 1)
	if not address.is_valid_ip_address() or not port.is_valid_int() \
			or int(port) < 1 or int(port) > 65535:
		return {}
	return {"address": address, "port": int(port)}
