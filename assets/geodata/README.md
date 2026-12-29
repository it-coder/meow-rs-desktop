# Bundled GeoIP / GeoIP-ASN / GeoSite databases

These databases let Clash/meow profiles containing `GEOIP`, `IP-ASN` or
`GEOSITE` rules start without downloading GitHub release assets first.
They are copied into the app data directory's kernel home on first launch
(existing files are never overwritten).

Source: MetaCubeX [meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat)
`latest` release assets:

- `country.mmdb` → saved as `Country.mmdb`
- `GeoLite2-ASN.mmdb`
- `geosite.dat`

The upstream repository is licensed under **GPL-3.0**; see
[`../licenses/meta-rules-dat-LICENSE`](../licenses/meta-rules-dat-LICENSE).
MetaCubeX's generated databases derive from third-party data (including
GeoLite/MaxMind data); review upstream and MaxMind terms before redistribution.
For a public distribution, replace or refresh these assets with a build you
have reviewed under those terms. The files are kept out of `meow-rs` itself
and only copied into the desktop app bundle.

SHA-256 of the checked-in files:

```text
fded1433834a974a398e7c8f2841246df152badbbb69264e4c14b24b98a63a66  Country.mmdb
397f7c0549849a70463779c0710aa17c098ab705d98d0231f97e4cf4127a88c8  GeoLite2-ASN.mmdb
7c52dd8f1085a863529743896badb8a034b37b28f66f783dd62215b1f5c514e8  geosite.dat
```

Refresh with `scripts/fetch-geodata.sh` (requires network access to GitHub
release assets).
