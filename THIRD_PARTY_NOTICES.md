# Third-party notices

## meow-rs

The bundled `meow` sidecar and the `meow-rs` source checkout are MIT-licensed;
see [`meow-rs/LICENSE`](meow-rs/LICENSE).

## GPUI Kit, GPUI, GPUI Component and related crates

The desktop UI depends on `gpui-kit 1.2.0` and its transitive Rust crates.
They are distributed under their respective licenses (Apache-2.0, MIT, BSD and
others). Cargo's dependency metadata and the respective crate packages contain
the full license texts.

## macOS menu bar tray

The macOS build uses `tray-icon 0.27` and its `muda` menu dependency through the
`tray_icon` crate, distributed under MIT OR Apache-2.0. PNG decoding for the
built-in monochrome template icon uses `png 0.18` (MIT OR Apache-2.0). The
`assets/tray-icon.png` artwork is generated for Meow Desktop from simple vector
shapes and is covered by the project's MIT license.

## Geospatial rule databases

`assets/geodata/Country.mmdb`, `GeoLite2-ASN.mmdb` and `geosite.dat` are
downloaded from the MetaCubeX
[meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat) `latest` release
and are distributed under **GPL-3.0**; the license text is included at
[`assets/licenses/meta-rules-dat-LICENSE`](assets/licenses/meta-rules-dat-LICENSE).
The generated databases derive from third-party data (including GeoLite/MaxMind
data); consult the upstream repository and MaxMind terms before redistributing.
The desktop app does not modify these files and preserves any existing copies
in the user's kernel home directory.

## App icon

The bundle icon is derived from `meow-rs/docs/appicon.png` (meow-rs, MIT),
converted to `.icns` with `sips`.
