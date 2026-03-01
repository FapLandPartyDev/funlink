# SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception
# A Godot peer for interop tests: announces for a few seconds, prints every
# hub change as "hubs <json>", then leaves the tree, which sends the bye.
#   godot --headless --path godot --script res://test/interop/peer.gd -- <lan 0|1> <seconds>
extends SceneTree

const Peer := preload("res://addons/funlink/funlink_peer.gd")

var peer: Node
var until := 0


func _initialize() -> void:
	var args := OS.get_cmdline_user_args()
	peer = Peer.new()
	peer.app_id = "godot-peer-test"
	peer.app_name = "Godot Peer"
	peer.app_version = "0.1.0"
	peer.lan = args.size() > 0 and args[0] == "1"
	if args.size() > 2:
		peer.lan_hosts = [args[2]]
	peer.services = [{"protocol": "ofs-ws", "endpoint": "ws://127.0.0.1:8080/ofs",
		"features": ["seek", "speed"]}]
	peer.ext = {"org.example.test": {"godot": true}}
	peer.hubs_changed.connect(func(hubs: Array) -> void:
		print("hubs ", JSON.stringify(hubs, "", false)))
	root.add_child(peer)
	print("session ", peer.session)
	until = Time.get_ticks_msec() + 1000 * (int(args[1]) if args.size() > 1 else 10)


func _process(_delta: float) -> bool:
	if Time.get_ticks_msec() < until:
		return false
	peer.queue_free()
	return true
