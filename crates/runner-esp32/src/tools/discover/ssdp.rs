use alloc::string::String;
use alloc::vec::Vec;

pub const GROUP: [u8; 4] = [239, 255, 255, 250];
pub const PORT: u16 = 1900;
const MAX_HEADERS: usize = 32;
const OK: u16 = 200;
const SEARCH: &str = "M-SEARCH * HTTP/1.1\r\n\
    HOST: 239.255.255.250:1900\r\n\
    MAN: \"ssdp:discover\"\r\n\
    MX: 1\r\n\
    ST: ssdp:all\r\n\r\n";

#[derive(Debug, Default, PartialEq)]
pub struct Reply {
    pub server: Option<String>,
    pub location: Option<String>,
    pub search_target: Option<String>,
}

pub fn search_request() -> Vec<u8> {
    SEARCH.as_bytes().into()
}

pub fn reply(payload: &[u8]) -> Option<Reply> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut response = httparse::Response::new(&mut headers);
    let complete = response.parse(payload).ok()?.is_complete();
    if !complete || response.code != Some(OK) {
        return None;
    }
    let mut reply = Reply::default();
    for header in response.headers.iter() {
        reply.note(header.name, header.value);
    }
    Some(reply)
}

impl Reply {
    fn note(&mut self, name: &str, value: &[u8]) {
        let field = match name {
            name if name.eq_ignore_ascii_case("server") => &mut self.server,
            name if name.eq_ignore_ascii_case("location") => &mut self.location,
            name if name.eq_ignore_ascii_case("st") => &mut self.search_target,
            _ => return,
        };
        if !value.is_empty() {
            *field = Some(String::from_utf8_lossy(value).into_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_for_everything() {
        let request = String::from_utf8(search_request()).unwrap();
        assert!(request.starts_with("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\n"));
        assert!(request.contains("\r\nMAN: \"ssdp:discover\"\r\n"));
        assert!(request.ends_with("\r\nST: ssdp:all\r\n\r\n"));
    }

    #[test]
    fn reads_server_location_and_search_target() {
        let payload = b"HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\n\
            Location: http://192.168.1.20:8008/desc.xml\r\nserver: Linux UPnP/1.0\r\n\
            ST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n";
        assert_eq!(
            reply(payload),
            Some(Reply {
                server: Some("Linux UPnP/1.0".into()),
                location: Some("http://192.168.1.20:8008/desc.xml".into()),
                search_target: Some("urn:schemas-upnp-org:device:MediaRenderer:1".into()),
            })
        );
    }

    #[test]
    fn accepts_bare_newlines_and_missing_headers() {
        let payload = b"HTTP/1.1 200 OK\nSERVER: x\n\n";
        let found = reply(payload).unwrap();
        assert_eq!(found.server.as_deref(), Some("x"));
        assert_eq!((found.location, found.search_target), (None, None));
    }

    #[test]
    fn empty_values_are_ignored() {
        assert_eq!(
            reply(b"HTTP/1.1 200 OK\r\nSERVER:\r\n\r\n").unwrap().server,
            None
        );
    }

    #[test]
    fn announcements_and_errors_are_not_replies() {
        assert_eq!(reply(b"NOTIFY * HTTP/1.1\r\nSERVER: x\r\n"), None);
        assert_eq!(reply(b"HTTP/1.1 400 Bad Request\r\n"), None);
        assert_eq!(reply(b""), None);
    }

    #[test]
    fn a_reply_without_its_closing_blank_line_is_ignored() {
        assert_eq!(reply(b"HTTP/1.1 200 OK\r\nSERVER: x\r\n"), None);
    }

    #[test]
    fn malformed_header_lines_are_ignored() {
        assert_eq!(reply(b"HTTP/1.1 200 OK\r\n\xff\r\n\r\n"), None);
    }

    #[test]
    fn non_utf8_values_are_replaced() {
        let found = reply(b"HTTP/1.1 200 OK\r\nSERVER: a\xffb\r\n\r\n").unwrap();
        assert_eq!(found.server.as_deref(), Some("a\u{fffd}b"));
    }

    #[test]
    fn too_many_headers_are_ignored() {
        let mut payload = String::from("HTTP/1.1 200 OK\r\n");
        for n in 0..=MAX_HEADERS {
            payload += &alloc::format!("X-{n}: y\r\n");
        }
        payload += "\r\n";
        assert_eq!(reply(payload.as_bytes()), None);
    }
}
