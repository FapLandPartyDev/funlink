# SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception
# Unit tests of the record helpers and the peer's HTTP handling.
#   godot --headless --path godot --script res://test/test_record.gd
extends SceneTree

const Record := preload("res://addons/funlink/funlink_record.gd")
const Peer := preload("res://addons/funlink/funlink_peer.gd")

var checks := 0
var failures := 0


func expect(condition: bool, what: String) -> void:
	checks += 1
	if not condition:
		failures += 1
		printerr("FAIL ", what)


func good_record() -> Dictionary:
	return Record.make_record("org.example.game", Record.new_session(), "My Game", "1.0",
		[{"protocol": "ofs-ws", "endpoint": "ws://127.0.0.1:8080/ofs", "features": ["seek"]}],
		"", {"org.example": {"level": 3}})


func _initialize() -> void:
	var session := Record.new_session()
	expect(session.length() == 16, "session length")
	expect(Record.new_session() != session, "sessions differ")

	var record := good_record()
	expect(Record.check_record(record) == "", "a good record passes: " + Record.check_record(record))
	expect(JSON.stringify(record, "", false).begins_with('{"id":"org.example.game","session":'), "field order")

	var bad := good_record()
	bad.id = "has space"
	expect(Record.check_record(bad).begins_with("id"), "bad id")
	bad = good_record()
	bad.session = "short"
	expect(Record.check_record(bad).begins_with("session"), "bad session")
	bad = good_record()
	bad.name = ""
	expect(Record.check_record(bad).begins_with("name"), "empty name")
	bad = good_record()
	bad.name = "x".repeat(65)
	expect(Record.check_record(bad).begins_with("name"), "long name")
	bad = good_record()
	bad.services = []
	expect(Record.check_record(bad).begins_with("services"), "no services")
	bad = good_record()
	bad.services[0].endpoint = "ws://192.168.1.2:8080/ofs"
	expect(Record.check_record(bad).contains("loopback"), "non-loopback endpoint")
	bad = good_record()
	bad.services[0].endpoint = "http://127.0.0.1:8080/ofs"
	expect(Record.check_record(bad).contains("ws or wss"), "wrong scheme")
	bad = good_record()
	bad.services[0].protocol = "my-thing"
	expect(Record.check_record(bad).contains("not registered"), "unregistered protocol")
	var custom := good_record()
	custom.services[0] = {"protocol": "x-example-thing", "endpoint": "tcp://127.0.0.1:9"}
	expect(Record.check_record(custom) == "", "custom protocol")
	bad = good_record()
	bad.ext = {"nodot": 1}
	expect(Record.check_record(bad).begins_with("ext"), "ext key")
	var ipv6 := good_record()
	ipv6.services[0].endpoint = "ws://[::1]:8080/ofs"
	expect(Record.check_record(ipv6) == "", "IPv6 loopback")
	expect(not Record.is_loopback("127.0.0.256"), "octet range")
	expect(Record.is_loopback("127.1.2.3"), "127/8")
	expect(Record.parse_url("ws://user@127.0.0.1/").is_empty(), "user information")
	expect(Record.parse_url("ws://127.0.0.1:99999/").is_empty(), "port range")

	var lan := Record.lan_announce(record)
	expect(lan.has("bytes"), "beacon encodes")
	var beacon: Dictionary = JSON.parse_string(lan.bytes.get_string_from_utf8())
	expect(beacon.funlink == 1 and beacon.type == "announce", "beacon header")
	expect(beacon.services[0].endpoint == "ws://0.0.0.0:8080/ofs", "beacon host is 0.0.0.0")
	expect(not beacon.has("icon"), "beacon has no icon")
	expect(beacon.ext["org.example"].level == 3, "beacon keeps ext")
	expect(not Record.parse_beacon(lan.bytes).is_empty(), "beacon parses")
	var big := good_record()
	big.ext = {"org.example": "x".repeat(1200)}
	expect(Record.lan_announce(big).has("error"), "beacon size limit")
	expect(Record.parse_beacon('{"funlink":2,"type":"query"}'.to_utf8_buffer()).is_empty(),
		"other beacon version")
	expect(Record.parse_beacon("[1]".to_utf8_buffer()).is_empty(), "beacon not an object")

	expect(Record.parse_host("192.168.2.40", 37420) == {"address": "192.168.2.40", "port": 37420}, "host")
	expect(Record.parse_host("192.168.2.40:9", 37420).port == 9, "host with port")
	expect(Record.parse_host("[fe80::1]:9", 37420).address == "fe80::1", "IPv6 host with port")
	expect(Record.parse_host("fe80::1", 37420).port == 37420, "bare IPv6 host")
	expect(Record.parse_host("example.org", 37420).is_empty(), "names are refused")

	var status := Record.parse_hub_status({"hub": {"id": "h", "name": "Hub"}, "state": "weird"})
	expect(status.state == "available", "unknown state reads as available")
	expect(Record.parse_hub_status({"hub": {"id": 1}}).is_empty(), "bad hub")

	var response := ("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 50\r\n\r\n"
		+ '{"hub":{"id":"h","name":"Hub"},"state":"connected"}').to_utf8_buffer()
	expect(not Peer._response_complete(response.slice(0, 60)), "partial response")
	expect(Peer._response_complete(response), "full response")
	expect(Peer._parse_response(response).code == 200, "status code")
	expect(Peer._parse_response("HTTP/1.1 204 No Content\r\n\r\n".to_utf8_buffer()).code == 204,
		"204 without body")

	var image := Image.create(300, 200, false, Image.FORMAT_RGBA8)
	image.fill(Color.ORANGE)
	var icon := Record.icon_uri(ImageTexture.create_from_image(image))
	expect(icon.begins_with("data:image/png;base64,"), "icon is a PNG data URI")
	var decoded := Image.new()
	decoded.load_png_from_buffer(Marshalls.base64_to_raw(icon.substr(22)))
	expect(decoded.get_width() == 128 and decoded.get_height() == 85, "icon scaled to 128")

	var peer: Node = Peer.new()
	peer.autostart = false
	peer.app_id = "bad id"
	peer.app_name = "Game"
	peer.services = [{"protocol": "ofs-ws", "endpoint": "ws://127.0.0.1:8080/"}]
	expect(peer.start() == ERR_INVALID_PARAMETER and peer.last_error.begins_with("id"),
		"start refuses a bad record")
	peer.free()

	print("%d checks, %d failures" % [checks, failures])
	quit(1 if failures > 0 else 0)
