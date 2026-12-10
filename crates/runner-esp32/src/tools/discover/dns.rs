use alloc::string::String;
use alloc::vec::Vec;

use anyhow::anyhow;
use simple_dns::rdata::{RData, TXT};
use simple_dns::{CLASS, Label, Packet, PacketFlag, Question, ResourceRecord, TYPE};

pub type Name = Vec<String>;

const MAX_LABEL_BYTES: usize = 63;
pub const MAX_QUESTIONS: usize = 16;

#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    A([u8; 4]),
    Ptr(Name),
    Srv(Name),
    Txt(Vec<String>),
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub name: Name,
    pub data: Data,
}

pub fn query(names: &[Name], record_type: TYPE) -> anyhow::Result<Vec<u8>> {
    let mut packet = Packet::new_query(0);
    for name in names.iter().take(MAX_QUESTIONS) {
        packet.questions.push(question(name, record_type));
    }
    packet
        .build_bytes_vec()
        .map_err(|error| anyhow!("building a DNS query: {error}"))
}

pub fn records(packet: &[u8]) -> anyhow::Result<Vec<Record>> {
    let packet =
        Packet::parse(packet).map_err(|error| anyhow!("unreadable DNS message: {error}"))?;
    if !packet.has_flags(PacketFlag::RESPONSE) {
        return Ok(Vec::new());
    }
    let sections = [
        &packet.answers,
        &packet.name_servers,
        &packet.additional_records,
    ];
    Ok(sections.into_iter().flatten().map(record).collect())
}

pub fn same_name(left: &[String], right: &[&str]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
}

fn question(name: &[String], record_type: TYPE) -> Question<'_> {
    let labels: Vec<Label<'_>> = name
        .iter()
        .filter(|label| !label.is_empty())
        .map(|label| Label::new_unchecked(&label.as_bytes()[..label.len().min(MAX_LABEL_BYTES)]))
        .collect();
    Question::new(
        simple_dns::Name::new_with_labels(&labels),
        record_type.into(),
        CLASS::IN.into(),
        false,
    )
}

fn record(record: &ResourceRecord<'_>) -> Record {
    Record {
        name: labels(&record.name),
        data: data(&record.rdata),
    }
}

fn data(rdata: &RData<'_>) -> Data {
    match rdata {
        RData::A(a) => Data::A(a.address.to_be_bytes()),
        RData::PTR(ptr) => Data::Ptr(labels(&ptr.0)),
        RData::SRV(srv) => Data::Srv(labels(&srv.target)),
        RData::TXT(txt) => Data::Txt(txt_strings(txt)),
        _ => Data::Other,
    }
}

fn labels(name: &simple_dns::Name<'_>) -> Name {
    name.get_labels()
        .iter()
        .map(|label| String::from_utf8_lossy(label.as_ref()).into_owned())
        .collect()
}

fn txt_strings(txt: &TXT<'_>) -> Vec<String> {
    txt.iter_raw()
        .map(|(key, value)| {
            let mut text = String::from_utf8_lossy(key).into_owned();
            if let Some(value) = value {
                text.push('=');
                text.push_str(&String::from_utf8_lossy(value));
            }
            text
        })
        .collect()
}

#[cfg(test)]
pub mod tests {
    use alloc::vec;

    use super::*;

    const TYPE_A: u16 = 1;
    const TYPE_PTR: u16 = 12;
    const TYPE_TXT: u16 = 16;
    const TYPE_SRV: u16 = 33;
    const TYPE_AAAA: u16 = 28;
    const HEADER_BYTES: usize = 12;
    const POINTER_TAG: u8 = 0xc0;

    pub fn name(labels: &[&str]) -> Name {
        labels.iter().map(|&label| label.into()).collect()
    }

    pub struct Response {
        packet: Vec<u8>,
        records: u8,
    }

    impl Response {
        pub fn new() -> Self {
            Self {
                packet: vec![0, 0, 0x84, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                records: 0,
            }
        }

        pub fn a(self, owner: &[&str], address: [u8; 4]) -> Self {
            self.record(owner, TYPE_A, &address)
        }

        pub fn ptr(self, owner: &[&str], target: &[&str]) -> Self {
            self.record(owner, TYPE_PTR, &encoded(target))
        }

        pub fn srv(self, owner: &[&str], target: &[&str]) -> Self {
            let mut rdata = vec![0, 0, 0, 0, 0x1f, 0x49];
            rdata.extend(encoded(target));
            self.record(owner, TYPE_SRV, &rdata)
        }

        pub fn txt(self, owner: &[&str], strings: &[&str]) -> Self {
            let mut rdata = Vec::new();
            for string in strings {
                rdata.push(string.len() as u8);
                rdata.extend_from_slice(string.as_bytes());
            }
            self.record(owner, TYPE_TXT, &rdata)
        }

        pub fn record(mut self, owner: &[&str], record_type: u16, rdata: &[u8]) -> Self {
            self.packet.extend(encoded(owner));
            self.packet.extend_from_slice(&record_type.to_be_bytes());
            self.packet
                .extend_from_slice(&[0x80, 0x01, 0, 0, 0x11, 0x94]);
            self.packet
                .extend_from_slice(&(rdata.len() as u16).to_be_bytes());
            self.packet.extend_from_slice(rdata);
            self.records += 1;
            self
        }

        pub fn build(mut self) -> Vec<u8> {
            self.packet[7] = self.records;
            self.packet
        }
    }

    fn encoded(labels: &[&str]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for label in labels {
            bytes.push(label.len() as u8);
            bytes.extend_from_slice(label.as_bytes());
        }
        bytes.push(0);
        bytes
    }

    fn unreadable(packet: &[u8]) -> bool {
        records(packet)
            .is_err_and(|error| error.to_string().starts_with("unreadable DNS message: "))
    }

    #[test]
    fn query_asks_each_name_for_the_type() {
        let packet = query(&[name(&["a", "local"]), name(&["b"])], TYPE::PTR).unwrap();
        assert_eq!(
            packet,
            [
                0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, //
                1, b'a', 5, b'l', b'o', b'c', b'a', b'l', 0, 0, 12, 0, 1, //
                1, b'b', 0, 0, 12, 0, 1,
            ]
        );
    }

    #[test]
    fn query_asks_at_most_sixteen_questions() {
        let names = vec![name(&["x"]); 20];
        assert_eq!(query(&names, TYPE::PTR).unwrap()[5], 16);
    }

    #[test]
    fn query_cuts_labels_to_sixty_three_bytes() {
        let long = "x".repeat(70);
        let packet = query(&[name(&[&long])], TYPE::A).unwrap();
        assert_eq!(packet[12], 63);
        assert_eq!(packet[12 + 64], 0);
    }

    #[test]
    fn query_skips_empty_labels() {
        let packet = query(&[name(&["a", ""])], TYPE::A).unwrap();
        assert_eq!(&packet[12..], [1, b'a', 0, 0, 1, 0, 1]);
    }

    #[test]
    fn reads_each_record_type() {
        let packet = Response::new()
            .a(&["tv", "local"], [192, 168, 1, 20])
            .ptr(
                &["_http", "_tcp", "local"],
                &["TV", "_http", "_tcp", "local"],
            )
            .srv(&["TV", "_http", "_tcp", "local"], &["tv", "local"])
            .txt(
                &["TV", "_http", "_tcp", "local"],
                &["md=Box", "fn=TV", "flag"],
            )
            .record(&["tv", "local"], TYPE_AAAA, &[0; 16])
            .build();
        let data: Vec<Data> = records(&packet)
            .unwrap()
            .into_iter()
            .map(|record| record.data)
            .collect();
        assert_eq!(
            data,
            [
                Data::A([192, 168, 1, 20]),
                Data::Ptr(name(&["TV", "_http", "_tcp", "local"])),
                Data::Srv(name(&["tv", "local"])),
                Data::Txt(vec!["md=Box".into(), "fn=TV".into(), "flag".into()]),
                Data::Other,
            ]
        );
    }

    #[test]
    fn keeps_the_owner_name() {
        let packet = Response::new().a(&["tv", "local"], [10, 0, 0, 1]).build();
        assert_eq!(records(&packet).unwrap()[0].name, name(&["tv", "local"]));
    }

    #[test]
    fn every_truncation_of_a_response_is_an_error() {
        let mut packet = vec![0, 0, 0x84, 0, 0, 1, 0, 3, 0, 0, 0, 0];
        packet.extend(encoded(&["q"]));
        packet.extend_from_slice(&[0, 1, 0, 1]);
        let answers = Response::new()
            .a(&["a"], [1, 1, 1, 1])
            .ptr(&["p"], &["target"])
            .srv(&["s"], &["host"])
            .build();
        packet.extend_from_slice(&answers[HEADER_BYTES..]);
        assert_eq!(records(&packet).unwrap().len(), 3);
        for length in 0..packet.len() {
            assert!(unreadable(&packet[..length]), "length {length}");
        }
    }

    #[test]
    fn name_cut_off_inside_a_pointer_is_an_error() {
        let mut packet = Response::new().build();
        packet[7] = 1;
        packet.push(POINTER_TAG);
        assert!(unreadable(&packet));
    }

    #[test]
    fn ptr_and_srv_targets_must_be_readable() {
        let bad_name = [5, b'a'];
        let ptr = Response::new().record(&["p"], TYPE_PTR, &bad_name).build();
        let mut srv_rdata = vec![0, 0, 0, 0, 0x1f, 0x49];
        srv_rdata.extend_from_slice(&bad_name);
        let srv = Response::new().record(&["s"], TYPE_SRV, &srv_rdata).build();
        assert!(unreadable(&ptr));
        assert!(unreadable(&srv));
    }

    #[test]
    fn skips_questions_and_reads_authority_and_additional_records() {
        let mut packet = vec![0, 0, 0x84, 0, 0, 1, 0, 0, 0, 1, 0, 1];
        packet.extend(encoded(&["q"]));
        packet.extend_from_slice(&[0, 1, 0, 1]);
        let tail = Response::new()
            .a(&["a"], [1, 1, 1, 1])
            .a(&["b"], [2, 2, 2, 2])
            .build();
        packet.extend_from_slice(&tail[HEADER_BYTES..]);
        let found = records(&packet).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].data, Data::A([2, 2, 2, 2]));
    }

    #[test]
    fn follows_compression_pointers() {
        let mut packet = Response::new().a(&["tv", "local"], [10, 0, 0, 1]).build();
        let local_at = HEADER_BYTES + 3;
        packet.extend_from_slice(&[2, b'p', b'c', POINTER_TAG, local_at as u8]);
        packet.extend_from_slice(&[0, 1, 0x80, 1, 0, 0, 0, 0, 0, 4, 10, 0, 0, 2]);
        packet[7] = 2;
        let found = records(&packet).unwrap();
        assert_eq!(found[1].name, name(&["pc", "local"]));
        assert_eq!(found[1].data, Data::A([10, 0, 0, 2]));
    }

    #[test]
    fn a_pointer_to_itself_is_rejected() {
        let mut packet = Response::new().build();
        packet[7] = 1;
        packet.extend_from_slice(&[POINTER_TAG, HEADER_BYTES as u8]);
        assert!(unreadable(&packet));
    }

    #[test]
    fn a_loop_through_labels_ends_at_the_name_length_cap() {
        let mut packet = Response::new().build();
        packet[7] = 1;
        packet.extend_from_slice(&[1, b'x', POINTER_TAG, HEADER_BYTES as u8]);
        assert!(unreadable(&packet));
    }

    #[test]
    fn reserved_label_types_are_rejected() {
        let mut packet = Response::new().build();
        packet[7] = 1;
        packet.extend_from_slice(&[0x40, 0]);
        assert!(unreadable(&packet));
    }

    #[test]
    fn a_record_count_beyond_the_data_is_rejected() {
        let mut packet = Response::new().a(&["tv"], [10, 0, 0, 1]).build();
        packet[7] = 2;
        assert!(unreadable(&packet));
    }

    #[test]
    fn queries_from_others_yield_no_records() {
        let mut packet = Response::new().a(&["tv"], [10, 0, 0, 1]).build();
        packet[2] = 0;
        assert!(records(&packet).unwrap().is_empty());
    }

    #[test]
    fn a_record_with_empty_data_is_other() {
        let packet = Response::new().record(&["tv"], TYPE_A, &[]).build();
        assert_eq!(records(&packet).unwrap()[0].data, Data::Other);
    }

    #[test]
    fn malformed_record_data_rejects_the_message() {
        let short_a = Response::new().record(&["tv"], TYPE_A, &[1, 2, 3]).build();
        let srv_without_target = Response::new().record(&["tv"], TYPE_SRV, &[0; 6]).build();
        let truncated_txt = Response::new()
            .record(&["tv"], TYPE_TXT, &[2, b'o', b'k', 9, b'x'])
            .build();
        assert!(unreadable(&short_a));
        assert!(unreadable(&srv_without_target));
        assert!(unreadable(&truncated_txt));
    }

    #[test]
    fn invalid_utf8_labels_are_replaced() {
        let packet = Response::new()
            .record(&["tv"], TYPE_PTR, &[1, 0xff, 0])
            .build();
        let target = name(&["\u{fffd}"]);
        assert_eq!(records(&packet).unwrap()[0].data, Data::Ptr(target));
    }

    #[test]
    fn names_compare_ignoring_ascii_case() {
        assert!(same_name(
            &name(&["_Services", "LOCAL"]),
            &["_services", "local"]
        ));
        assert!(!same_name(&name(&["_services"]), &["_services", "local"]));
        assert!(!same_name(&name(&["a", "local"]), &["b", "local"]));
    }
}
