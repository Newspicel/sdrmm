//! The ground uplink (DO-282B section 2.2.3.2): its information frames, the FIS-B APDUs they
//! carry (DO-358), and the text inside them, either DLAC text reports (product 413) or the text
//! records of Text With Graphic Overlay products (NOTAMs, AIRMETs, SIGMETs, SUA, CWAs).

use super::fec::UPLINK_DATA;
use super::model::FisbReport;

const HEADER_BYTES: usize = 8;
const APP_DATA_VALID: u8 = 0x20;
const FRAME_HEADER: usize = 2;
const FISB_FRAME: u8 = 0;
const GENERIC_TEXT: u16 = 413;
const TWGO_TEXT_FORMAT: u8 = 2;
const TWGO_HEADER: usize = 6;
const RECORD_HEADER: usize = 5;
const RECORD_ACTIVE: u8 = 0x04;
pub(crate) const DLAC: &[u8; 64] =
    b"\x03ABCDEFGHIJKLMNOPQRSTUVWXYZ\x1A\t\x1E\n| !\"#$%&'()*+,-./0123456789:;<=>?";
const ETX: char = '\x03';
const NULL_CHAR: char = '\x1A';
const RECORD_SEPARATOR: char = '\x1E';
const TAB: u8 = 28;
/// Characters in a trailing group of 0, 1, 2 or 3 bytes.
const CODES_IN: [usize; 4] = [0, 1, 2, 4];
/// The spaces a tab and its count, two codes, spell at most.
const TAB_SPACES: usize = 63;
/// The longest text an uplink's DLAC spells.
pub(crate) const MOST_TEXT: usize = most_text(UPLINK_DATA);
/// The longest place a TWGO header's three bytes spell.
pub(crate) const MOST_PLACE: usize = most_text(3);
/// `MM/DD HH:MM`.
pub(crate) const MOST_ISSUED: usize = 11;

const fn most_text(bytes: usize) -> usize {
    bytes.div_ceil(3) * 4 / 2 * TAB_SPACES
}

/// A FIS-B APDU: its product, when it was made and the bytes after its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Apdu<'a> {
    pub product_id: u16,
    pub segmented: bool,
    pub time: ProductTime,
    pub payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProductTime {
    pub month_day: Option<(u8, u8)>,
    pub hour: u8,
    pub minute: u8,
}

impl ProductTime {
    fn write_label(self, out: &mut String) {
        out.clear();
        if let Some((month, day)) = self.month_day {
            push_two(out, month);
            out.push('/');
            push_two(out, day);
            out.push(' ');
        }
        push_two(out, self.hour);
        out.push(':');
        push_two(out, self.minute);
    }
}

/// The last two digits of `value`; every field of a product time fits them.
fn push_two(out: &mut String, value: u8) {
    out.push(char::from(b'0' + value / 10 % 10));
    out.push(char::from(b'0' + value % 10));
}

/// One text report, read in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Report<'a> {
    pub product_id: u16,
    pub product: &'a str,
    pub location: Option<&'a str>,
    pub issued: Option<&'a str>,
    pub text: &'a str,
}

impl Report<'_> {
    pub(crate) fn owned(&self) -> FisbReport {
        FisbReport {
            product_id: self.product_id,
            product: self.product.to_owned(),
            location: self.location.map(str::to_owned),
            issued: self.issued.map(str::to_owned),
            text: self.text.to_owned(),
        }
    }
}

/// Room for the text of one APDU, held from the start so reading a report allocates nothing.
pub(crate) struct Scratch {
    text: String,
    place: String,
    issued: String,
}

impl Scratch {
    pub(crate) fn new() -> Self {
        Self {
            text: String::with_capacity(MOST_TEXT),
            place: String::with_capacity(MOST_PLACE),
            issued: String::with_capacity(MOST_ISSUED),
        }
    }
}

/// Every FIS-B APDU in an uplink's application data, in order.
pub(crate) fn apdus(data: &[u8; UPLINK_DATA]) -> impl Iterator<Item = Apdu<'_>> {
    let valid = data[6] & APP_DATA_VALID != 0;
    let mut rest: &[u8] = if valid { &data[HEADER_BYTES..] } else { &[] };
    std::iter::from_fn(move || {
        loop {
            let (&[high, low], tail) = rest.split_first_chunk::<FRAME_HEADER>()?;
            let length = usize::from(high) << 1 | usize::from(low >> 7);
            let kind = low & 0x0F;
            if length == 0 && kind == FISB_FRAME {
                return None;
            }
            let (frame, after) = tail.split_at_checked(length)?;
            rest = after;
            if kind == FISB_FRAME
                && let Some(apdu) = apdu(frame)
            {
                return Some(apdu);
            }
        }
    })
}

fn apdu(frame: &[u8]) -> Option<Apdu<'_>> {
    let header = frame.get(..6)?;
    let product_id = u16::from(header[0] & 0x1F) << 6 | u16::from(header[1] >> 2);
    let segmented = header[1] & 0x02 != 0;
    let option = (header[1] & 0x01) << 1 | header[2] >> 7;
    let (time, skip) = match option {
        0 => (
            clock(
                header[2] >> 2 & 0x1F,
                (header[2] & 0x03) << 4 | header[3] >> 4,
            ),
            4,
        ),
        1 => (
            clock(
                header[2] >> 2 & 0x1F,
                (header[2] & 0x03) << 4 | header[3] >> 4,
            ),
            5,
        ),
        _ => {
            let month = header[2] >> 3 & 0x0F;
            let day = (header[2] & 0x07) << 2 | header[3] >> 6;
            let mut time = clock(
                header[3] >> 1 & 0x1F,
                (header[3] & 0x01) << 5 | header[4] >> 3,
            );
            time.month_day = Some((month, day));
            (time, if option == 2 { 5 } else { 6 })
        }
    };
    Some(Apdu {
        product_id,
        segmented,
        time,
        payload: frame.get(skip..)?,
    })
}

const fn clock(hour: u8, minute: u8) -> ProductTime {
    ProductTime {
        month_day: None,
        hour,
        minute,
    }
}

/// Hands `each` the text reports an APDU carries; graphics and segmented products give none.
pub(crate) fn reports(apdu: &Apdu<'_>, scratch: &mut Scratch, each: &mut impl FnMut(Report<'_>)) {
    if apdu.segmented {
        return;
    }
    match apdu.product_id {
        GENERIC_TEXT => generic_text(apdu, scratch, each),
        8 | 11 | 12 | 13 | 15 | 16 | 17 => twgo_text(apdu, scratch, each),
        _ => {}
    }
}

fn generic_text(apdu: &Apdu<'_>, scratch: &mut Scratch, each: &mut impl FnMut(Report<'_>)) {
    dlac(apdu.payload, &mut scratch.text);
    for report in scratch.text.split([RECORD_SEPARATOR, ETX]) {
        let report = report.trim();
        if report.is_empty() {
            continue;
        }
        let mut words = report.splitn(4, ' ');
        let kind = words.next().unwrap_or_default();
        let location = words.next();
        let issued = words.next();
        each(Report {
            product_id: apdu.product_id,
            product: kind,
            location,
            issued,
            text: words.next().unwrap_or_default().trim(),
        });
    }
}

fn twgo_text(apdu: &Apdu<'_>, scratch: &mut Scratch, each: &mut impl FnMut(Report<'_>)) {
    let Some(header) = apdu.payload.get(..TWGO_HEADER) else {
        return;
    };
    if header[0] >> 4 != TWGO_TEXT_FORMAT {
        return;
    }
    let count = header[1] >> 4;
    dlac(&header[2..5], &mut scratch.place);
    let location = before_etx(&scratch.place);
    apdu.time.write_label(&mut scratch.issued);
    let mut rest = &apdu.payload[TWGO_HEADER..];
    for _ in 0..count {
        let Some(record) = rest.get(..2) else {
            return;
        };
        let length = usize::from(u16::from_be_bytes([record[0], record[1]]));
        let Some(record) = rest.get(..length).filter(|_| length >= RECORD_HEADER) else {
            return;
        };
        rest = &rest[length..];
        if record[4] & RECORD_ACTIVE == 0 {
            continue;
        }
        dlac(&record[RECORD_HEADER..], &mut scratch.text);
        let text = before_etx(&scratch.text);
        if text.is_empty() {
            continue;
        }
        each(Report {
            product_id: apdu.product_id,
            product: twgo_name(apdu.product_id, text),
            location: (!location.is_empty()).then_some(location),
            issued: Some(&scratch.issued),
            text,
        });
    }
}

/// A TWGO field up to its end of text, without the padding around it.
fn before_etx(text: &str) -> &str {
    text.split(ETX).next().unwrap_or_default().trim()
}

fn twgo_name(product_id: u16, text: &str) -> &str {
    let first = text.split_whitespace().next().unwrap_or_default();
    match product_id {
        8 | 16 | 17 if first.starts_with("NOTAM") => first,
        8 | 16 | 17 => "NOTAM",
        11 => "AIRMET",
        12 if first == "WST" => "WST",
        12 => "SIGMET",
        13 => "SUA",
        _ => "CWA",
    }
}

/// DLAC, the six-bit alphabet of DO-358: four characters in three bytes, a tab followed by its
/// count of spaces, the null character dropped. `text` is written over.
pub(crate) fn dlac(bytes: &[u8], text: &mut String) {
    text.clear();
    let mut tab = false;
    let codes = bytes.chunks(3).flat_map(|group| {
        let mut word = [0u8; 3];
        word[..group.len()].copy_from_slice(group);
        let all = [
            word[0] >> 2,
            (word[0] & 0x03) << 4 | word[1] >> 4,
            (word[1] & 0x0F) << 2 | word[2] >> 6,
            word[2] & 0x3F,
        ];
        all.into_iter().take(CODES_IN[group.len()])
    });
    for code in codes {
        if tab {
            text.extend(std::iter::repeat_n(' ', usize::from(code)));
            tab = false;
        } else if code == TAB {
            tab = true;
        } else {
            let letter = char::from(DLAC[usize::from(code)]);
            if letter != NULL_CHAR {
                text.push(letter);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
            .collect()
    }

    fn spelled(bytes: &[u8]) -> String {
        let mut text = String::new();
        dlac(bytes, &mut text);
        text
    }

    fn label(time: ProductTime) -> String {
        let mut label = String::new();
        time.write_label(&mut label);
        label
    }

    #[test]
    fn dlac_packs_four_letters_in_three_bytes() {
        let packed = [0b0000_0100, 0b0010_0000, 0b1100_0000 | 32];
        assert_eq!(spelled(&packed), "ABC ");
    }

    #[test]
    fn a_dlac_tab_becomes_its_count_of_spaces() {
        let packed = [(1 << 2) | (TAB >> 4), (TAB & 0x0F) << 4, 3 << 6 | 2];
        assert_eq!(spelled(&packed), "A   B");
    }

    #[test]
    fn the_text_room_holds_an_uplink_of_nothing_but_tabs() {
        let tabs = [TAB << 2 | 0x03, 0xF0 | TAB >> 2, (TAB & 0x03) << 6 | 0x3F];
        let packed: Vec<u8> = tabs.iter().copied().cycle().take(UPLINK_DATA).collect();
        assert_eq!(spelled(&packed).len(), MOST_TEXT);
        assert_eq!(spelled(&tabs).len(), MOST_PLACE);
    }

    #[test]
    fn an_apdu_reads_its_product_and_time() {
        let frame = hex("06741b40aabbcc");
        let apdu = apdu(&frame).expect("apdu");
        assert_eq!(apdu.product_id, GENERIC_TEXT);
        assert!(!apdu.segmented);
        assert_eq!(label(apdu.time), "06:52");
        assert_eq!(apdu.payload, &[0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn a_dated_apdu_reads_month_and_day() {
        let frame = hex("0021c3d7486700");
        let apdu = apdu(&frame).expect("apdu");
        assert_eq!(apdu.product_id, 8);
        assert_eq!(label(apdu.time), "08/15 11:41");
        assert_eq!(label(apdu.time).len(), MOST_ISSUED);
    }

    #[test]
    fn a_generic_text_report_splits_type_place_and_time() {
        let mut out = Vec::new();
        let text = crate::synth::uat::dlac("METAR KSPI 070652Z AUTO 36014KT 10SM=");
        generic_text(
            &Apdu {
                product_id: GENERIC_TEXT,
                segmented: false,
                time: ProductTime::default(),
                payload: &text,
            },
            &mut Scratch::new(),
            &mut |report| out.push(report.owned()),
        );
        assert_eq!(
            out,
            [FisbReport {
                product_id: GENERIC_TEXT,
                product: "METAR".to_owned(),
                location: Some("KSPI".to_owned()),
                issued: Some("070652Z".to_owned()),
                text: "AUTO 36014KT 10SM=".to_owned(),
            }]
        );
    }
}
