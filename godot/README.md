# Funlink for Godot

A GDScript add-on for Godot 4.2 or later that announces a game to Funlink hubs
such as RustyFunPlayer, so they offer the player a one-click **Connect**. It is
a peer only: it announces to hubs on this machine over loopback HTTP and, when
asked, to hubs on the local network over the Funlink beacon.

Plain GDScript, so it runs in every desktop and Android export without building
anything. Godot .NET projects can use the [C# library](../csharp) instead, which
also finds hubs and speaks DNS-SD.

## Install

Download `funlink-godot-<version>.zip` from a
[release](https://github.com/FapLandPartyDev/funlink/releases) and unpack it
into your project, so that `addons/funlink/` sits next to `project.godot`.
Enabling it under **Project Settings > Plugins** is optional; the
**FunlinkPeer** node is available either way.

## Use

```gdscript
# In an autoload, or any node that lives as long as the game.
var funlink := FunlinkPeer.new()

func _ready() -> void:
	funlink.app_id = "my-game"
	funlink.app_name = "My Game"
	funlink.app_version = "1.0.0"
	funlink.services = [{"protocol": "ofs-ws", "endpoint": "ws://127.0.0.1:8080/ofs"}]
	funlink.hubs_changed.connect(_on_hubs_changed)
	add_child(funlink)  # starts announcing

func _on_hubs_changed(hubs: Array) -> void:
	for hub in hubs:
		print(hub.hub.name, " ", hub.state)  # available, connected, dismissed, unsupported
```

Or add a **FunlinkPeer** node in the editor and fill in the inspector.

| Property | Meaning |
| --- | --- |
| `app_id` | Stable for the game: 1 to 64 characters from `A-Z a-z 0-9 . _ -`. |
| `app_name`, `app_version` | What hubs show. |
| `services` | Dictionaries with `protocol`, `endpoint` (on `127.0.0.1`) and optional `features`. |
| `icon` | A square texture, sent scaled to 128 pixels. |
| `ext` | Application data, keyed by reverse domain names. |
| `lan` | Also announce on the local network. Your services must then listen on a network interface. |
| `lan_hosts` | With `lan`, also send to these addresses, such as a hub on another subnet. |
| `autostart` | Start when the node enters the tree (on by default); otherwise call `start()`. |

After changing properties while it runs, call `update()`. The node says bye when
it leaves the tree or the window closes; `stop()` does the same earlier. It keeps
announcing while the game is paused.

### Local network

Godot cannot share a UDP port, so the add-on never binds the beacon port 37420:
holding it would keep a hub on the same machine from listening. It therefore
answers no hub queries, and hubs find the game by its next announce, within 5
seconds. It does not speak DNS-SD.

### Exports

- Android: enable the **INTERNET** permission in the export preset.
- Web: browsers cannot open these sockets; `start()` returns `ERR_UNAVAILABLE`.

## Tests

```sh
godot --headless --path godot --script res://test/test_record.gd
(cd typescript && npm ci && npm run build)
bash godot/test/interop/run.sh   # against the TypeScript hub
```

## License

`LGPL-3.0-or-later WITH LGPL-3.0-linking-exception`: the add-on files are under
the [GNU LGPL 3.0 or later](addons/funlink/COPYING.LESSER) with a
[linking exception](addons/funlink/LICENSE-EXCEPTION), so a game may ship them
inside its export without providing the means to relink. Changes to the add-on
itself stay under the LGPL.
