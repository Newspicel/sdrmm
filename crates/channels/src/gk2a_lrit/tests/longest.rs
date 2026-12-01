use super::*;
use sdrmm_modem::ccsds::{ASM_BYTES, CaduWriter, MpduLayout, VCDU_BYTES, randomize};
use sdrmm_modem::xrit::{HeaderWriter, file_packets};

const VCID: u8 = 5;
const APID: u16 = 160;
/// A full disk segment before its JPEG coding, the most one can come to.
const SEGMENT_RAW: usize = 2_200 * 220;

/// A link and the count of the VCDUs sent to it.
struct Downlink {
    link: XritLink,
    sent: u32,
}

impl Downlink {
    fn new() -> Self {
        Self {
            link: link().expect("link"),
            sent: 0,
        }
    }

    /// Hands `packets` to the link as the VCDUs a receiver corrects them to.
    fn receive(&mut self, packets: &[Vec<u8>], mut on_file: impl FnMut(TransportFile<'_>)) {
        let writer = CaduWriter::new(
            synth::SPACECRAFT,
            MpduLayout { insert_zone: 0 },
            Basis::Dual,
        );
        for mut cadu in writer.channel(VCID, self.sent, packets) {
            randomize(&mut cadu[ASM_BYTES..]);
            self.link
                .push_vcdu(&cadu[ASM_BYTES..ASM_BYTES + VCDU_BYTES], &mut on_file);
            self.sent += 1;
        }
    }
}

/// An additional data file of `total` bytes, headers and all.
fn chart(total: usize) -> Vec<u8> {
    let headers = HeaderWriter::new().annotation("ADD_COMSFOG.lrit").key(0);
    let header_len = headers.file(header::ADDITIONAL, &[]).len();
    let data: Vec<u8> = (0..total - header_len).map(|at| (at % 251) as u8).collect();
    headers.file(header::ADDITIONAL, &data)
}

fn packets(file: &[u8]) -> Vec<Vec<u8>> {
    file_packets(APID, 0, 1, file, 40, 8_000)
}

#[test]
fn the_longest_files_come_whole() {
    let mut down = Downlink::new();
    let mut files = Files::new();
    for total in [SEGMENT_RAW, LONGEST_FILE] {
        let sent = chart(total);
        let mut out = ChannelOutputs::default();
        down.receive(&packets(&sent), |file| {
            assert_eq!(file.bytes, &sent[..]);
            files.take(file, &[], &mut out);
        });
        let handed: Vec<BroadcastData> = out
            .events
            .iter()
            .filter_map(sdrmm_wire::DecoderEvent::read::<BroadcastData>)
            .collect();
        assert_eq!(handed.len(), 1, "{total}");
        let header_len = Headers::parse(&sent).expect("headers").primary.header_len;
        assert_eq!(handed[0].bytes, &sent[header_len..]);
    }
    assert_eq!(down.link.stats().lost(), 0);
}

#[test]
fn a_file_past_the_longest_is_refused_at_its_header() {
    let mut down = Downlink::new();
    let packets = packets(&chart(LONGEST_FILE + 1));
    let (first, rest) = packets.split_at(1);
    down.receive(first, |_| panic!("a file"));
    assert_eq!(down.link.stats().session.files_lost, 1);
    down.receive(&rest[..8], |_| panic!("a file"));
    assert_eq!(down.link.stats().session.files_lost, 1);
    let whole = chart(SEGMENT_RAW);
    let mut files = 0;
    down.receive(&self::packets(&whole), |file| {
        assert_eq!(file.bytes, &whole[..]);
        files += 1;
    });
    assert_eq!(files, 1);
}
