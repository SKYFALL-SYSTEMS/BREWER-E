# 0.12.0-rc.1 · Windows x64

- Native Slint dashboard with the BREWER-E icon, orange accent, server picker and collapsed routing summary.
- Offline Natural Earth globe with cached land, coordinates and route arcs. Missing coordinates break the path.
- Steam, Epic Games and Deluge templates start disabled. Editing disabled groups preserves their state.
- Russian and English UI, tray commands, dynamic labels and client diagnostics. OS and engine messages retain their original language.
- Service updates wait for shutdown and verify the new version over IPC. The client blocks changes during an active session or kill switch. Rust 1.101.0, sing-box 1.14.12 and optional Xray 26.12.22.
- The full Antifilter registry now has a dedicated 48 MiB limit and a 180-second request timeout. Other URLs keep the 24 MiB limit and 25-second timeout.
- Fixed Xray 26.12.22 startup error 23 for XHTTP. The SOCKS bridge and VLESS, VMess and Trojan outbounds use flat settings. Existing profiles are rebuilt in memory when planning a connection.

## Verification

- 28 tests passed. Default tests cover service update guards, disabled presets, cached map rendering, offline geography and list-size limits.
- Two network tests ran separately. The catalog check retrieved all 16 entries. The proxy check used local HTTP endpoints and a separate build with an isolated IPC name. It verified three profiles and recovery from an occupied proxy port. The pinned sing-box engine also accepted a synthetic two-profile TUN configuration in check mode. These checks do not cover a live tunnel.
- Xray 26.12.22 and sing-box 1.14.12 accepted eight paired configurations, including simulated legacy profiles. An authenticated loopback SOCKS bridge carried a local HTTP request through both engines.
- [Windows Server 2025 service test](https://github.com/SKYFALL-SYSTEMS/BREWER-E/actions/runs/52621005899) passed with the original 0.11.0 daemon and the packaged 0.12.0-rc.1 daemon. The test verified IPC versions, process replacement, data retention and removal.
- Native screenshots use synthetic data. The example route is illustrative.

## Before upgrading

Export an encrypted backup. Keep the previous client and daemon together. Disconnect the previous session before replacing an installed service. Updating the files beside the client does not guarantee that the installed service was updated. Check the actual route in Inspector before relying on a new policy.

## Validation still required

The Windows package is unsigned. Test live TUN routing, failover and kill-switch recovery on an isolated Windows machine before publishing as stable.
