//! Traceroute runner: spawns `traceroute -4|-6 -q 1 -w 2 -m 30 <target>` (one
//! runner per address family; with `-n` when name resolution is disabled)
//! with LC_ALL=C, streams the resolved target header and Hop events from
//! stdout on a reader thread, captures stderr, and classifies the exit: hops
//! found -> Done (their live pingers keep running); no hop with an address,
//! or an operational error (exit >= 2, signal death, spawn failure) ->
//! Failed, and the trace is repeated after [`RETRY_DELAY`]. The child is
//! killed on drop (quit/panic).

use std::io::{BufRead, BufReader, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use crate::probe::{PROBE_ICMP_IDENT, PROBE_SRC_PORT, ProbeKind, TRACE_PORT_BASE};

/// Wait before a failed trace is repeated.
const RETRY_DELAY: Duration = Duration::from_secs(60);

/// One traceroute hop, parsed from a `-q 1` output line.
#[derive(Debug, Clone, PartialEq)]
pub struct Hop {
    pub idx: usize,
    /// Hop address as printed (empty for a lost hop with no address).
    pub addr: String,
    /// Reverse-DNS name traceroute resolved for the hop, unless `-n`.
    pub name: Option<String>,
    /// Min of the hop's probe latencies in ms (`-q 1`: the single probe).
    pub latency_ms: Option<f64>,
    pub lost: bool,
}

/// The target as traceroute itself resolved it, from the output header.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetInfo {
    pub addr: String,
    pub name: Option<String>,
}

/// Events streamed from the traceroute child and the runner's own decisions.
pub enum TraceEvent {
    Target(TargetInfo),
    Hop(Hop),
    /// One stderr line; the app keeps the tail for the failure footer.
    StderrLine(String),
    /// The trace failed; the reason is shown while the runner waits to re-trace.
    Failed(String),
    /// A re-trace is starting: drop previous hops (the caller stops their pingers).
    Reset,
    /// The child finished without a retry-worthy error; hop pinging continues.
    Done(i32),
}

pub struct TraceRunner {
    target: String,
    v6: bool,
    no_resolve: bool,
    interface: Option<String>,
    /// Some while the child runs; killed and reaped on drop.
    child: Option<Child>,
    events: Receiver<TraceEvent>,
    /// The runner pushes its own decisions (Failed/Reset/Done) here too.
    tx: Sender<TraceEvent>,
    /// Hops with an address seen in the current trace (shared with the reader).
    ip_hops: Arc<AtomicUsize>,
    retry_at: Option<Instant>,
}

impl TraceRunner {
    /// Spawn traceroute for one address family. The pre-flight has already
    /// verified the binary exists in PATH; spawn failures after that are
    /// terminal errors.
    pub fn spawn(
        target: &str,
        v6: bool,
        no_resolve: bool,
        interface: Option<&str>,
    ) -> std::io::Result<TraceRunner> {
        let (tx, rx) = channel();
        let ip_hops = Arc::new(AtomicUsize::new(0));
        let mut child = Self::spawn_child(target, v6, no_resolve, interface)?;
        let stdout = child.stdout.take().expect("stdout was piped");
        let stderr = child.stderr.take().expect("stderr was piped");
        Self::start_readers(&tx, stdout, stderr, Arc::clone(&ip_hops))?;
        Ok(TraceRunner {
            target: target.to_string(),
            v6,
            no_resolve,
            interface: interface.map(str::to_string),
            child: Some(child),
            events: rx,
            tx,
            ip_hops,
            retry_at: None,
        })
    }

    fn spawn_child(
        target: &str,
        v6: bool,
        no_resolve: bool,
        interface: Option<&str>,
    ) -> std::io::Result<Child> {
        let mut cmd = Command::new("traceroute");
        cmd.args(["-q", "1", "-w", "2", "-m", "30"]);
        cmd.arg(if v6 { "-6" } else { "-4" });
        if no_resolve {
            cmd.arg("-n");
        }
        if let Some(iface) = interface {
            cmd.args(["-i", iface]);
        }
        cmd.arg(target)
            .env("LC_ALL", "C")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.spawn()
    }

    fn start_readers(
        tx: &Sender<TraceEvent>,
        stdout: ChildStdout,
        stderr: ChildStderr,
        ip_hops: Arc<AtomicUsize>,
    ) -> std::io::Result<()> {
        let tx_out = tx.clone();
        thread::Builder::new()
            .name("trace-stdout".into())
            .spawn(move || {
                // The first line is the resolved-target header; the rest are
                // hop lines.
                let mut header_seen = false;
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if !header_seen {
                        header_seen = true;
                        if let Some(info) = parse_target_line(&line)
                            && tx_out.send(TraceEvent::Target(info)).is_err()
                        {
                            return;
                        }
                        continue;
                    }
                    let Some(hop) = parse_hop(&line) else {
                        continue;
                    };
                    if !hop.addr.is_empty() {
                        ip_hops.fetch_add(1, Ordering::Relaxed);
                    }
                    if tx_out.send(TraceEvent::Hop(hop)).is_err() {
                        return;
                    }
                }
            })?;
        let tx_err = tx.clone();
        thread::Builder::new()
            .name("trace-stderr".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    if tx_err.send(TraceEvent::StderrLine(line)).is_err() {
                        return;
                    }
                }
            })?;
        Ok(())
    }

    /// Drain one event; also drives child-exit classification and the
    /// re-trace timer. Non-blocking.
    pub fn next_event(&mut self) -> Option<TraceEvent> {
        if let Some(child) = self.child.as_mut()
            && let Ok(Some(status)) = child.try_wait()
        {
            self.child = None;
            let code = status.code().unwrap_or(-1);
            match classify_exit(code, self.ip_hops.load(Ordering::Relaxed)) {
                Outcome::Done => {
                    let _ = self.tx.send(TraceEvent::Done(code));
                }
                Outcome::Retry(reason) => {
                    self.retry_at = Some(Instant::now() + RETRY_DELAY);
                    let _ = self.tx.send(TraceEvent::Failed(reason.to_string()));
                }
            }
        }
        if self.child.is_none() && self.retry_at.is_some_and(|at| Instant::now() >= at) {
            self.retry_at = None;
            self.ip_hops.store(0, Ordering::Relaxed);
            let _ = self.tx.send(TraceEvent::Reset);
            match Self::spawn_child(
                &self.target,
                self.v6,
                self.no_resolve,
                self.interface.as_deref(),
            ) {
                Ok(mut child) => {
                    let stdout = child.stdout.take().expect("stdout was piped");
                    let stderr = child.stderr.take().expect("stderr was piped");
                    if let Err(e) =
                        Self::start_readers(&self.tx, stdout, stderr, Arc::clone(&self.ip_hops))
                    {
                        self.retry_at = Some(Instant::now() + RETRY_DELAY);
                        let _ = self.tx.send(TraceEvent::Failed(format!(
                            "failed to start traceroute readers: {e}"
                        )));
                    }
                    self.child = Some(child);
                }
                Err(e) => {
                    self.retry_at = Some(Instant::now() + RETRY_DELAY);
                    let _ = self.tx.send(TraceEvent::Failed(format!(
                        "failed to spawn traceroute: {e}"
                    )));
                }
            }
        }
        self.events.try_recv().ok()
    }

    /// Seconds until the scheduled re-trace, while one is pending.
    pub fn retry_in_secs(&self) -> Option<u64> {
        self.retry_at
            .map(|at| at.saturating_duration_since(Instant::now()).as_secs())
    }
}

impl Drop for TraceRunner {
    fn drop(&mut self) {
        // Kill the child on quit/panic/drop and reap it so it does not linger.
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Exit classification: Done keeps the found hops pinged; Retry schedules a
/// re-trace. traceroute exit codes (Butskoy): 0 all probes replied, 1 some
/// probes lost, >= 2 operational errors (net unreachable, bad usage, ...);
/// a signal death has no code (reported as -1). "No address at all" always
/// retries whatever the code — nothing was found to ping.
enum Outcome {
    Done,
    Retry(&'static str),
}

fn classify_exit(code: i32, ip_hops: usize) -> Outcome {
    if ip_hops == 0 {
        return Outcome::Retry("no responsive hops found");
    }
    match code {
        0 | 1 => Outcome::Done,
        _ => Outcome::Retry("traceroute failed"),
    }
}

/// Parse one traceroute line into a Hop. Deliberately lenient token scan (no
/// regex). Forms handled (LC_ALL=C, Butskoy traceroute):
///   ` 1  127.0.0.1  0.592 ms`                     (with -n, or unresolved)
///   ` 1  gateway.local (192.168.1.1)  0.592 ms`   (resolved: name (ip))
///   ` 3  *` / ` 3  * * *`                         (lost)
///   ` 2  10.0.0.1  30.000 ms !H`                  (trailing !-markers ignored)
/// Header and blank lines yield None.
pub fn parse_hop(line: &str) -> Option<Hop> {
    let toks: Vec<&str> = line.split_whitespace().collect();
    let idx: usize = toks.first()?.parse().ok()?;
    let second = *toks.get(1)?;
    if second == "*" {
        return Some(Hop {
            idx,
            addr: String::new(),
            name: None,
            latency_ms: None,
            lost: true,
        });
    }
    // Reached hop: `name (ip)` (two tokens) or a bare address token.
    let (addr, name) = match paren_addr(second) {
        Some(ip) => (ip, None),
        None => match toks.get(2).and_then(|t| paren_addr(t)) {
            Some(ip) => (ip, Some(second.to_string())),
            None => (second.to_string(), None),
        },
    };
    // Latency: scan the rest for `<number> ms`; trailing !-markers ignored.
    let mut latency_ms: Option<f64> = None;
    let mut prev = "";
    for token in &toks[1..] {
        if *token == "ms" {
            let number = prev.split_once('!').map_or(prev, |(n, _)| n);
            if let Ok(value) = number.parse::<f64>() {
                latency_ms = Some(latency_ms.map_or(value, |cur| cur.min(value)));
            }
        }
        prev = token;
    }
    Some(Hop {
        idx,
        addr,
        name,
        latency_ms,
        lost: false,
    })
}

/// The address inside a `(192.168.1.1)` token.
fn paren_addr(token: &str) -> Option<String> {
    let inner = token.strip_prefix('(')?.strip_suffix(')')?;
    (!inner.is_empty()).then(|| inner.to_string())
}

/// The output header `traceroute to <host> (<ip>), 30 hops max, ...` — the
/// target as traceroute resolved it. Without resolution (`-n`, or a failed
/// reverse lookup) the host token is the bare address and no name is known.
pub fn parse_target_line(line: &str) -> Option<TargetInfo> {
    let rest = line.strip_prefix("traceroute to ")?;
    let toks: Vec<&str> = rest.split_whitespace().collect();
    let host = toks.first()?.trim_end_matches(',');
    if host.is_empty() {
        return None;
    }
    let ip = toks
        .get(1)
        .and_then(|t| paren_addr(t.trim_end_matches(',')));
    Some(TargetInfo {
        addr: ip.clone().unwrap_or_else(|| host.to_string()),
        name: ip.map(|_| host.to_string()),
    })
}

pub struct NativeTrace {
    events: Receiver<TraceEvent>,
}

impl NativeTrace {
    /// Spawn the traceroute thread for `dst` (IPv4). The thread walks ttl
    /// 1..=30, sending one probe per ttl and matching ICMP replies; emits the
    /// same event stream as the subprocess runner and `Done` at the end.
    /// With `multipath` set, `attempts` probes with varying flow identifiers
    /// are sent per ttl and every distinct next hop is emitted as its own
    /// row (Paris varies the UDP source port, Dublin the ICMP identifier).
    pub fn spawn(
        dst: Ipv4Addr,
        kind: ProbeKind,
        multipath: Option<crate::probe::Multipath>,
        attempts: u32,
        ifbind: Option<crate::ping::IfBind>,
        timeout: Duration,
    ) -> std::io::Result<NativeTrace> {
        let (send_sock, src) = raw_send_socket(dst, ifbind)?;
        let recv_sock = raw_icmp_socket(ifbind)?;
        let (tx, rx) = channel();
        thread::Builder::new()
            .name("trace-native".into())
            .spawn(move || {
                run_native(
                    NativePlan {
                        dst,
                        kind,
                        multipath,
                        attempts,
                        src,
                        timeout,
                    },
                    send_sock,
                    recv_sock,
                    tx,
                )
            })?;
        Ok(NativeTrace { events: rx })
    }
}

impl std::ops::Drop for NativeTrace {
    fn drop(&mut self) {
        // Dropping the receiver ends the worker at its next event send.
    }
}

impl NativeTrace {
    /// Drain one event; non-blocking.
    pub fn next_event(&mut self) -> Option<TraceEvent> {
        self.events.try_recv().ok()
    }
}

/// Raw IPv4 socket for sending our custom probes (IP_HDRINCL: the packet
/// carries the full IP header built by etherparse). Returns the socket and
/// the source address the probes carry (the interface address when bound,
/// else the route's source learned via a UDP connect probe).
fn raw_send_socket(
    dst: Ipv4Addr,
    ifbind: Option<crate::ping::IfBind>,
) -> std::io::Result<(Socket, Ipv4Addr)> {
    let sock = Socket::new(Domain::IPV4, Type::RAW, Some(Protocol::from(255)))?; // IPPROTO_RAW
    sock.set_header_included_v4(true)?;
    let src = match ifbind.and_then(|b| b.v4) {
        Some(v4) => v4,
        None => {
            let probe = std::net::UdpSocket::bind("0.0.0.0:0")?;
            probe.connect(SocketAddr::from((dst, 9)))?;
            match probe.local_addr()?.ip() {
                IpAddr::V4(v4) => v4,
                IpAddr::V6(_) => {
                    return Err(ErrorKind::AddrNotAvailable.into());
                }
            }
        }
    };
    if let Some(b) = ifbind
        && let Some(v4) = b.v4
    {
        sock.bind(&SockAddr::from(SocketAddr::from((v4, 0))))?;
    }
    Ok((sock, src))
}

/// Raw ICMP socket for reading the time-exceeded / unreachable / echo-reply
/// responses, bound to the interface address when one is set.
fn raw_icmp_socket(ifbind: Option<crate::ping::IfBind>) -> std::io::Result<Socket> {
    let sock = Socket::new(Domain::IPV4, Type::RAW, Some(Protocol::ICMPV4))?;
    if let Some(b) = ifbind
        && let Some(v4) = b.v4
    {
        sock.bind(&SockAddr::from(SocketAddr::from((v4, 0))))?;
    }
    Ok(sock)
}

/// A traceroute source: the native custom-packet engine or the system
/// `traceroute` subprocess. Both stream the same events.
pub enum TraceSource {
    Subprocess(TraceRunner),
    Native(NativeTrace),
}

impl TraceSource {
    /// Drain one event; non-blocking.
    pub fn next_event(&mut self) -> Option<TraceEvent> {
        match self {
            TraceSource::Subprocess(r) => r.next_event(),
            TraceSource::Native(n) => n.next_event(),
        }
    }

    /// Seconds until the scheduled re-trace, when the runner retries.
    pub fn retry_in_secs(&self) -> Option<u64> {
        match self {
            TraceSource::Subprocess(r) => r.retry_in_secs(),
            TraceSource::Native(_) => None, // the native engine runs to completion
        }
    }
}

/// The probe plan the native engine executes.
struct NativePlan {
    dst: Ipv4Addr,
    kind: ProbeKind,
    multipath: Option<crate::probe::Multipath>,
    attempts: u32,
    src: Ipv4Addr,
    timeout: Duration,
}

fn run_native(plan: NativePlan, send_sock: Socket, recv_sock: Socket, tx: Sender<TraceEvent>) {
    let NativePlan {
        dst,
        kind,
        multipath,
        attempts,
        src,
        timeout,
    } = plan;
    let _ = send_sock.set_read_timeout(Some(Duration::from_millis(100)));
    let _ = recv_sock.set_read_timeout(Some(Duration::from_millis(100)));
    let mut buf = [std::mem::MaybeUninit::<u8>::uninit(); 512];
    for ttl in 1u8..=30 {
        let dst_port = TRACE_PORT_BASE + ttl as u16;
        let t0 = Instant::now();
        // One probe per flow identifier; each may take a different path, so
        // every distinct next hop gets its own row (multipath discovery).
        let mut seen: Vec<Ipv4Addr> = Vec::new();
        let mut reached = false;
        for attempt in 0..attempts.max(1) {
            // Flow identifier: Paris varies the UDP source port, Dublin the
            // ICMP identifier (per attempt). Without multipath both stay
            // constant — one probe per ttl.
            let (src_port, ident) = match multipath {
                Some(crate::probe::Multipath::Paris) => (
                    PROBE_SRC_PORT.wrapping_add(attempt as u16 * 77),
                    PROBE_ICMP_IDENT,
                ),
                Some(crate::probe::Multipath::Dublin) => (
                    PROBE_SRC_PORT,
                    PROBE_ICMP_IDENT.wrapping_add(attempt as u16 * 31),
                ),
                None => (PROBE_SRC_PORT, PROBE_ICMP_IDENT),
            };
            let pkt = crate::probe::build_probe(kind, src, dst, ttl, src_port, ident, dst_port);
            if send_sock.send(&pkt).is_err() {
                break; // send path is broken: emit the lost row below
            }
            // Wait for the matching ICMP reply (bounded by the reply window).
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                match recv_sock.recv(&mut buf) {
                    Ok(n) => {
                        // SAFETY: recv initialized the first n bytes of `buf`.
                        let got: &[u8] =
                            unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, n) };
                        if let Some(m) = crate::probe::match_icmp_response(got, kind, src, dst)
                            && m.ttl == ttl
                            && !seen.contains(&m.hop)
                        {
                            seen.push(m.hop);
                            if tx
                                .send(TraceEvent::Hop(Hop {
                                    idx: ttl as usize,
                                    addr: m.hop.to_string(),
                                    name: None,
                                    latency_ms: Some(t0.elapsed().as_secs_f64() * 1000.0),
                                    lost: false,
                                }))
                                .is_err()
                            {
                                return;
                            }
                            if m.reached {
                                reached = true;
                            }
                        }
                        // A reply for another ttl (or another probe): keep waiting.
                    }
                    Err(e)
                        if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut =>
                    {
                        break; // this attempt's window expired
                    }
                    Err(_) => break,
                }
            }
            if reached {
                break;
            }
        }
        if seen.is_empty() {
            // No reply matched any attempt: one lost row for this ttl.
            let _ = tx.send(TraceEvent::Hop(Hop {
                idx: ttl as usize,
                addr: String::new(),
                name: None,
                latency_ms: None,
                lost: true,
            }));
        }
        // Small gap so routers are not hammered between ttls.
        thread::sleep(Duration::from_millis(20));
    }
    let _ = tx.send(TraceEvent::Done(0));
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_reached_hop_without_name() {
        // Fixture: /usr/sbin/traceroute -n -q 1 -w 2 127.0.0.1 (Butskoy 2.1.6).
        let hop = parse_hop(" 1  127.0.0.1  0.592 ms").unwrap();
        assert_eq!(hop.idx, 1);
        assert_eq!(hop.addr, "127.0.0.1");
        assert_eq!(hop.name, None);
        assert_eq!(hop.latency_ms, Some(0.592));
        assert!(!hop.lost);
    }

    #[test]
    fn parses_named_hop() {
        let hop = parse_hop(" 1  gateway.local (192.168.1.1)  0.592 ms").unwrap();
        assert_eq!(hop.addr, "192.168.1.1");
        assert_eq!(hop.name.as_deref(), Some("gateway.local"));
        assert_eq!(hop.latency_ms, Some(0.592));
        assert!(!hop.lost);
    }

    #[test]
    fn named_hop_without_reply_still_has_the_address() {
        let hop = parse_hop(" 3  host.example (10.0.0.9)  *").unwrap();
        assert_eq!(hop.addr, "10.0.0.9");
        assert_eq!(hop.name.as_deref(), Some("host.example"));
        assert_eq!(hop.latency_ms, None);
        assert!(!hop.lost);
    }

    #[test]
    fn parses_lost_hop() {
        // Fixture: the same command against 1.1.1.1 (unreplied probes).
        let hop = parse_hop(" 3  *").unwrap();
        assert_eq!(hop.idx, 3);
        assert!(hop.lost);
        assert_eq!(hop.addr, "");
        assert_eq!(hop.name, None);
        assert_eq!(hop.latency_ms, None);
    }

    #[test]
    fn ignores_unreachable_markers() {
        let hop = parse_hop(" 2  10.0.0.1  30.000 ms !H").unwrap();
        assert_eq!(hop.addr, "10.0.0.1");
        assert_eq!(hop.latency_ms, Some(30.0));
        assert!(!hop.lost);
    }

    #[test]
    fn ignores_header_and_blank_lines() {
        assert_eq!(
            parse_hop("traceroute to 127.0.0.1 (127.0.0.1), 30 hops max, 60 byte packets"),
            None
        );
        assert_eq!(parse_hop(""), None);
        assert_eq!(parse_hop("   "), None);
    }

    #[test]
    fn multi_star_line_is_lost() {
        let hop = parse_hop(" 5  * * *").unwrap();
        assert!(hop.lost);
    }

    #[test]
    fn exit_classification() {
        // Route found: 0 (all replied) and 1 (some probes lost) are Done.
        assert!(matches!(classify_exit(0, 3), Outcome::Done));
        assert!(matches!(classify_exit(1, 1), Outcome::Done));
        // Nothing to ping: retry whatever the code says.
        assert!(matches!(classify_exit(0, 0), Outcome::Retry(_)));
        assert!(matches!(classify_exit(1, 0), Outcome::Retry(_)));
        // Operational errors (>= 2) and signal death (-1): retry.
        assert!(matches!(classify_exit(2, 5), Outcome::Retry(_)));
        assert!(matches!(classify_exit(-1, 2), Outcome::Retry(_)));
    }

    #[test]
    fn parses_target_header_with_name() {
        // Fixture: traceroute (Butskoy 2.1.6) header with a resolved target.
        let info = parse_target_line(
            "traceroute to dns9.quad9.net (9.9.9.9), 30 hops max, 60 byte packets",
        )
        .unwrap();
        assert_eq!(info.addr, "9.9.9.9");
        assert_eq!(info.name.as_deref(), Some("dns9.quad9.net"));
    }

    #[test]
    fn parses_target_header_without_name() {
        // With -n (or a failed reverse lookup) traceroute prints no parens;
        // when the reverse name equals the address it is kept as printed and
        // the caller drops the redundant name.
        let info = parse_target_line("traceroute to 9.9.9.9 (9.9.9.9), 30 hops max").unwrap();
        assert_eq!(info.addr, "9.9.9.9");
        assert_eq!(info.name.as_deref(), Some("9.9.9.9"));
        let info = parse_target_line("traceroute to 9.9.9.9, 30 hops max").unwrap();
        assert_eq!(info.addr, "9.9.9.9");
        assert_eq!(info.name, None);
    }

    #[test]
    fn non_header_lines_are_not_targets() {
        assert_eq!(parse_target_line(" 1  127.0.0.1  0.592 ms"), None);
        assert_eq!(parse_target_line(""), None);
    }
}
