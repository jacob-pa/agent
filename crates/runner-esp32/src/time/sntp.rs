//! SNTP (RFC 4330) packets: the request a client sends and the times a server's reply carries.

use alloc::format;
use alloc::string::String;

pub const PACKET_BYTES: usize = 48;
pub const PORT: u16 = 123;

const VERSION_4_CLIENT: u8 = 0b00_100_011;
const SERVER_MODE: u8 = 4;
const UNSYNCHRONIZED: u8 = 3;
const MAX_STRATUM: u8 = 15;
const NTP_SECONDS_AT_UNIX_EPOCH: u64 = 2_208_988_800;
const ERA_SECONDS: u64 = 1 << 32;
const MICROS: u64 = 1_000_000;

pub type Origin = [u8; 8];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ServerTimes {
    pub received_micros: u64,
    pub sent_micros: u64,
}

pub fn request(origin: Origin) -> [u8; PACKET_BYTES] {
    let mut packet = [0; PACKET_BYTES];
    packet[0] = VERSION_4_CLIENT;
    packet[40..].copy_from_slice(&origin);
    packet
}

pub fn parse_reply(reply: &[u8], origin: Origin) -> Result<ServerTimes, String> {
    let reply: &[u8; PACKET_BYTES] = reply
        .get(..PACKET_BYTES)
        .and_then(|packet| packet.try_into().ok())
        .ok_or_else(|| format!("the reply is {} bytes, too short for SNTP", reply.len()))?;
    check_server(reply)?;
    if field(reply, 24) != origin {
        return Err("the reply does not answer this device's request".into());
    }
    let sent = timestamp(field(reply, 40)).ok_or("the reply carries no time")?;
    let received = timestamp(field(reply, 32)).unwrap_or(sent);
    Ok(ServerTimes {
        received_micros: received,
        sent_micros: sent,
    })
}

// The offset of RFC 4330, with the device's uptime standing in for its clock: what it gives is
// the Unix time at which the device started.
pub fn unix_micros_at_start(
    sent_at_uptime: u64,
    server: ServerTimes,
    received_at_uptime: u64,
) -> Result<u64, String> {
    let outward = i128::from(server.received_micros) - i128::from(sent_at_uptime);
    let back = i128::from(server.sent_micros) - i128::from(received_at_uptime);
    u64::try_from((outward + back) / 2)
        .map_err(|_| "the server's time is before this device started".into())
}

fn check_server(reply: &[u8; PACKET_BYTES]) -> Result<(), String> {
    let (leap, mode, stratum) = (reply[0] >> 6, reply[0] & 0b111, reply[1]);
    if mode != SERVER_MODE {
        return Err(format!("the reply is not from a server (mode {mode})"));
    }
    if stratum == 0 {
        let code = String::from_utf8_lossy(&reply[12..16]);
        return Err(format!("the server turned the request away ({code})"));
    }
    if leap == UNSYNCHRONIZED || stratum > MAX_STRATUM {
        return Err("the server's own clock is not synchronized".into());
    }
    Ok(())
}

fn field(reply: &[u8; PACKET_BYTES], at: usize) -> [u8; 8] {
    core::array::from_fn(|index| reply[at + index])
}

// Era 0 of NTP ends in 2036; a time that would fall before 1970 belongs to era 1.
fn timestamp(field: [u8; 8]) -> Option<u64> {
    let whole = u64::from_be_bytes(field);
    if whole == 0 {
        return None;
    }
    let (seconds, fraction) = (whole >> 32, whole & 0xffff_ffff);
    let seconds = if seconds < NTP_SECONDS_AT_UNIX_EPOCH {
        seconds + ERA_SECONDS
    } else {
        seconds
    };
    let unix_seconds = seconds - NTP_SECONDS_AT_UNIX_EPOCH;
    Some(unix_seconds * MICROS + ((fraction * MICROS) >> 32))
}

#[cfg(test)]
pub mod tests {
    use alloc::vec::Vec;

    use super::*;

    pub const ORIGIN: Origin = [1, 2, 3, 4, 5, 6, 7, 8];
    pub const UNIX_SECONDS: u64 = 1_796_972_400;

    pub fn ntp(unix_seconds: u64, half_second: bool) -> [u8; 8] {
        let seconds = (unix_seconds + NTP_SECONDS_AT_UNIX_EPOCH) as u32;
        let fraction: u32 = if half_second { 1 << 31 } else { 0 };
        let mut field = [0; 8];
        field[..4].copy_from_slice(&seconds.to_be_bytes());
        field[4..].copy_from_slice(&fraction.to_be_bytes());
        field
    }

    pub fn reply(origin: Origin, received: [u8; 8], sent: [u8; 8]) -> Vec<u8> {
        let mut packet = [0; PACKET_BYTES];
        packet[0] = 0b00_100_100;
        packet[1] = 2;
        packet[24..32].copy_from_slice(&origin);
        packet[32..40].copy_from_slice(&received);
        packet[40..48].copy_from_slice(&sent);
        packet.to_vec()
    }

    fn good_reply() -> Vec<u8> {
        reply(
            ORIGIN,
            ntp(UNIX_SECONDS, false),
            ntp(UNIX_SECONDS + 1, true),
        )
    }

    fn with_header(leap_and_mode: u8, stratum: u8) -> Vec<u8> {
        let mut packet = good_reply();
        packet[0] = leap_and_mode;
        packet[1] = stratum;
        packet
    }

    fn refusal(packet: &[u8]) -> String {
        parse_reply(packet, ORIGIN).unwrap_err()
    }

    #[test]
    fn a_request_is_a_version_4_client_packet_carrying_its_origin() {
        let packet = request(ORIGIN);
        assert_eq!(packet[0], 0x23);
        assert_eq!(packet[40..], ORIGIN);
        assert!(packet[1..40].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn a_reply_gives_when_the_server_received_and_sent_in_unix_micros() {
        assert_eq!(
            parse_reply(&good_reply(), ORIGIN),
            Ok(ServerTimes {
                received_micros: UNIX_SECONDS * MICROS,
                sent_micros: (UNIX_SECONDS + 1) * MICROS + 500_000,
            })
        );
    }

    #[test]
    fn bytes_past_the_packet_are_ignored() {
        let mut packet = good_reply();
        packet.extend([0xff; 4]);
        assert!(parse_reply(&packet, ORIGIN).is_ok());
    }

    #[test]
    fn a_short_reply_is_refused() {
        assert_eq!(
            refusal(&[0; 47]),
            "the reply is 47 bytes, too short for SNTP"
        );
    }

    #[test]
    fn a_reply_not_from_a_server_is_refused() {
        assert_eq!(
            refusal(&with_header(0b00_100_011, 2)),
            "the reply is not from a server (mode 3)"
        );
    }

    #[test]
    fn a_kiss_of_death_is_refused_with_its_code() {
        let mut packet = with_header(0b11_100_100, 0);
        packet[12..16].copy_from_slice(b"RATE");
        assert_eq!(
            refusal(&packet),
            "the server turned the request away (RATE)"
        );
    }

    #[test]
    fn a_server_that_is_not_synchronized_is_refused() {
        for (header, stratum) in [(0b11_100_100, 2), (0b00_100_100, 16)] {
            assert_eq!(
                refusal(&with_header(header, stratum)),
                "the server's own clock is not synchronized"
            );
        }
    }

    #[test]
    fn a_reply_to_another_request_is_refused() {
        let packet = reply([9; 8], ntp(UNIX_SECONDS, false), ntp(UNIX_SECONDS, false));
        assert_eq!(
            refusal(&packet),
            "the reply does not answer this device's request"
        );
    }

    #[test]
    fn a_reply_without_a_sent_time_is_refused() {
        let packet = reply(ORIGIN, ntp(UNIX_SECONDS, false), [0; 8]);
        assert_eq!(refusal(&packet), "the reply carries no time");
    }

    #[test]
    fn a_missing_received_time_is_taken_as_the_sent_time() {
        let times = parse_reply(&reply(ORIGIN, [0; 8], ntp(UNIX_SECONDS, false)), ORIGIN);
        assert_eq!(times.unwrap().received_micros, UNIX_SECONDS * MICROS);
    }

    #[test]
    fn a_time_after_2036_is_read_in_the_next_era() {
        let mut field = [0; 8];
        field[3] = 1;
        assert_eq!(
            timestamp(field),
            Some((ERA_SECONDS + 1 - 2_208_988_800) * MICROS)
        );
    }

    #[test]
    fn the_start_time_splits_the_round_trip_evenly() {
        let server = ServerTimes {
            received_micros: 1_000_500,
            sent_micros: 1_000_600,
        };
        assert_eq!(unix_micros_at_start(100, server, 300), Ok(1_000_350));
    }

    #[test]
    fn a_server_time_before_the_device_started_is_refused() {
        let server = ServerTimes {
            received_micros: 0,
            sent_micros: 0,
        };
        assert_eq!(
            unix_micros_at_start(100, server, 300),
            Err("the server's time is before this device started".into())
        );
    }
}
