# Logo

`logo.svg` is the Funlink logo: the toothed cog, riveted bosses and long shadow
of the [RustyFunPlayer](https://github.com/FapLandPartyDev/RustyFunPlayer) icon,
with a cobalt disc and an interlocked chain link.

`logo-symbolic.svg` is a single-color variant for panels and notification areas
that recolor symbolic icons.

The website uses copies of `logo.svg` as `website/theme/favicon.svg` and
`website/src/logo.svg`, and a 64 pixel render as `website/theme/favicon.png`. The
badges page uses copies of `badges/` in `website/src/badges/`.
Update them together.

## Badges

Apps that support Funlink may show these badges, for example in their
EroScripts posts, READMEs or websites:

| Badge | Use it when your app |
| --- | --- |
| `badges/funlink-included.png` | announces itself, so hubs offer to connect to it. |
| `badges/funlink-hub.png` | finds announced apps and connects to them. |

Each badge comes as an SVG and as a PNG at twice its size (528 × 192 pixels),
for sites such as EroScripts that usually take no SVG uploads. Upload the PNG to
your post and show it at half size:

```markdown
![Funlink included|264x96](upload://…)
```

The badges are free to use, copy and modify without asking or giving credit;
they are dedicated to the public domain under
[CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/). Using them does
not mean that the Funlink project reviewed or endorses your app.
