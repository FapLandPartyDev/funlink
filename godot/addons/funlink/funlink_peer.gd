# SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception
@icon("res://addons/funlink/icon.svg")
class_name FunlinkPeer
extends Node
## Announces the game to Funlink hubs such as RustyFunPlayer, so they offer
## the player a one-click Connect.
##
## Add it to a scene or as an autoload, fill in [member app_id],
## [member app_name] and [member services], and it announces from
## [method Node._ready] until it leaves the tree. It sends to every hub on
## this machine over loopback HTTP and, with [member lan], to hubs on the
## local network over the Funlink beacon.
## [codeblock]
## var funlink := FunlinkPeer.new()
## funlink.app_id = "org.example.game"
## funlink.app_name = "My Game"
## funlink.services = [{"protocol": "ofs-ws", "endpoint": "ws://127.0.0.1:8080/ofs"}]
## add_child(funlink)
## [/codeblock]

## Emitted when the hubs that know the game, or their answers, change. Each
## entry is a dictionary with [code]hub[/code] ([code]id[/code],
## [code]name[/code], maybe [code]version[/code]), [code]supported[/code],
## [code]state[/code] ([code]available[/code], [code]connected[/code],
## [code]dismissed[/code] or [code]unsupported[/code]) and [code]address[/code].
signal hubs_changed(hubs: Array)

const Record := preload("funlink_record.gd")

const _INTERVAL_MS := 5000
## Hubs refuse announces of one ID less than 200 ms apart.
const _MIN_GAP_MS := 250
const _TIMEOUT_MS := 1000
const _BYE_TIMEOUT_MS := 300
## Hubs answer every beacon announce, so a status older than three rounds is gone.
const _LAN_STATUS_MS := 15000

## Stable for the game, such as [code]org.example.game[/code]: 1 to 64
## characters from A-Z a-z 0-9 . _ -
@export var app_id := ""
## The name hubs show.
@export var app_name := ""
## The version hubs show, if any.
@export var app_version := ""
## What the game offers, each as [code]{"protocol": "ofs-ws", "endpoint":
## "ws://127.0.0.1:8080/ofs", "features": [...]}[/code]; features are optional.
## Endpoints name 127.0.0.1. Call [method update] after changing it while
## announcing.
@export var services: Array = []
## A square icon hubs show, scaled to 128 pixels.
@export var icon: Texture2D
## Also announce to hubs on other machines of the local network. Endpoint
## hosts then become [code]0.0.0.0[/code], so the services must listen on a
## network interface, not only on 127.0.0.1.
@export var lan := false
## With [member lan], also send the announce to these addresses, such as
## [code]192.168.2.40[/code] or [code]192.168.2.40:37420[/code], which reaches
## a hub on another subnet or where multicast does not pass.
@export var lan_hosts: PackedStringArray = []
## Start announcing when the node enters the tree.
@export var autostart := true
## Application data for hubs, keyed by reverse domain names such as
## [code]org.example[/code].
@export var ext := {}

## This launch's session, while announcing.
var session := ""
## The hubs that answered lately; see [signal hubs_changed].
var hubs: Array = []
## Why the latest [method start] or [method update] failed, or "".
var last_error := ""

var _running := false
var _record := {}
var _body := PackedByteArray()
var _next_round := 0
var _last_round := -_MIN_GAP_MS
var _requests: Array = []
## Answers of hubs on this machine, by port.
var _local := {}
var _lan_beacon := PackedByteArray()
var _lan_port := Record.LAN_PORT
var _sender: PacketPeerUDP
## Answers of hubs on the local network, by address and hub ID: {status, at}.
var _remote := {}


class _Request:
	var port: int
	var tcp := StreamPeerTCP.new()
	var payload: PackedByteArray
	var data := PackedByteArray()
	var sent := false
	var deadline: int


func _init() -> void:
	# Pausing the game must not make hubs forget it.
	process_mode = Node.PROCESS_MODE_ALWAYS


func _ready() -> void:
	if autostart:
		start()


func _exit_tree() -> void:
	stop()


func _notification(what: int) -> void:
	if what == NOTIFICATION_WM_CLOSE_REQUEST or what == NOTIFICATION_PREDELETE:
		stop()


## Whether the node announces now.
func is_running() -> bool:
	return _running


## Starts announcing. Returns OK; ERR_INVALID_PARAMETER with
## [member last_error] set when the record breaks the rules; or ERR_UNAVAILABLE
## in a web export, which cannot open sockets.
func start() -> Error:
	if _running:
		return update()
	if OS.has_feature("web"):
		push_warning("Funlink: web exports cannot open sockets, so the game is not announced")
		return ERR_UNAVAILABLE
	session = Record.new_session()
	var problem := _build()
	if problem != "":
		return _fail(problem)
	_running = true
	if lan:
		for host in lan_hosts:
			if Record.parse_host(host, Record.LAN_PORT).is_empty():
				push_warning("Funlink: %s is no IP address; it is skipped" % host)
		_start_lan()
	_next_round = 0
	return OK


## Sends the changed [member services], [member app_name] and other fields at
## once, as the same launch.
func update() -> Error:
	if not _running:
		return OK
	var problem := _build()
	if problem != "":
		return _fail(problem)
	_next_round = maxi(Time.get_ticks_msec(), _last_round + _MIN_GAP_MS)
	return OK


## Stops announcing and tells every hub that the game left. Called on its
## own when the node leaves the tree or the window closes.
func stop() -> void:
	if not _running:
		return
	_running = false
	for request in _requests:
		request.tcp.disconnect_from_host()
	_requests.clear()
	var bye := JSON.stringify({"id": _record.id, "session": _record.session}, "", false).to_utf8_buffer()
	_send_bye(_local.keys(), bye)
	if _sender != null:
		_send_lan(Record.lan_bye(_record))
		_sender.close()
		_sender = null
	_local.clear()
	_remote.clear()
	_publish()


func _fail(problem: String) -> Error:
	last_error = problem
	push_error("Funlink: " + problem)
	return ERR_INVALID_PARAMETER


## Builds the record and its encodings. Returns "" or what is wrong.
func _build() -> String:
	var record := Record.make_record(app_id, session, app_name, app_version, services,
		Record.icon_uri(icon), ext)
	var problem := Record.check_record(record)
	if problem != "":
		return problem
	var beacon := PackedByteArray()
	if lan:
		var encoded := Record.lan_announce(record)
		if encoded.has("error"):
			return encoded.error
		beacon = encoded.bytes
	_record = record
	_body = JSON.stringify(record, "", false).to_utf8_buffer()
	_lan_beacon = beacon
	last_error = ""
	return ""


func _process(_delta: float) -> void:
	if not _running:
		return
	var now := Time.get_ticks_msec()
	if now >= _next_round:
		_round(now)
	_poll_requests(now)
	if _sender != null:
		_poll_lan(now)
	var expired := false
	for key in _remote.keys():
		if now - _remote[key].at > _LAN_STATUS_MS:
			_remote.erase(key)
			expired = true
	if expired:
		_publish()


func _round(now: int) -> void:
	_last_round = now
	_next_round = now + _INTERVAL_MS
	for port in Record.ports():
		var busy := false
		for request in _requests:
			busy = busy or request.port == port
		if busy:
			continue
		var request := _Request.new()
		request.port = port
		request.payload = _http("announce", port, _body)
		request.deadline = now + _TIMEOUT_MS
		if request.tcp.connect_to_host("127.0.0.1", port) == OK:
			_requests.append(request)
		elif _local.erase(port):
			_publish()
	if _sender != null:
		_send_lan(_lan_beacon)


func _http(path: String, port: int, body: PackedByteArray) -> PackedByteArray:
	var head := ("POST /funlink/v1/%s HTTP/1.1\r\nHost: 127.0.0.1:%d\r\n"
		+ "Content-Type: application/json\r\nContent-Length: %d\r\nConnection: close\r\n\r\n") \
		% [path, port, body.size()]
	var payload := head.to_utf8_buffer()
	payload.append_array(body)
	return payload


## Advances a request. Returns true once it is done.
func _pump(request: _Request) -> bool:
	request.tcp.poll()
	var status := request.tcp.get_status()
	if status == StreamPeerTCP.STATUS_CONNECTED:
		if not request.sent:
			request.sent = request.tcp.put_data(request.payload) == OK
		var available := request.tcp.get_available_bytes()
		if available > 0:
			var got: Array = request.tcp.get_data(available)
			if got[0] == OK:
				request.data.append_array(got[1])
		return _response_complete(request.data)
	return status != StreamPeerTCP.STATUS_CONNECTING


func _poll_requests(now: int) -> void:
	for request in _requests.duplicate():
		var done := _pump(request)
		if not done and now < request.deadline:
			continue
		_requests.erase(request)
		request.tcp.disconnect_from_host()
		var answer := _parse_response(request.data)
		var code: int = answer.get("code", 0)
		if code == 429:
			continue
		var status := Record.parse_hub_status(answer.get("body")) if code == 200 else {}
		if status.is_empty():
			if _local.erase(request.port):
				_publish()
			continue
		status.address = "127.0.0.1"
		if JSON.stringify(_local.get(request.port, {}), "", false) != JSON.stringify(status, "", false):
			_local[request.port] = status
			_publish()


static func _response_complete(data: PackedByteArray) -> bool:
	var text := data.get_string_from_utf8()
	var end := text.find("\r\n\r\n")
	if end == -1:
		return false
	var length := 0
	for line in text.substr(0, end).split("\r\n"):
		if line.to_lower().begins_with("content-length:"):
			length = line.substr(15).strip_edges().to_int()
	return data.size() >= end + 4 + length


## {"code": int, "body": Variant} of an HTTP response, or {} for none.
static func _parse_response(data: PackedByteArray) -> Dictionary:
	var text := data.get_string_from_utf8()
	var end := text.find("\r\n\r\n")
	if end == -1 or not text.begins_with("HTTP/1."):
		return {}
	var parts := text.substr(0, text.find("\r\n")).split(" ")
	if parts.size() < 2 or not parts[1].is_valid_int():
		return {}
	return {"code": parts[1].to_int(), "body": JSON.parse_string(text.substr(end + 4))
		if text.length() > end + 4 else null}


## Sends a bye to the hubs on these ports, waiting a moment for each.
func _send_bye(ports: Array, body: PackedByteArray) -> void:
	var pending: Array = []
	for port in ports:
		var request := _Request.new()
		request.port = port
		request.payload = _http("bye", port, body)
		if request.tcp.connect_to_host("127.0.0.1", port) == OK:
			pending.append(request)
	var deadline := Time.get_ticks_msec() + _BYE_TIMEOUT_MS
	while not pending.is_empty() and Time.get_ticks_msec() < deadline:
		for request in pending.duplicate():
			if _pump(request):
				pending.erase(request)
				request.tcp.disconnect_from_host()
		if not pending.is_empty():
			OS.delay_msec(2)
	for request in pending:
		request.tcp.disconnect_from_host()


## Opens the socket that sends the beacon and hears the hubs' statuses. It
## takes a random port and never binds the shared beacon port: Godot cannot
## share a UDP port, so holding it would keep a hub on this machine from
## listening. Hubs then find the game by its next announce instead of by an
## answer to their query, within 5 seconds.
func _start_lan() -> void:
	_lan_port = Record.lan_port()
	_sender = PacketPeerUDP.new()
	_sender.set_broadcast_enabled(true)
	if _sender.bind(0, "0.0.0.0") != OK:
		push_warning("Funlink: cannot open a UDP socket for the local network")
		_sender = null


## Sends a datagram to the beacon group, the broadcast address and
## [member lan_hosts].
func _send_lan(datagram: PackedByteArray) -> void:
	for target in [Record.BEACON_GROUP, Record.BROADCAST]:
		_sender.set_dest_address(target, _lan_port)
		_sender.put_packet(datagram)
	for host in lan_hosts:
		var target := Record.parse_host(host, _lan_port)
		if not target.is_empty():
			_sender.set_dest_address(target.address, target.port)
			_sender.put_packet(datagram)


func _poll_lan(now: int) -> void:
	while _sender.get_available_packet_count() > 0:
		var datagram := Record.parse_beacon(_sender.get_packet())
		var address := _sender.get_packet_ip()
		if datagram.get("type") != "status" or datagram.get("id") != _record.id \
				or datagram.get("session") != _record.session:
			continue
		var status := Record.parse_hub_status(datagram)
		if status.is_empty():
			continue
		status.address = address
		var key: String = address + "|" + status.hub.id
		var old_status: Dictionary = _remote.get(key, {}).get("status", {})
		var changed := JSON.stringify(old_status, "", false) != JSON.stringify(status, "", false)
		_remote[key] = {"status": status, "at": now}
		if changed:
			_publish()


func _publish() -> void:
	var next: Array = []
	var ids := {}
	for port in _local:
		next.append(_local[port])
		ids[_local[port].hub.id] = true
	# A hub on this machine that also hears the local network answers both ways; keep one.
	for key in _remote:
		var status: Dictionary = _remote[key].status
		if not ids.has(status.hub.id):
			next.append(status)
	if JSON.stringify(next, "", false) == JSON.stringify(hubs, "", false):
		return
	hubs = next
	hubs_changed.emit(hubs)
