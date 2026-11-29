//! Custom probe packets, built with etherparse: ICMP echo, UDP, and TCP-SYN
//! payloads wrapped in an IPv4 header with the caller's TTL. The traceroute
//! engine sends these over a raw socket (root / cap_net_raw) and parses the
//! ICMP responses by hand — the embedded original header carries the TTL
//! marker (UDP/TCP destination port, ICMP sequence) so replies match probes.

use std::net::Ipv4Addr;

use etherparse::PacketBuilder;

/// The probe packet kinds the builder supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeKind {
    Icmp,
    Udp,
    /// TCP with the SYN flag set.
    TcpSyn,
}

/// Multipath discovery method: how the flow identifier varies between probes
/// sent at the same ttl, exposing per-flow load-balanced paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Multipath {
    /// Paris: the UDP flow identifier (source port) varies.
    Paris,
    /// Dublin: the ICMP identifier varies.
    Dublin,
}

/// Source port used for our UDP probes / TCP probes; the destination port
/// encodes the TTL (`33434 + ttl`) so replies match probes.
pub const PROBE_SRC_PORT: u16 = 0x5047; // "PG"
/// Destination-port base for UDP/TCP traceroute probes.
pub const TRACE_PORT_BASE: u16 = 33434;
/// ICMP identifier for our echo probes.
pub const PROBE_ICMP_IDENT: u16 = 0x5047;

/// Build one probe packet: IPv4 header (with `ttl`) + the kind's payload.
/// `src_port` and `ident` carry the flow identifier (Paris varies the UDP
/// source port, Dublin the ICMP identifier). The IPv4 checksum is left zero
/// — Linux fills it on IP_HDRINCL raw sends.
pub fn build_probe(
    kind: ProbeKind,
    src: Ipv4Addr,
    dst: Ipv4Addr,
    ttl: u8,
    src_port: u16,
    ident: u16,
    dst_port: u16,
) -> Vec<u8> {
    let ip = PacketBuilder::ipv4(src.octets(), dst.octets(), ttl);
    let mut out = Vec::with_capacity(64);
    match kind {
        ProbeKind::Icmp => {
            ip.icmpv4_echo_request(ident, dst_port)
                .write(&mut out, &[])
                .expect("in-memory write");
        }
        ProbeKind::Udp => {
            ip.udp(src_port, dst_port)
                .write(&mut out, &[])
                .expect("in-memory write");
        }
        ProbeKind::TcpSyn => {
            ip.tcp(src_port, dst_port, 0, 1024)
                .syn()
                .write(&mut out, &[])
                .expect("in-memory write");
        }
    }
    out
}

/// What an ICMP response told us about one of our probes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IcmpMatch {
    /// The hop address (the ICMP sender).
    pub hop: Ipv4Addr,
    /// The TTL the original probe carried (decoded from the embedded
    /// destination port / sequence).
    pub ttl: u8,
    /// The ICMP reply kind: destination reached (echo reply or port
    /// unreachable at the target) or an intermediate hop.
    pub reached: bool,
}

/// Match a raw-socket receive (full IPv4 header + ICMP) against our probes.
/// Recognizes time-exceeded (type 11), destination-unreachable (type 3) and
/// echo replies (type 0). `our_addr` is the source address our probes carry,
/// used to recognize the embedded original packet as ours.
pub fn match_icmp_response(
    packet: &[u8],
    kind: ProbeKind,
    our_addr: Ipv4Addr,
    dst: Ipv4Addr,
) -> Option<IcmpMatch> {
    // A raw IPv4 socket delivers packets with the IP header included.
    if packet.len() < 24 || packet[0] >> 4 != 4 {
        return None;
    }
    let ihl = ((packet[0] & 0x0f) as usize) * 4;
    if packet.len() < ihl + 8 {
        return None;
    }
    let hop = Ipv4Addr::new(packet[12], packet[13], packet[14], packet[15]);
    let icmp = &packet[ihl..];
    let r#type = icmp[0];
    let code = icmp[1];
    // The embedded original datagram starts right after the 8-byte ICMP
    // header.
    let orig = &icmp[8..];
    if orig.len() < 24 || orig[12..16] != our_addr.octets() {
        return None;
    }
    match (kind, r#type) {
        // Echo reply for an ICMP probe: the target itself answered.
        (ProbeKind::Icmp, 0) => {
            let seq = u16::from_be_bytes([icmp[6], icmp[7]]);
            Some(IcmpMatch {
                hop: dst,
                ttl: seq as u8,
                reached: true,
            })
        }

        // Time-exceeded or unreachable: decode the ttl from the embedded
        // destination port / sequence.
        (ProbeKind::Udp, 3 | 11) | (ProbeKind::TcpSyn, 3 | 11) => {
            let dport = u16::from_be_bytes([orig[22], orig[23]]);
            let ttl = dport.checked_sub(TRACE_PORT_BASE).filter(|t| *t <= 30)? as u8;
            let reached = r#type == 3 && code == 3 && hop == dst;
            Some(IcmpMatch { hop, ttl, reached })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
    const DST: Ipv4Addr = Ipv4Addr::new(9, 9, 9, 9);

    // The built probe is checked at fixed byte offsets: the builder emits a
    // plain 20-byte IPv4 header (no options) followed by the transport.
    #[test]
    fn udp_probe_has_ip_udp_headers_and_ttl() {
        let pkt = build_probe(
            ProbeKind::Udp,
            SRC,
            DST,
            7,
            PROBE_SRC_PORT,
            PROBE_ICMP_IDENT,
            TRACE_PORT_BASE + 7,
        );
        assert_eq!(pkt[0] >> 4, 4, "IPv4 version");
        assert_eq!(pkt[8], 7, "ttl");
        assert_eq!(pkt[9], 17, "protocol = UDP");
        assert_eq!(&pkt[12..16], &SRC.octets());
        assert_eq!(&pkt[16..20], &DST.octets());
        assert_eq!(u16::from_be_bytes([pkt[20], pkt[21]]), PROBE_SRC_PORT);
        assert_eq!(u16::from_be_bytes([pkt[22], pkt[23]]), TRACE_PORT_BASE + 7);
    }

    #[test]
    fn tcp_probe_has_syn_flag() {
        let pkt = build_probe(
            ProbeKind::TcpSyn,
            SRC,
            DST,
            3,
            PROBE_SRC_PORT,
            PROBE_ICMP_IDENT,
            TRACE_PORT_BASE + 3,
        );
        assert_eq!(pkt[9], 6, "protocol = TCP");
        // TCP flags byte: ip hdr (20) + tcp src/dst/seq/ack (12) + doff (1).
        let flags = pkt[33];
        assert_ne!(flags & 0x02, 0, "SYN flag must be set");
        assert_eq!(flags & 0x10, 0, "a bare SYN carries no ACK");
        assert_eq!(u16::from_be_bytes([pkt[20], pkt[21]]), PROBE_SRC_PORT);
        assert_eq!(u16::from_be_bytes([pkt[22], pkt[23]]), TRACE_PORT_BASE + 3);
    }

    #[test]
    fn icmp_probe_is_an_echo_request() {
        let pkt = build_probe(
            ProbeKind::Icmp,
            SRC,
            DST,
            5,
            PROBE_SRC_PORT,
            PROBE_ICMP_IDENT,
            5,
        );
        assert_eq!(pkt[9], 1, "protocol = ICMP");
        assert_eq!(pkt[20], 8, "echo request type");
        assert_eq!(
            u16::from_be_bytes([pkt[24], pkt[25]]),
            PROBE_ICMP_IDENT,
            "identifier"
        );
        assert_eq!(u16::from_be_bytes([pkt[26], pkt[27]]), 5, "seq carries ttl");
        assert_eq!(pkt[8], 5, "ttl");
    }

    #[test]
    fn time_exceeded_matches_the_probe_ttl_and_hop() {
        // Build our UDP probe, then craft the full raw-socket receive a hop
        // would produce: IP header (source = the hop) + ICMP time-exceeded
        // embedding our original datagram (with the ttl-marked dst port).
        let ttl = 4u8;
        let probe = build_probe(
            ProbeKind::Udp,
            SRC,
            DST,
            ttl,
            PROBE_SRC_PORT,
            PROBE_ICMP_IDENT,
            TRACE_PORT_BASE + ttl as u16,
        );
        let hop = Ipv4Addr::new(192, 168, 1, 1);
        let mut reply = Vec::with_capacity(probe.len() + 8);
        etherparse::PacketBuilder::ipv4(hop.octets(), SRC.octets(), 64)
            .icmpv4(etherparse::Icmpv4Type::TimeExceeded(
                etherparse::icmpv4::TimeExceededCode::TtlExceededInTransit,
            ))
            .write(&mut reply, &probe)
            .unwrap();

        let m = match_icmp_response(&reply, ProbeKind::Udp, SRC, DST).unwrap();
        assert_eq!(m.hop, hop);
        assert_eq!(m.ttl, ttl);
        assert!(!m.reached);
    }
}
