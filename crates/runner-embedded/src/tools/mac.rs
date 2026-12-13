use core::fmt;

pub type Mac = [u8; 6];

pub struct MacAddress(pub Mac);

impl fmt::Display for MacAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, f] = self.0;
        write!(formatter, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}")
    }
}

pub fn is_group(mac: &Mac) -> bool {
    mac[0] & 0x01 != 0
}

pub fn is_locally_administered(mac: &Mac) -> bool {
    mac[0] & 0x02 != 0
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn displays_as_lowercase_colon_separated_hex() {
        let mac = MacAddress([0x0a, 0xBC, 0x00, 0x01, 0xff, 0x10]);
        assert_eq!(mac.to_string(), "0a:bc:00:01:ff:10");
    }

    #[test]
    fn broadcast_and_multicast_are_group_addresses() {
        assert!(is_group(&[0xff; 6]));
        assert!(is_group(&[0x01, 0x00, 0x5e, 0, 0, 1]));
    }

    #[test]
    fn a_vendor_address_is_not_a_group_address() {
        assert!(!is_group(&[0x00, 0x1a, 0x2b, 0, 0, 1]));
    }

    #[test]
    fn a_randomised_address_is_locally_administered() {
        assert!(is_locally_administered(&[0xda, 0, 0, 0, 0, 1]));
    }

    #[test]
    fn a_vendor_address_is_not_locally_administered() {
        assert!(!is_locally_administered(&[0x00, 0x1a, 0x2b, 0, 0, 1]));
    }
}
