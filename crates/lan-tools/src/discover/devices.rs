use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::dns::{Data, Name, Record};
use super::mdns::is_service_type_listing;
use super::ssdp::Reply;

pub const MAX_DEVICES: usize = 32;
pub const MAX_ENTRIES: usize = 8;
const MAX_ENTRY_CHARS: usize = 96;
const DESCRIPTIVE_TXT_KEYS: [&str; 12] = [
    "md",
    "fn",
    "model",
    "ty",
    "product",
    "mfg",
    "manufacturer",
    "usb_mfg",
    "usb_mdl",
    "am",
    "rpmd",
    "vendor",
];
const UPNP_DEVICE_MARK: &str = ":device:";

#[derive(Clone, Copy)]
enum Field {
    Names,
    Services,
    Details,
}

#[derive(Default)]
struct Device {
    names: BTreeSet<String>,
    services: BTreeSet<String>,
    details: BTreeSet<String>,
}

#[derive(Default)]
pub struct Devices {
    by_address: BTreeMap<[u8; 4], Device>,
}

impl Devices {
    pub fn add_mdns(&mut self, source: [u8; 4], records: &[Record]) {
        for record in records {
            self.add_record(source, record);
        }
    }

    pub fn add_ssdp(&mut self, source: [u8; 4], reply: &Reply) {
        if let Some(server) = &reply.server {
            self.note(source, Field::Details, format!("server: {server}"));
        }
        if let Some(location) = &reply.location {
            self.note(
                source,
                Field::Details,
                format!("UPnP description: {location}"),
            );
        }
        if let Some(device_type) = reply.search_target.as_deref().and_then(upnp_device_type) {
            self.note(source, Field::Services, format!("UPnP {device_type}"));
        }
    }

    pub fn report(&self) -> String {
        if self.by_address.is_empty() {
            return "No device answered mDNS or SSDP.".into();
        }
        let devices = self
            .by_address
            .iter()
            .map(|(address, device)| device.describe(address));
        let found = self.by_address.len();
        let heading = if found == 1 {
            "Found 1 device:".into()
        } else {
            format!("Found {found} devices:")
        };
        format!("{heading}\n{}", devices.collect::<Vec<_>>().join("\n"))
    }

    fn add_record(&mut self, source: [u8; 4], record: &Record) {
        match &record.data {
            Data::A(address) => self.note(*address, Field::Names, dotted(&record.name)),
            Data::Srv(target) => self.note(source, Field::Names, dotted(target)),
            Data::Ptr(instance) if !is_service_type_listing(&record.name) => {
                self.note(source, Field::Services, service_label(instance));
            }
            Data::Txt(strings) => {
                for detail in strings.iter().filter(|string| is_descriptive(string)) {
                    self.note(source, Field::Details, detail.clone());
                }
            }
            _ => {}
        }
    }

    fn note(&mut self, address: [u8; 4], field: Field, entry: String) {
        if !self.by_address.contains_key(&address) && self.by_address.len() >= MAX_DEVICES {
            return;
        }
        let entries = self.by_address.entry(address).or_default().field(field);
        if entries.len() < MAX_ENTRIES {
            entries.insert(truncated(entry));
        }
    }
}

impl Device {
    fn field(&mut self, field: Field) -> &mut BTreeSet<String> {
        match field {
            Field::Names => &mut self.names,
            Field::Services => &mut self.services,
            Field::Details => &mut self.details,
        }
    }

    fn describe(&self, address: &[u8; 4]) -> String {
        let [a, b, c, d] = address;
        let mut lines = Vec::from([format!("{a}.{b}.{c}.{d}")]);
        lines.extend(listed("names", &self.names));
        lines.extend(listed("services", &self.services));
        lines.extend(listed("details", &self.details));
        lines.join("\n")
    }
}

fn listed(label: &str, entries: &BTreeSet<String>) -> Option<String> {
    let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
    (!entries.is_empty()).then(|| format!("  {label}: {}", entries.join("; ")))
}

fn dotted(name: &[String]) -> String {
    name.join(".")
}

fn service_label(instance: &Name) -> String {
    match instance.as_slice() {
        [name, service_type @ .., domain]
            if service_type.len() >= 2 && domain.eq_ignore_ascii_case("local") =>
        {
            format!("{name} ({})", service_type.join("."))
        }
        _ => dotted(instance),
    }
}

fn is_descriptive(txt: &str) -> bool {
    txt.split_once('=').is_some_and(|(key, value)| {
        !value.is_empty()
            && DESCRIPTIVE_TXT_KEYS
                .iter()
                .any(|known| key.eq_ignore_ascii_case(known))
    })
}

fn upnp_device_type(search_target: &str) -> Option<&str> {
    search_target
        .find(UPNP_DEVICE_MARK)
        .map(|at| &search_target[at + 1..])
}

fn truncated(mut entry: String) -> String {
    if let Some((cut, _)) = entry.char_indices().nth(MAX_ENTRY_CHARS) {
        entry.truncate(cut);
        entry.push('…');
    }
    entry
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::super::dns::tests::name;
    use super::*;

    const TV: [u8; 4] = [192, 168, 1, 20];
    const PRINTER: [u8; 4] = [192, 168, 1, 30];

    fn record(owner: &[&str], data: Data) -> Record {
        Record {
            name: name(owner),
            data,
        }
    }

    fn txt(strings: &[&str]) -> Record {
        record(
            &["x"],
            Data::Txt(strings.iter().map(|&string| string.into()).collect()),
        )
    }

    fn report_of(add: impl FnOnce(&mut Devices)) -> String {
        let mut devices = Devices::default();
        add(&mut devices);
        devices.report()
    }

    #[test]
    fn says_when_no_device_answered() {
        assert_eq!(
            Devices::default().report(),
            "No device answered mDNS or SSDP."
        );
    }

    #[test]
    fn describes_a_device_from_its_mdns_records() {
        let records = [
            record(&["tv", "local"], Data::A(TV)),
            record(
                &["_googlecast", "_tcp", "local"],
                Data::Ptr(name(&["Lounge", "_googlecast", "_tcp", "local"])),
            ),
            record(
                &["Lounge", "_googlecast", "_tcp", "local"],
                Data::Srv(name(&["tv-1", "local"])),
            ),
            txt(&["md=Chromecast", "id=abc123", "fn=Lounge"]),
        ];
        assert_eq!(
            report_of(|devices| devices.add_mdns(TV, &records)),
            "Found 1 device:\n192.168.1.20\n  names: tv-1.local; tv.local\n  \
            services: Lounge (_googlecast._tcp)\n  details: fn=Lounge; md=Chromecast"
        );
    }

    #[test]
    fn an_a_record_belongs_to_the_address_it_names() {
        let records = [record(&["printer", "local"], Data::A(PRINTER))];
        let output = report_of(|devices| devices.add_mdns(TV, &records));
        assert_eq!(
            output,
            "Found 1 device:\n192.168.1.30\n  names: printer.local"
        );
    }

    #[test]
    fn the_service_type_listing_is_not_a_service() {
        let listing = record(
            &["_services", "_dns-sd", "_udp", "local"],
            Data::Ptr(name(&["_ipp", "_tcp", "local"])),
        );
        assert_eq!(
            report_of(|devices| devices.add_mdns(TV, &[listing])),
            "No device answered mDNS or SSDP."
        );
    }

    #[test]
    fn an_instance_outside_local_is_shown_whole() {
        let records = [record(&["_x"], Data::Ptr(name(&["odd", "name"])))];
        let output = report_of(|devices| devices.add_mdns(TV, &records));
        assert!(output.ends_with("\n  services: odd.name"));
    }

    #[test]
    fn only_descriptive_txt_entries_are_kept() {
        let records = [txt(&["MD=Box", "ty=", "rpMd=Mac", "secret=1", "flag"])];
        let output = report_of(|devices| devices.add_mdns(TV, &records));
        assert!(output.ends_with("\n  details: MD=Box; rpMd=Mac"));
    }

    #[test]
    fn describes_a_device_from_its_ssdp_reply() {
        let reply = Reply {
            server: Some("Linux UPnP/1.0".into()),
            location: Some("http://192.168.1.20/d.xml".into()),
            search_target: Some("urn:schemas-upnp-org:device:MediaRenderer:1".into()),
        };
        assert_eq!(
            report_of(|devices| devices.add_ssdp(TV, &reply)),
            "Found 1 device:\n192.168.1.20\n  services: UPnP device:MediaRenderer:1\n  \
            details: UPnP description: http://192.168.1.20/d.xml; server: Linux UPnP/1.0"
        );
    }

    #[test]
    fn upnp_service_targets_are_not_listed() {
        let reply = Reply {
            search_target: Some("urn:schemas-upnp-org:service:AVTransport:1".into()),
            ..Reply::default()
        };
        assert_eq!(
            report_of(|devices| devices.add_ssdp(TV, &reply)),
            "No device answered mDNS or SSDP."
        );
    }

    #[test]
    fn merges_both_protocols_by_address_in_address_order() {
        let output = report_of(|devices| {
            devices.add_ssdp(
                PRINTER,
                &Reply {
                    server: Some("CUPS".into()),
                    ..Reply::default()
                },
            );
            devices.add_mdns(TV, &[record(&["tv", "local"], Data::A(TV))]);
            devices.add_ssdp(
                TV,
                &Reply {
                    server: Some("Cast".into()),
                    ..Reply::default()
                },
            );
        });
        assert_eq!(
            output,
            "Found 2 devices:\n192.168.1.20\n  names: tv.local\n  details: server: Cast\n\
            192.168.1.30\n  details: server: CUPS"
        );
    }

    #[test]
    fn keeps_at_most_eight_entries_a_field() {
        let strings: Vec<String> = (0..10).map(|n| format!("md=m{n}")).collect();
        let records = [record(&["x"], Data::Txt(strings))];
        let output = report_of(|devices| devices.add_mdns(TV, &records));
        assert_eq!(output.matches("md=").count(), MAX_ENTRIES);
    }

    #[test]
    fn keeps_at_most_thirty_two_devices() {
        let output = report_of(|devices| {
            for n in 0..40 {
                devices.add_mdns(TV, &[record(&["h"], Data::A([10, 0, 0, n]))]);
            }
        });
        assert!(output.starts_with("Found 32 devices:\n"));
        assert!(!output.contains("10.0.0.32"));
    }

    #[test]
    fn long_entries_are_cut() {
        let long = format!("md={}", "é".repeat(200));
        let output = report_of(|devices| devices.add_mdns(TV, &[txt(&[&long])]));
        let details = output.lines().last().unwrap();
        assert_eq!(
            details.chars().count(),
            "  details: ".len() + MAX_ENTRY_CHARS + 1
        );
        assert!(details.ends_with('…'));
    }

    #[test]
    fn repeated_entries_are_listed_once() {
        let records = vec![record(&["tv", "local"], Data::A(TV)); 3];
        let output = report_of(|devices| devices.add_mdns(TV, &records));
        assert_eq!(output.matches("tv.local").count(), 1);
    }
}
