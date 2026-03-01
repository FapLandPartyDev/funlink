# Funlink for MultiFunPlayer

This [C# example](https://github.com/FapLandPartyDev/funlink/blob/v0.1.1/examples/mfp-funlink/FunLink.cs) doubles as a Windows plugin for MultiFunPlayer 1.32.1. It discovers local OFS servers such as PlayHound and FapLand. RustyFunPlayer already includes Funlink support.

## Connect PlayHound

1. Close MultiFunPlayer and [download the plugin ZIP](https://github.com/FapLandPartyDev/funlink/releases/download/v0.1.1/Funlink-MultiFunPlayer-0.1.1.zip).
2. Extract it beside `MultiFunPlayer.exe`. Check that `Plugins/FunLink/` contains both `FunLink.cs` and `Funlink.dll`.
3. Start MultiFunPlayer. Disconnect other media sources, including the built-in OFS source. Keep your usual outputs configured.
4. In PlayHound Desktop, enable the OFS WebSocket server and select `ofs-ws-extended`.
5. Expand the **FunLink** plugin in MultiFunPlayer. Within a few seconds, **Connect to playhound** should appear. Click it and look for **Extended OFS** in the header.

Only connect to trusted apps. Extended OFS shares playback, script names, output identifiers, connection states and ranges. An app can change output ranges through MFP's normal controls. These changes can persist after disconnect.

## Check the connection

Start with a disconnected test output. Play a video with a script. Check that MFP follows play, pause and seek. Check that PlayHound lists the output and shows its range. Change one bound in PlayHound, check it in MFP, then restore it. **Disconnect** stops playback from this source.

If the header shows **OFS**, playback and scripts work, but the server has not answered the extended handshake. Check the server mode and reconnect. If no button appears, check that both apps run on the same computer and the server is on.

## How the example works

- `OnInitialize` starts a .NET `FunlinkHub` for `ofs-ws`, `ofs-ws-extended` and `ofs-ws-fapland`. `RefreshOffers` groups services by endpoint so one socket gets one button.
- `Connect` opens a WebSocket after a click and reports connection state to the hub. The plugin owns the socket and sends playback and script events directly to MFP.
- `Run` sends `device_hello` and waits for the server's reply before sharing `device_state` or accepting `device_set_range`. MFP's play, seek and speed controls send commands back over the same socket.
- `Append` extends live scripts without replacing them. The plugin reads MFP's view model for the axis update lock and axis enablement. If the lock is unavailable, it omits the append capability so the server sends full scripts instead. These view model details can vary across MFP versions.

## Build from the repository

With the .NET 8 SDK, JDK, Bash, GNU coreutils and zip, run these commands from the Funlink repository root.

```sh
dotnet pack csharp/src/Funlink -c Release -o /tmp/funlink-pack
bash examples/mfp-funlink/package.sh /tmp/funlink-pack
```

The archive in `/tmp/funlink-pack` includes the replaceable Funlink DLL and the LGPL-3.0-or-later license files. MFP compiles the plugin source on startup.
