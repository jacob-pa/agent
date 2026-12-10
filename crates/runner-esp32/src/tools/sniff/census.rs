use crate::tools::mac::{Mac, is_group};

use super::frame::{Role, Sighting, sighting};

pub const MAX_RADIOS: usize = 64;
pub const MAX_NETWORKS: usize = 16;
const MAX_SSID_BYTES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Radio {
    pub mac: Mac,
    pub role: Role,
    pub network: Option<Mac>,
    pub frames: u32,
    signal_total: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Network {
    bssid: Mac,
    ssid: [u8; MAX_SSID_BYTES],
    ssid_length: usize,
}

#[derive(Clone, Debug)]
pub struct Census {
    radios: [Option<Radio>; MAX_RADIOS],
    networks: [Option<Network>; MAX_NETWORKS],
    pub unrecorded_frames: u32,
}

impl Census {
    pub const fn new() -> Self {
        Self {
            radios: [None; MAX_RADIOS],
            networks: [None; MAX_NETWORKS],
            unrecorded_frames: 0,
        }
    }

    pub fn record(&mut self, frame: &[u8], signal_dbm: i8) {
        let Some(sighting) = sighting(frame).filter(|sighting| !is_group(&sighting.transmitter))
        else {
            return;
        };
        self.note_network_name(&sighting);
        self.note_radio(&sighting, signal_dbm);
    }

    pub fn radios(&self) -> impl Iterator<Item = &Radio> {
        self.radios.iter().flatten()
    }

    pub fn network_name(&self, bssid: &Mac) -> Option<&[u8]> {
        self.networks
            .iter()
            .flatten()
            .find(|network| network.bssid == *bssid)
            .map(|network| &network.ssid[..network.ssid_length])
    }

    fn note_radio(&mut self, sighting: &Sighting<'_>, signal_dbm: i8) {
        match self.radio_slot(&sighting.transmitter) {
            Some(slot) => {
                let radio = slot.get_or_insert(Radio::new(sighting.transmitter));
                radio.update(sighting, signal_dbm);
            }
            None => self.unrecorded_frames = self.unrecorded_frames.saturating_add(1),
        }
    }

    fn radio_slot(&mut self, mac: &Mac) -> Option<&mut Option<Radio>> {
        let index = self
            .radios
            .iter()
            .position(|slot| slot.is_some_and(|radio| radio.mac == *mac))
            .or_else(|| self.radios.iter().position(Option::is_none))?;
        Some(&mut self.radios[index])
    }

    fn note_network_name(&mut self, sighting: &Sighting<'_>) {
        let (Some(bssid), Some(ssid)) = (sighting.network, sighting.ssid) else {
            return;
        };
        let known = |slot: &Option<Network>| slot.is_some_and(|network| network.bssid == bssid);
        if self.networks.iter().any(known) {
            return;
        }
        if let Some(slot) = self.networks.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(Network::new(bssid, ssid));
        }
    }
}

impl Default for Census {
    fn default() -> Self {
        Self::new()
    }
}

impl Radio {
    fn new(mac: Mac) -> Self {
        Self {
            mac,
            role: Role::Probing,
            network: None,
            frames: 0,
            signal_total: 0,
        }
    }

    pub fn average_signal_dbm(&self) -> i64 {
        self.signal_total / i64::from(self.frames.max(1))
    }

    fn update(&mut self, sighting: &Sighting<'_>, signal_dbm: i8) {
        self.frames = self.frames.saturating_add(1);
        self.signal_total += i64::from(signal_dbm);
        self.role = self.role.max(sighting.role);
        self.network = sighting.network.or(self.network);
    }
}

impl Network {
    fn new(bssid: Mac, ssid: &[u8]) -> Self {
        let ssid_length = ssid.len().min(MAX_SSID_BYTES);
        let mut stored = [0; MAX_SSID_BYTES];
        stored[..ssid_length].copy_from_slice(&ssid[..ssid_length]);
        Self {
            bssid,
            ssid: stored,
            ssid_length,
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::super::frame::tests::{
        AP, BROADCAST, OTHER, PHONE, beacon, header, probe_request, station_data,
    };
    use super::*;

    fn census_of(frames: &[(Vec<u8>, i8)]) -> Census {
        let mut census = Census::new();
        frames
            .iter()
            .for_each(|(frame, signal)| census.record(frame, *signal));
        census
    }

    fn radio(census: &Census, mac: Mac) -> Radio {
        *census.radios().find(|radio| radio.mac == mac).unwrap()
    }

    fn numbered(n: usize) -> Mac {
        [0x00, 0x1a, 0x2b, 0, (n >> 8) as u8, n as u8]
    }

    #[test]
    fn starts_empty() {
        let census = Census::default();
        assert_eq!(census.radios().count(), 0);
        assert_eq!(census.unrecorded_frames, 0);
    }

    #[test]
    fn counts_frames_and_averages_signal_per_radio() {
        let frame = station_data(PHONE, AP);
        let census = census_of(&[(frame.clone(), -40), (frame, -60)]);
        let phone = radio(&census, PHONE);
        assert_eq!((phone.frames, phone.average_signal_dbm()), (2, -50));
        assert_eq!((phone.role, phone.network), (Role::Station, Some(AP)));
    }

    #[test]
    fn keeps_radios_apart() {
        let census = census_of(&[
            (station_data(PHONE, AP), -40),
            (station_data(OTHER, AP), -70),
        ]);
        assert_eq!(census.radios().count(), 2);
        assert_eq!(radio(&census, OTHER).average_signal_dbm(), -70);
    }

    #[test]
    fn a_station_that_also_probes_stays_on_its_network() {
        let census = census_of(&[(station_data(PHONE, AP), -50), (probe_request(PHONE), -50)]);
        let phone = radio(&census, PHONE);
        assert_eq!((phone.role, phone.network), (Role::Station, Some(AP)));
    }

    #[test]
    fn a_radio_that_beacons_is_an_access_point() {
        let census = census_of(&[(beacon(AP, &[0, 1, b'X']), -30)]);
        assert_eq!(radio(&census, AP).role, Role::AccessPoint);
    }

    #[test]
    fn remembers_the_first_name_of_each_network() {
        let census = census_of(&[
            (beacon(AP, &[0, 4, b'H', b'o', b'm', b'e']), -30),
            (beacon(AP, &[0, 3, b'N', b'e', b'w']), -30),
        ]);
        assert_eq!(census.network_name(&AP), Some(&b"Home"[..]));
        assert_eq!(census.network_name(&OTHER), None);
    }

    #[test]
    fn long_ssids_are_cut_to_thirty_two_bytes() {
        let mut elements = alloc::vec![0, 40];
        elements.extend_from_slice(&[b'a'; 40]);
        let census = census_of(&[(beacon(AP, &elements), -30)]);
        assert_eq!(census.network_name(&AP).unwrap().len(), 32);
    }

    #[test]
    fn stops_naming_networks_when_full() {
        let frames: Vec<_> = (0..MAX_NETWORKS + 1)
            .map(|n| (beacon(numbered(n), &[0, 1, b'N']), -30))
            .collect();
        let census = census_of(&frames);
        assert!(census.network_name(&numbered(MAX_NETWORKS - 1)).is_some());
        assert!(census.network_name(&numbered(MAX_NETWORKS)).is_none());
    }

    #[test]
    fn counts_frames_from_radios_it_had_no_room_for() {
        let frames: Vec<_> = (0..MAX_RADIOS + 2)
            .map(|n| (station_data(numbered(n), AP), -50))
            .collect();
        let census = census_of(&frames);
        assert_eq!(census.radios().count(), MAX_RADIOS);
        assert_eq!(census.unrecorded_frames, 2);
    }

    #[test]
    fn a_known_radio_is_still_counted_when_full() {
        let mut frames: Vec<_> = (0..MAX_RADIOS)
            .map(|n| (station_data(numbered(n), AP), -50))
            .collect();
        frames.push((station_data(numbered(0), AP), -50));
        let census = census_of(&frames);
        assert_eq!(radio(&census, numbered(0)).frames, 2);
        assert_eq!(census.unrecorded_frames, 0);
    }

    #[test]
    fn group_transmitters_and_unreadable_frames_are_ignored() {
        let census = census_of(&[
            (header(2, 0, 1, [AP, BROADCAST, OTHER]), -50),
            (alloc::vec![0; 10], -50),
        ]);
        assert_eq!(census.radios().count(), 0);
        assert_eq!(census.unrecorded_frames, 0);
    }
}
