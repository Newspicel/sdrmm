//! ATN Baseline 1 above COTP: the session, presentation and ACSE layers and the CPDLC, CM and
//! ADS-C v2 applications they carry, decoded by a table-driven PER decoder whose tables are
//! compiled from the ICAO ASN.1 modules. Ported from xng (MIT, Kevin Elliott and the xng
//! contributors).

mod per;
mod summary;
mod tables;
mod text;
mod ulcs;

pub use ulcs::{KEYS, parse};

/// Parses the ASN.1 tables now, so the first frame that needs them does not.
pub fn preload() -> bool {
    per::Schema::atn().is_some()
}

/// A protected-mode downlink `send` carrying a WILCO (dM0NULL).
#[cfg(any(test, feature = "testing"))]
pub fn build_downlink_wilco_for_test() -> Vec<u8> {
    build_first_element_send(true)
}

/// A protected-mode uplink `send` carrying an UNABLE (uM0NULL).
#[cfg(any(test, feature = "testing"))]
pub fn build_uplink_unable_for_test() -> Vec<u8> {
    build_first_element_send(false)
}

/// A `send` PDU carrying element 0 of its direction's table, its header numbered 12 and
/// stamped 2026-06-11 01:22:33.
#[cfg(any(test, feature = "testing"))]
fn build_first_element_send(downlink: bool) -> Vec<u8> {
    let (choice_bits, element_bits) = if downlink { (2, 7) } else { (3, 8) };
    let mut m = BitWriter::default();
    m.push(0, 1).push(0, 1).push(12, 6);
    m.push(2026 - 1996, 7).push(6 - 1, 4).push(11 - 1, 5);
    m.push(1, 5).push(22, 6).push(33, 6);
    m.push(0, 1).push(0, 3).push(0, 1).push(0, element_bits);
    protected_send(&m, choice_bits)
}

/// Wraps an ATC message as the `send` alternative of the protected PDUs, without an
/// algorithm and with an empty integrity check.
#[cfg(any(test, feature = "testing"))]
fn protected_send(message: &BitWriter, choice_bits: usize) -> Vec<u8> {
    let mut o = BitWriter::default();
    o.push(0, 1)
        .push(3, choice_bits)
        .push(0, 1)
        .push(0, 1)
        .push(1, 1);
    o.push(0, 1).push(message.len() as u64, 7);
    o.0.extend(&message.0);
    o.push(0, 1).push(0, 7);
    o.octets()
}

/// An application PDU as Fully-encoded-data in presentation context 3, the null session and
/// presentation encoding ATN COTP user data takes.
#[cfg(any(test, feature = "testing"))]
pub fn fully_encoded(apdu: &[u8]) -> Vec<u8> {
    let mut b = BitWriter::default();
    b.push(0, 1).push(0, 1).push(0, 1).push(3 - 1, 7).push(2, 2);
    b.bit_string(apdu, apdu.len() * 8);
    b.octets()
}

/// An unaligned PER bit writer for building test PDUs.
#[cfg(any(test, feature = "testing"))]
#[derive(Default)]
pub struct BitWriter(Vec<u8>);

#[cfg(any(test, feature = "testing"))]
impl BitWriter {
    pub fn push(&mut self, v: u64, n: usize) -> &mut Self {
        for k in (0..n).rev() {
            self.0.push(((v >> k) & 1) as u8);
        }
        self
    }

    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        for &x in b {
            self.push(u64::from(x), 8);
        }
        self
    }

    /// A length determinant, then the first `nbits` bits of `data`.
    pub fn bit_string(&mut self, data: &[u8], nbits: usize) -> &mut Self {
        if nbits < 128 {
            self.push(0, 1).push(nbits as u64, 7);
        } else {
            self.push(0b10, 2).push(nbits as u64, 14);
        }
        for i in 0..nbits {
            self.0.push((data[i / 8] >> (7 - i % 8)) & 1);
        }
        self
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn octets(&self) -> Vec<u8> {
        self.0
            .chunks(8)
            .map(|c| {
                c.iter()
                    .enumerate()
                    .fold(0u8, |v, (i, &b)| v | (b << (7 - i)))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downlink_wilco_decodes() {
        let v = parse(&fully_encoded(&build_downlink_wilco_for_test()), Some(true)).expect("ULCS");
        let app = &v["app"];
        assert_eq!(app["application"], "CPDLC");
        assert_eq!(app["direction"], "downlink");
        assert_eq!(app["pdu"], "send");
        let msg = &app["message"];
        assert_eq!(msg["msg_id"], 12);
        assert_eq!(msg["timestamp"], "2026-06-11T01:22:33Z");
        assert_eq!(msg["elements"][0]["element"], "dM0NULL");
        assert_eq!(msg["elements"][0]["text"], "WILCO");
    }

    #[test]
    fn uplink_unable_decodes_as_uplink() {
        let v = parse(&fully_encoded(&build_uplink_unable_for_test()), Some(false)).expect("ULCS");
        assert_eq!(v["app"]["direction"], "uplink");
        assert_eq!(v["app"]["message"]["elements"][0]["element"], "uM0NULL");
        assert_eq!(v["app"]["message"]["elements"][0]["text"], "UNABLE");
    }

    #[test]
    fn an_uplink_element_fills_its_phrase() {
        let mut m = BitWriter::default();
        m.push(0, 1).push(0, 1).push(5, 6);
        m.push(30, 7)
            .push(0, 4)
            .push(0, 5)
            .push(10, 5)
            .push(0, 6)
            .push(0, 6);
        m.push(0, 1).push(0, 3).push(0, 1).push(20, 8);
        m.push(0, 1).push(2, 2).push(360 - 30, 10);
        let apdu = protected_send(&m, 3);
        let v = parse(&fully_encoded(&apdu), Some(false)).expect("ULCS");
        let el = &v["app"]["message"]["elements"][0];
        assert_eq!(el["element"], "uM20Level");
        assert_eq!(el["phrase"], "CLIMB TO [level]");
        assert_eq!(el["argument_type"], "Level");
        assert_eq!(el["text"], "CLIMB TO FL360");
    }

    #[test]
    fn the_tables_load() {
        assert!(preload());
    }
}
