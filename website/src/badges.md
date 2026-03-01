# Show that you support Funlink

Users can't tell from the outside whether an app speaks Funlink. If yours
does, put a badge where people decide what to download: your EroScripts post,
your README, your website or your store page. It tells them that your app and
their other apps find each other without typing ports and URLs.

## Pick your badge

<div class="badges">

<figure>
<img src="badges/funlink-included.svg" width="264" height="96" alt="Funlink included">
<figcaption>

**Funlink included**: your app [announces itself](announce.md), so hubs offer
to connect to it. Use it for games, script apps and devices.

[PNG](badges/funlink-included.png) · [SVG](badges/funlink-included.svg)

</figcaption>
</figure>

<figure>
<img src="badges/funlink-hub.svg" width="264" height="96" alt="Funlink hub">
<figcaption>

**Funlink hub**: your app [finds announced apps](hub.md) and connects to them.
Use it for device players such as RustyFunPlayer.

[PNG](badges/funlink-hub.png) · [SVG](badges/funlink-hub.svg)

</figcaption>
</figure>

</div>

An app that does both may show both badges.

## EroScripts

Forums such as EroScripts usually accept PNG uploads but not SVG, so use the
PNG. It is drawn at twice its display size so it stays sharp on
high-resolution screens:

1. Download the PNG of your badge.
2. Drag it into the post editor.
3. Change the size in the inserted line to `264x96`:

```markdown
![Funlink included|264x96](upload://…)
```

Put it near the top of your post, next to the download link, and mention in a
sentence what it means for your users, for example: *"Supports Funlink:
RustyFunPlayer offers to connect as soon as the game starts."*

## READMEs and websites

Link the badge to this site, so curious users find out what it means:

```markdown
[![Funlink included](https://faplandpartydev.github.io/funlink/badges/funlink-included.svg)](https://faplandpartydev.github.io/funlink/)
```

```html
<a href="https://faplandpartydev.github.io/funlink/">
  <img src="https://faplandpartydev.github.io/funlink/badges/funlink-hub.svg" width="264" height="96" alt="Funlink hub">
</a>
```

Copying the files into your own repository works just as well.

## License

The badges are free to use, copy and modify without asking or giving credit.
They are dedicated to the public domain under
[CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/). Showing a badge
does not mean that the Funlink project reviewed or endorses your app; please
only show it when your app supports Funlink.
