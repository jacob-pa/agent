use alloc::string::String;
use alloc::vec::Vec;

use anyhow::{anyhow, bail};

pub type Name = Vec<String>;

pub const TYPE_A: u16 = 1;
pub const TYPE_PTR: u16 = 12;
pub const TYPE_TXT: u16 = 16;
pub const TYPE_SRV: u16 = 33;
const CLASS_IN: u16 = 1;
const HEADER_BYTES: usize = 12;
const RESPONSE_FLAG: u8 = 0x80;
const POINTER_TAG: u8 = 0xc0;
const MAX_LABEL_BYTES: usize = 63;
const MAX_NAME_BYTES: usize = 255;
const SRV_FIXED_BYTES: usize = 6;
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

pub fn query(names: &[Name], record_type: u16) -> Vec<u8> {
    let questions = &names[..names.len().min(MAX_QUESTIONS)];
    let mut packet = Vec::from([0, 0, 0, 0, 0, questions.len() as u8, 0, 0, 0, 0, 0, 0]);
    for name in questions {
        encode_name(&mut packet, name);
        packet.extend_from_slice(&record_type.to_be_bytes());
        packet.extend_from_slice(&CLASS_IN.to_be_bytes());
    }
    packet
}

pub fn records(packet: &[u8]) -> anyhow::Result<Vec<Record>> {
    let mut reader = Reader {
        packet,
        position: 0,
    };
    let header = reader.take(HEADER_BYTES)?;
    if header[2] & RESPONSE_FLAG == 0 {
        return Ok(Vec::new());
    }
    let count = |at: usize| usize::from(u16::from_be_bytes([header[at], header[at + 1]]));
    for _ in 0..count(4) {
        reader.skip_question()?;
    }
    (0..count(6) + count(8) + count(10))
        .map(|_| reader.record())
        .collect()
}

pub fn same_name(left: &[String], right: &[&str]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
}

fn encode_name(packet: &mut Vec<u8>, name: &[String]) {
    for label in name.iter().filter(|label| !label.is_empty()) {
        let bytes = &label.as_bytes()[..label.len().min(MAX_LABEL_BYTES)];
        packet.push(bytes.len() as u8);
        packet.extend_from_slice(bytes);
    }
    packet.push(0);
}

struct Reader<'a> {
    packet: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn record(&mut self) -> anyhow::Result<Record> {
        let name = self.name()?;
        let record_type = self.u16()?;
        self.take(6)?;
        let length = usize::from(self.u16()?);
        let start = self.position;
        let rdata = self.take(length)?;
        let data = decode_data(self.packet, record_type, start, rdata)?;
        Ok(Record { name, data })
    }

    fn skip_question(&mut self) -> anyhow::Result<()> {
        self.name()?;
        self.take(4)?;
        Ok(())
    }

    fn name(&mut self) -> anyhow::Result<Name> {
        let (name, end) = read_name(self.packet, self.position)?;
        self.position = end;
        Ok(name)
    }

    fn u16(&mut self) -> anyhow::Result<u16> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn take(&mut self, count: usize) -> anyhow::Result<&'a [u8]> {
        let bytes = slice(self.packet, self.position, count)?;
        self.position += count;
        Ok(bytes)
    }
}

fn decode_data(
    packet: &[u8],
    record_type: u16,
    start: usize,
    rdata: &[u8],
) -> anyhow::Result<Data> {
    Ok(match record_type {
        TYPE_A => rdata.try_into().map_or(Data::Other, Data::A),
        TYPE_PTR => Data::Ptr(read_name(packet, start)?.0),
        TYPE_SRV if rdata.len() > SRV_FIXED_BYTES => {
            Data::Srv(read_name(packet, start + SRV_FIXED_BYTES)?.0)
        }
        TYPE_TXT => Data::Txt(txt_strings(rdata)),
        _ => Data::Other,
    })
}

fn read_name(packet: &[u8], start: usize) -> anyhow::Result<(Name, usize)> {
    let mut name = NameReader {
        packet,
        position: start,
        end: None,
        labels: Vec::new(),
        bytes: 0,
    };
    while !name.step()? {}
    Ok((name.labels, name.end.unwrap_or(name.position)))
}

struct NameReader<'a> {
    packet: &'a [u8],
    position: usize,
    end: Option<usize>,
    labels: Name,
    bytes: usize,
}

impl NameReader<'_> {
    fn step(&mut self) -> anyhow::Result<bool> {
        let length = *slice(self.packet, self.position, 1)?.first().unwrap_or(&0);
        match length {
            0 => {
                self.position += 1;
                Ok(true)
            }
            length if length & POINTER_TAG == POINTER_TAG => self.jump(length).map(|()| false),
            length if length & POINTER_TAG != 0 => bail!("unknown DNS label type"),
            length => self.label(usize::from(length)).map(|()| false),
        }
    }

    // Pointers may only point backwards, so a chain of them always ends; the name length cap
    // ends any loop that runs through labels.
    fn jump(&mut self, high: u8) -> anyhow::Result<()> {
        let low = slice(self.packet, self.position + 1, 1)?[0];
        let target = (usize::from(high & !POINTER_TAG) << 8) | usize::from(low);
        if target >= self.position {
            bail!("DNS name pointer does not point backwards");
        }
        self.end.get_or_insert(self.position + 2);
        self.position = target;
        Ok(())
    }

    fn label(&mut self, length: usize) -> anyhow::Result<()> {
        let label = slice(self.packet, self.position + 1, length)?;
        self.bytes += length + 1;
        if self.bytes > MAX_NAME_BYTES {
            bail!("DNS name is too long");
        }
        self.labels
            .push(String::from_utf8_lossy(label).into_owned());
        self.position += length + 1;
        Ok(())
    }
}

fn txt_strings(mut rdata: &[u8]) -> Vec<String> {
    let mut strings = Vec::new();
    while let [length, rest @ ..] = rdata {
        let Some(text) = rest.get(..usize::from(*length)) else {
            break;
        };
        strings.push(String::from_utf8_lossy(text).into_owned());
        rdata = &rest[text.len()..];
    }
    strings
}

fn slice(packet: &[u8], start: usize, count: usize) -> anyhow::Result<&[u8]> {
    packet
        .get(start..start + count)
        .ok_or_else(|| anyhow!("DNS message is truncated"))
}

#[cfg(test)]
pub mod tests {
    use alloc::vec;

    use super::*;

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
        encode_name(&mut bytes, &name(labels));
        bytes
    }

    #[test]
    fn query_asks_each_name_for_the_type() {
        let packet = query(&[name(&["a", "local"]), name(&["b"])], TYPE_PTR);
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
        assert_eq!(query(&names, TYPE_PTR)[5], 16);
    }

    #[test]
    fn query_cuts_labels_to_sixty_three_bytes() {
        let long = "x".repeat(70);
        let packet = query(&[name(&[&long])], TYPE_A);
        assert_eq!(packet[12], 63);
        assert_eq!(packet[12 + 64], 0);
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
            .txt(&["TV", "_http", "_tcp", "local"], &["md=Box", "fn=TV"])
            .record(&["tv", "local"], 28, &[0; 16])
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
                Data::Txt(vec!["md=Box".into(), "fn=TV".into()]),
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
            assert!(records(&packet[..length]).is_err(), "length {length}");
        }
    }

    #[test]
    fn name_cut_off_inside_a_pointer_is_an_error() {
        let mut packet = Response::new().build();
        packet[7] = 1;
        packet.push(0xc0);
        assert!(records(&packet).is_err());
    }

    #[test]
    fn ptr_and_srv_targets_must_be_readable() {
        let bad_name = [5, b'a'];
        let ptr = Response::new().record(&["p"], TYPE_PTR, &bad_name).build();
        let mut srv_rdata = vec![0, 0, 0, 0, 0x1f, 0x49];
        srv_rdata.extend_from_slice(&bad_name);
        let srv = Response::new().record(&["s"], TYPE_SRV, &srv_rdata).build();
        assert!(records(&ptr).is_err());
        assert!(records(&srv).is_err());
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
        let error = records(&packet).unwrap_err().to_string();
        assert_eq!(error, "DNS name pointer does not point backwards");
    }

    #[test]
    fn a_loop_through_labels_ends_at_the_name_length_cap() {
        let mut packet = Response::new().build();
        packet[7] = 1;
        packet.extend_from_slice(&[1, b'x', POINTER_TAG, HEADER_BYTES as u8]);
        assert_eq!(
            records(&packet).unwrap_err().to_string(),
            "DNS name is too long"
        );
    }

    #[test]
    fn reserved_label_types_are_rejected() {
        let mut packet = Response::new().build();
        packet[7] = 1;
        packet.extend_from_slice(&[0x40, 0]);
        assert_eq!(
            records(&packet).unwrap_err().to_string(),
            "unknown DNS label type"
        );
    }

    #[test]
    fn truncated_messages_are_rejected() {
        let packet = Response::new().a(&["tv"], [10, 0, 0, 1]).build();
        for cut in [5, HEADER_BYTES + 2, packet.len() - 1] {
            let error = records(&packet[..cut]).unwrap_err().to_string();
            assert_eq!(error, "DNS message is truncated");
        }
    }

    #[test]
    fn a_record_count_beyond_the_data_is_rejected() {
        let mut packet = Response::new().a(&["tv"], [10, 0, 0, 1]).build();
        packet[7] = 2;
        assert!(records(&packet).is_err());
    }

    #[test]
    fn queries_from_others_yield_no_records() {
        let mut packet = Response::new().a(&["tv"], [10, 0, 0, 1]).build();
        packet[2] = 0;
        assert!(records(&packet).unwrap().is_empty());
    }

    #[test]
    fn an_a_record_of_the_wrong_size_is_other() {
        let packet = Response::new().record(&["tv"], TYPE_A, &[1, 2, 3]).build();
        assert_eq!(records(&packet).unwrap()[0].data, Data::Other);
    }

    #[test]
    fn an_srv_record_without_a_target_is_other() {
        let packet = Response::new().record(&["tv"], TYPE_SRV, &[0; 6]).build();
        assert_eq!(records(&packet).unwrap()[0].data, Data::Other);
    }

    #[test]
    fn a_truncated_txt_string_ends_the_list() {
        let packet = Response::new()
            .record(&["tv"], TYPE_TXT, &[2, b'o', b'k', 9, b'x'])
            .build();
        assert_eq!(
            records(&packet).unwrap()[0].data,
            Data::Txt(vec!["ok".into()])
        );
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
