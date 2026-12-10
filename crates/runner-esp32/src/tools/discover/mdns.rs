use alloc::vec::Vec;

use simple_dns::TYPE;

use super::dns::{Data, MAX_QUESTIONS, Name, Record, query, same_name};

pub const GROUP: [u8; 4] = [224, 0, 0, 251];
pub const PORT: u16 = 5353;
const SERVICE_TYPES: [&str; 4] = ["_services", "_dns-sd", "_udp", "local"];

pub fn service_types_query() -> anyhow::Result<Vec<u8>> {
    let name = SERVICE_TYPES.iter().map(|&label| label.into()).collect();
    query(&[name], TYPE::PTR)
}

pub fn instances_query(service_types: &[Name]) -> anyhow::Result<Vec<u8>> {
    query(service_types, TYPE::PTR)
}

pub fn is_service_type_listing(owner: &[alloc::string::String]) -> bool {
    same_name(owner, &SERVICE_TYPES)
}

pub fn service_types<'a>(records: impl IntoIterator<Item = &'a Record>) -> Vec<Name> {
    let mut types: Vec<Name> = Vec::new();
    for service_type in records.into_iter().filter_map(listed_service_type) {
        if !types.contains(service_type) && types.len() < MAX_QUESTIONS {
            types.push(service_type.clone());
        }
    }
    types
}

fn listed_service_type(record: &Record) -> Option<&Name> {
    match &record.data {
        Data::Ptr(service_type) if is_service_type_listing(&record.name) => Some(service_type),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::super::dns::tests::name;
    use super::*;

    fn listing(service_type: &[&str]) -> Record {
        Record {
            name: name(&SERVICE_TYPES),
            data: Data::Ptr(name(service_type)),
        }
    }

    #[test]
    fn asks_for_the_service_type_listing() {
        let packet = service_types_query().unwrap();
        assert_eq!(&packet[4..6], [0, 1]);
        assert!(packet.ends_with(b"\x09_services\x07_dns-sd\x04_udp\x05local\x00\x00\x0c\x00\x01"));
    }

    #[test]
    fn asks_for_instances_of_each_type() {
        let types = vec![
            name(&["_ipp", "_tcp", "local"]),
            name(&["_http", "_tcp", "local"]),
        ];
        assert_eq!(
            instances_query(&types).unwrap(),
            query(&types, TYPE::PTR).unwrap()
        );
    }

    #[test]
    fn collects_listed_service_types_once_each() {
        let records = [
            listing(&["_ipp", "_tcp", "local"]),
            listing(&["_ipp", "_tcp", "local"]),
            listing(&["_googlecast", "_tcp", "local"]),
        ];
        assert_eq!(
            service_types(&records),
            [
                name(&["_ipp", "_tcp", "local"]),
                name(&["_googlecast", "_tcp", "local"])
            ]
        );
    }

    #[test]
    fn ignores_other_records() {
        let records = [
            Record {
                name: name(&["_ipp", "_tcp", "local"]),
                data: Data::Ptr(name(&["P", "_ipp"])),
            },
            Record {
                name: name(&SERVICE_TYPES),
                data: Data::A([1, 2, 3, 4]),
            },
        ];
        assert!(service_types(&records).is_empty());
    }

    #[test]
    fn keeps_at_most_as_many_types_as_one_query_can_ask() {
        let records: Vec<Record> = (0..20)
            .map(|n| listing(&[&alloc::format!("_s{n}"), "_tcp", "local"]))
            .collect();
        assert_eq!(service_types(&records).len(), MAX_QUESTIONS);
    }
}
