# Changelog

All notable changes to pingering are documented here.

## 0.1.1 — 2026-11-29

### Added
- `m` key cycles multipath discovery: none → paris → dublin → none; a
  running trace restarts so the new method applies.
- Two-row legend in the header: target/scheduling keys
  (`4:ipv4 6:ipv6 t:trace 1:single m:<mode> if:<name>`), then the view keys
  (`h:legend s:scale c:compact d:details q:quit`), each with a ✓ when
  active.

### Fixed
- The nine-key legend overflowed 80-column terminals (`d:details` and
  `q:quit` fell off) — split into two rows.
- `app.single` and `app.multipath` were never assigned from argv, so
  `-1`, `--multipath` and the `m`-key cycle started from inactive defaults
  at runtime.
- `--help` usage summary was missing `--bar-colors`, `--multipath` and
  `--no-config`, and the keys line was missing `m`.

### Changed
- README rewritten for the current feature set, with screenshots and repo
  metrics.

## 0.1.0 — 2026-11-14

Initial release.

- TUI multi-ping: one left-anchored, height-scaled one-line bar graph per
  host (40 columns max), per-sample colors, blank columns for lost samples.
- Dual-stack: a host resolving to both families is pinged on both;
  `-1`/`-4`/`-6` and the `1`/`4`/`6` keys control families and
  one-address-per-family with live re-resolution.
- Traceroute mode (`--trace <host>`, `t` key): one trace per family, every
  hop with an address live-pinged mtr-style, `n`/`p` step through the argv
  hosts as targets, failed traces repeat after 60 s with the reason in the
  footer.
- Native raw-socket traceroute with custom packets built by etherparse
  (ICMP/UDP/TCP-SYN via the `probe` setting) and a `traceroute` subprocess
  fallback; multipath discovery with `--multipath paris|dublin`.
- Scheduling: `--interval <ms>` and `--interval-mode burst|sequence|random`.
- Styling: `--bar-style`, `--bar-colors`, `--color-style` (title, bars,
  details, legend, scale, hop, ip, name, errors, message; `bars=random`
  palette), `--compact` single-line-per-host view.
- Interface binding with `--interface`; name resolution with `-n`.
- Runtime toggles: `h` legend, `s` scale, `c` compact, `d` details.
- Self-healing workers: sustained loss or network errors pause the pinger
  for 60 s, then it rebuilds its socket and resumes.
- Config file `~/.config/pingering.conf` generated with every default
  commented out; `--no-config` skips it.
