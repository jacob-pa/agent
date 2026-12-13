use crate::tools::mac::Mac;

const HEADER_BYTES: usize = 24;
const BEACON_FIXED_FIELDS_BYTES: usize = 12;
const SSID_ELEMENT: u8 = 0;
const MANAGEMENT: u8 = 0;
const DATA: u8 = 2;
const PROBE_REQUEST: u8 = 4;
const PROBE_RESPONSE: u8 = 5;
const BEACON: u8 = 8;
const TO_DS: u8 = 0x01;
const FROM_DS: u8 = 0x02;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Probing,
    Station,
    AccessPoint,
}

#[derive(Debug, PartialEq)]
pub struct Sighting<'a> {
    pub transmitter: Mac,
    pub role: Role,
    pub network: Option<Mac>,
    pub ssid: Option<&'a [u8]>,
}

pub fn sighting(frame: &[u8]) -> Option<Sighting<'_>> {
    let header = frame.get(..HEADER_BYTES)?;
    let kind = (header[0] >> 2) & 0x03;
    let subtype = header[0] >> 4;
    let addresses = [address(header, 4), address(header, 10), address(header, 16)];
    match kind {
        MANAGEMENT => management(frame, subtype, addresses),
        DATA => data(header[1], addresses),
        _ => None,
    }
}

fn management(
    frame: &[u8],
    subtype: u8,
    [_, transmitter, bssid]: [Mac; 3],
) -> Option<Sighting<'_>> {
    let (role, network, ssid) = match subtype {
        PROBE_REQUEST => (Role::Probing, None, None),
        BEACON | PROBE_RESPONSE => (Role::AccessPoint, Some(bssid), beacon_ssid(frame)),
        _ if transmitter == bssid => (Role::AccessPoint, Some(bssid), None),
        _ => (Role::Station, Some(bssid), None),
    };
    Some(Sighting {
        transmitter,
        role,
        network,
        ssid,
    })
}

fn data(flags: u8, [receiver, transmitter, _]: [Mac; 3]) -> Option<Sighting<'static>> {
    let (role, network) = match flags & (TO_DS | FROM_DS) {
        TO_DS => (Role::Station, receiver),
        FROM_DS => (Role::AccessPoint, transmitter),
        _ => return None,
    };
    Some(Sighting {
        transmitter,
        role,
        network: Some(network),
        ssid: None,
    })
}

fn address(header: &[u8], start: usize) -> Mac {
    let mut mac = [0; 6];
    mac.copy_from_slice(&header[start..start + 6]);
    mac
}

fn beacon_ssid(frame: &[u8]) -> Option<&[u8]> {
    let mut elements = frame.get(HEADER_BYTES + BEACON_FIXED_FIELDS_BYTES..)?;
    while let [id, length, rest @ ..] = elements {
        let value = rest.get(..usize::from(*length))?;
        if *id == SSID_ELEMENT {
            return Some(value).filter(|ssid| !is_hidden(ssid));
        }
        elements = &rest[value.len()..];
    }
    None
}

fn is_hidden(ssid: &[u8]) -> bool {
    ssid.iter().all(|&byte| byte == 0)
}

#[cfg(test)]
pub mod tests {
    use alloc::vec::Vec;

    use super::*;

    pub const AP: Mac = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55];
    pub const PHONE: Mac = [0xda, 0xa1, 0x19, 0x00, 0x00, 0x01];
    pub const OTHER: Mac = [0x00, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e];
    pub const BROADCAST: Mac = [0xff; 6];

    pub fn header(kind: u8, subtype: u8, flags: u8, addresses: [Mac; 3]) -> Vec<u8> {
        let mut frame = alloc::vec![(subtype << 4) | (kind << 2), flags, 0, 0];
        addresses
            .iter()
            .for_each(|mac| frame.extend_from_slice(mac));
        frame.extend_from_slice(&[0, 0]);
        frame
    }

    pub fn beacon(bssid: Mac, elements: &[u8]) -> Vec<u8> {
        let mut frame = header(MANAGEMENT, BEACON, 0, [BROADCAST, bssid, bssid]);
        frame.extend_from_slice(&[0; BEACON_FIXED_FIELDS_BYTES]);
        frame.extend_from_slice(elements);
        frame
    }

    pub fn station_data(station: Mac, bssid: Mac) -> Vec<u8> {
        header(DATA, 0, TO_DS, [bssid, station, OTHER])
    }

    pub fn probe_request(station: Mac) -> Vec<u8> {
        header(
            MANAGEMENT,
            PROBE_REQUEST,
            0,
            [BROADCAST, station, BROADCAST],
        )
    }

    fn sighting_of(frame: &[u8]) -> Sighting<'_> {
        sighting(frame).unwrap()
    }

    #[test]
    fn a_beacon_names_its_access_point_and_network() {
        let frame = beacon(AP, &[0, 4, b'H', b'o', b'm', b'e', 1, 1, 0x82]);
        assert_eq!(
            sighting_of(&frame),
            Sighting {
                transmitter: AP,
                role: Role::AccessPoint,
                network: Some(AP),
                ssid: Some(b"Home"),
            }
        );
    }

    #[test]
    fn the_ssid_element_may_follow_others() {
        let frame = beacon(AP, &[1, 2, 0x82, 0x84, 0, 3, b'L', b'a', b'b']);
        assert_eq!(sighting_of(&frame).ssid, Some(&b"Lab"[..]));
    }

    #[test]
    fn a_hidden_ssid_is_none() {
        assert_eq!(sighting_of(&beacon(AP, &[0, 0])).ssid, None);
        assert_eq!(sighting_of(&beacon(AP, &[0, 3, 0, 0, 0])).ssid, None);
    }

    #[test]
    fn a_beacon_with_no_ssid_element_has_no_ssid() {
        let frame = beacon(AP, &[1, 2, 0x82, 0x84, 3, 1, 6]);
        assert_eq!(sighting_of(&frame).ssid, None);
    }

    #[test]
    fn a_truncated_ssid_element_is_none() {
        let frame = beacon(AP, &[0, 9, b'H', b'o']);
        assert_eq!(sighting_of(&frame).ssid, None);
    }

    #[test]
    fn a_beacon_without_elements_has_no_ssid() {
        let mut frame = beacon(AP, &[]);
        frame.truncate(HEADER_BYTES + 4);
        assert_eq!(sighting_of(&frame).ssid, None);
    }

    #[test]
    fn a_probe_response_is_from_an_access_point() {
        let frame = header(MANAGEMENT, PROBE_RESPONSE, 0, [PHONE, AP, AP]);
        assert_eq!(sighting_of(&frame).role, Role::AccessPoint);
    }

    #[test]
    fn a_probe_request_is_a_probing_station_on_no_network() {
        let frame = probe_request(PHONE);
        let sighting = sighting_of(&frame);
        assert_eq!(
            (sighting.transmitter, sighting.role),
            (PHONE, Role::Probing)
        );
        assert_eq!(sighting.network, None);
    }

    #[test]
    fn other_management_from_a_station_is_on_the_bssid_network() {
        let frame = header(MANAGEMENT, 0, 0, [AP, PHONE, AP]);
        let sighting = sighting_of(&frame);
        assert_eq!((sighting.role, sighting.network), (Role::Station, Some(AP)));
    }

    #[test]
    fn other_management_from_the_bssid_is_its_access_point() {
        let frame = header(MANAGEMENT, 11, 0, [PHONE, AP, AP]);
        assert_eq!(sighting_of(&frame).role, Role::AccessPoint);
    }

    #[test]
    fn data_to_the_distribution_system_is_from_a_station() {
        let frame = station_data(PHONE, AP);
        let sighting = sighting_of(&frame);
        assert_eq!(sighting.transmitter, PHONE);
        assert_eq!((sighting.role, sighting.network), (Role::Station, Some(AP)));
    }

    #[test]
    fn data_from_the_distribution_system_is_from_the_access_point() {
        let frame = header(DATA, 0, FROM_DS, [PHONE, AP, OTHER]);
        let sighting = sighting_of(&frame);
        assert_eq!(sighting.transmitter, AP);
        assert_eq!(
            (sighting.role, sighting.network),
            (Role::AccessPoint, Some(AP))
        );
    }

    #[test]
    fn protected_and_retried_data_is_still_read() {
        let frame = header(DATA, 8, TO_DS | 0x40 | 0x08, [AP, PHONE, OTHER]);
        assert_eq!(sighting_of(&frame).transmitter, PHONE);
    }

    #[test]
    fn direct_and_mesh_data_are_ignored() {
        assert_eq!(sighting(&header(DATA, 0, 0, [PHONE, OTHER, AP])), None);
        let mesh = header(DATA, 0, TO_DS | FROM_DS, [PHONE, OTHER, AP]);
        assert_eq!(sighting(&mesh), None);
    }

    #[test]
    fn control_frames_are_ignored() {
        assert_eq!(sighting(&header(1, 13, 0, [PHONE, AP, AP])), None);
    }

    #[test]
    fn short_frames_are_ignored() {
        let frame = station_data(PHONE, AP);
        assert_eq!(sighting(&frame[..HEADER_BYTES - 1]), None);
        assert_eq!(sighting(&[]), None);
    }
}
