# 📡 pingering

`pingering` is a terminal ping with a live one-line bar graph per host, in
the spirit of gping: each sample is one block character whose shape scales
with latency, scrolling right-to-left under the host label, with a one-line
detail block under the graph. A host resolving to both IPv4 and IPv6 is
pinged on both. `--trace <host>` traces the route (one trace per selected
family) and then live-pings every hop that has an address, mtr-style.

## 📸 Screenshots

Trace mode with everything on — legend, scale hints, detail lines, multipath
discovery (`--multipath paris`), including a self-healing hop that lost 7
pings in a row:

![everything view](screenshots/everything.png)

The same trace in compact mode — one line per hop:

![compact view](screenshots/compact.png)

## 🚀 Build

```
cargo build --release
# binary: target/release/pingering
```

## 📖 Usage

```
USAGE: pingering [--details] [--legend] [--compact] [-n] [-1] [-4|-6]
                 [--interval <ms>] [--interval-mode <mode>]
                 [--interface <name>] [--bar-style <chars>]
                 [--bar-colors <list>] [--multipath <method>]
                 [--color-style <spec>] [--no-config]
                 [--trace <host>] <hosts...>
```

Ping several hosts at once (argv order):

```
pingering 127.0.0.1 localhost 9.9.9.9
```

Traceroute a target and live-ping every hop (dual-stack targets trace on
both families):

```
pingering --trace 9.9.9.9
pingering -n --trace 9.9.9.9          # bare hop IPs, no name resolution
pingering -6 --trace 9.9.9.9          # IPv6 only
pingering --multipath paris --trace 9.9.9.9   # multipath discovery (root)
```

## 📊 Bar graph

One line per host, anchored at the left edge and at most 40 columns wide:
every sample is one character whose height scales with latency against an
auto-snapped scale (`⎽ 🬞 🬦 🮈` by default — set your own ramp with
`--bar-style`); the line fills left-to-right and scrolls once the window is
full.

By default (`bars=random`) every sample gets a random color from a vivid
palette, stable per probe so bars don't flicker. With a fixed bars color
(`--color-style bars=<color>`), color bands are relative to the running
average of the host:

| Latency vs average | Color |
| --- | --- |
| ≤ 0.5× average | 🟢 green |
| 0.5×–1× average | 🟡 yellow |
| 1×–1.5× average | 🟠 orange |
| > 1.5× average | 🔴 red |
| lost sample | blank |

`--bar-colors` instead maps one color per ramp level, low to high.

## 🧱 Layout

Hosts stack top-down and each takes only the rows it needs: a label row
(`ip (name)`), the graph line, and a one-line detail block:

```
Current 45.32 ms  Min 39.50  Avg 45.12  Max 67.90  Recv 532/824  Loss 35.4%
```

`--compact` squeezes each host into a single line: label, bars, and the
compact detail block (`Cur 45.50ms  Avg 45.12  Loss 35.4%`) side by side.

## 🎛️ Flags

| Flag | Meaning |
| --- | --- |
| `--details` | show the detail line under each graph. **On by default**; `d` toggles it. |
| `--legend` | show the key bindings (two header rows) and each graph's scale. **Hidden by default**. |
| `--compact` | one line per host: label, bar window, compact detail block; respects `--details`/`d`. **Hidden by default**. |
| `-n` | do not resolve names: trace hops show bare IPs |
| `-1` | at most one address per family per name. **On by default**; `1` toggles it. |
| `-4` | IPv4 only (default: both families) |
| `-6` | IPv6 only (default: both families) |
| `--interval <ms>` | ping cadence in milliseconds (default 1000) |
| `--interval-mode <mode>` | `sequence` (default): hosts take turns, one send per interval; `burst`: all pings sent together after each interval; `random`: like sequence but in random order (also jitters trace hops' first send). Trace hops otherwise ping every interval. |
| `--interface <name>` | bind ping sockets and traceroute to this interface (its address becomes the source) |
| `--bar-style <chars>` | bar height ramp, low to high, 2–16 characters (default `⎽🬞🬦🮈`) |
| `--bar-colors <list>` | comma-separated colors for the ramp levels, low to high (2–16; overrides `--color-style bars` and the latency bands) |
| `--multipath <method>` | multipath discovery for the native traceroute: `paris` varies the UDP source port, `dublin` the ICMP identifier (requires root or `cap_net_raw`) |
| `--color-style <spec>` | per-element colors: comma-separated `key=value` with keys `title`, `bars`, `details`, `legend`, `scale`, `hop`, `ip`, `name`, `errors`, `message`; values are color names (`red`, `green`, `blue`, `yellow`, `magenta`, `cyan`, `white`, `gray`, `dark-gray`, `orange`, `black`), `#rrggbb`, `random` (bars only), or `default` |
| `--no-config` | skip reading and generating `~/.config/pingering.conf` |
| `--trace <host>` | trace mode: exactly one target, no positional hosts |
| `-h`, `--help` | print usage and exit 0 |

## 🛤️ Trace mode

- One trace per address family the target resolves to.
- Every hop that reports an address gets its own live ping graph, IPv4 or
  IPv6 as discovered; unresponsive hops (no address) are not shown.
- Hop names come from reverse DNS; `-n` skips resolution.
- If a trace finds no responsive hop, or the trace fails (interface error),
  the reason is shown in the footer and that trace repeats after 60 s until
  it succeeds.
- The traceroute itself is native by default: custom packets built with
  etherparse (ICMP/UDP/TCP-SYN, `probe` config key) sent through a raw
  socket, with a `traceroute` subprocess fallback.

## 🔀 Multipath discovery

`--multipath paris` or `--multipath dublin` (or cycle at runtime with `m`)
enables multipath discovery in the native traceroute: at each ttl it sends
3 probes whose flow identifier varies — Paris varies the UDP source port,
Dublin the ICMP identifier — so routers that balance per flow expose
multiple paths; every distinct next hop gets its own row.

## 🩺 Self-healing

If a pinger hits a network error, or every ping is lost more than 6 times in
a row, it pauses for 60 s — the label row shows the reason (`7 pings lost in
a row; restarting in 60 s`) — then rebuilds its socket and resumes. Failed
rebuilds wait again, retrying every 60 s until the network is back.

## ⌨️ Keys

| Key | Action |
| --- | --- |
| `4` | toggle the IPv4 family and re-resolve |
| `6` | toggle the IPv6 family and re-resolve (the last enabled family can't be disabled) |
| `t` | toggle traceroute mode for the first host (ping mode with hosts only) |
| `1` | toggle one-address-per-family and re-resolve the hosts |
| `m` | cycle multipath discovery: none → paris → dublin → none (a running trace restarts) |
| `n` / `p` | step the trace target to the next / previous argv host |
| `h` | toggle the legend (key bindings in the two header rows) |
| `s` | toggle the scale hints |
| `c` | toggle compact mode (one line per host) |
| `d` | toggle the detail line |
| `q`, `Ctrl+C` | quit (exit 0) |

## ⚙️ Configuration

On first run (unless `--no-config` is given) pingering generates
`~/.config/pingering.conf` with every default commented out — uncomment a
line to change it. Values in the file are overrides by argv flags. Keys:
`details`, `legend`, `scale`, `compact`, `single`, `interval`,
`interval-mode`, `probe` (`icmp`/`udp`/`tcp`), `interface`, `bar-style`,
`bar-colors`, `color-style`, `family` (`v4`/`v6`/`both`).

Defaults: one address per family (`single`), sequence scheduling, the detail
line on, the thin bar ramp `⎽🬞🬦🮈`, and
`color-style = title=green,details=#444444,bars=random,legends=#444444`.

## 📏 Metrics

| Metric | Value |
| --- | --- |
| Version | 0.1.1 |
| Source | 5,322 lines in `src/` (8 modules) |
| Dependencies | 5 direct crates |
| Release binary | ~1.0 MiB stripped |
| Language / edition | Rust, edition 2024 |
| Platform | Linux (ICMP ping sockets) |

## ✅ Requirements

- Linux with ICMP ping sockets permitted: `net.ipv4.ping_group_range` must
  include your group (e.g. `sysctl -w net.ipv4.ping_group_range="0 2147483647"`);
  otherwise socket creation fails with `error: ICMP sockets unavailable`.
  This covers both ICMPv4 and ICMPv6 ping sockets.
- `--trace` uses a native raw-socket traceroute (requires root or
  `cap_net_raw`); without it, pingering falls back to `traceroute` in
  `PATH` (e.g. `/usr/sbin/traceroute`).
