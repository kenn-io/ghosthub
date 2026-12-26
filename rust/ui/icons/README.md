# Icons

The Rust app embeds these line icons from
[Lucide](https://lucide.dev) 1.85.0
([ISC and MIT](../../../LICENSES/Lucide-ISC.txt)). Each file is the upstream SVG
with its stroke width changed from 2 to 1.75, which reads better at the 12 to 16
pixel sizes the app uses.

Source archive SHA-256 checksum:

```text
84810e969eb5174cdf27d34d351126c7d6d0d2a30a3ddd133e1a042a67870921  lucide-static-1.85.0.tgz
```

To add an icon, copy its SVG from the same release, change the stroke width, and
list it in `rust/ui/src/icons.rs`.
