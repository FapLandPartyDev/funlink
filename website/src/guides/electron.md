# Electron app

Run Funlink in Electron's **main process**: it needs Node's HTTP server and runs while windows come and go. Talk to the renderer over IPC.

This example is a device player such as FunSync Player: it drives devices through Buttplug and TCode over WebSocket, so it runs a hub for those two protocols and asks the user before connecting.

```ts
{{#include ../../../examples/funsync.ts:7:}}
```

The renderer shows the offer with **Connect** and **Not now** and answers through `funlink:answer`. Remember **Always connect** choices by `peer.id` and connect without asking next time.

To **announce** from Electron instead, call `announce()` in the main process when your server is listening, and `close()` in `before-quit`.
