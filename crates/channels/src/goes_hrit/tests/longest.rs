use super::*;
use sdrmm_modem::ccsds::{ASM_BYTES, CaduWriter, MpduLayout, VCDU_BYTES, randomize};
use sdrmm_modem::xrit::{
    HeaderWriter, ImageStructure, Noaa, Rice, RiceParams, file_packets, rice_encode,
    rice_image_packets,
};

const VCID: u8 = 25;
const APID: u16 = 700;
const RICE_FLAGS: u16 = 49;
const PIXELS_PER_BLOCK: u8 = 32;
const SHADES: usize = 251;
/// The rain rate full disk of 2019, the longest file heard: 5424 lines in one file.
const RAIN_RATE: &str = "OR_ABI-L2-RRQPEF-M6_G19_s20251772230205_e20251772239525.lrit";
const MESOSCALE_2: &str = "OR_ABI-L2-CMIPM1-M6C02_G19_s20251772237251_e20251772237308.lrit";
const SEGMENT_13: &str = "OR_ABI-L2-CMIPF-M6C13_G19_s20251772230205_e20251772239525.lrit";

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
        let writer = CaduWriter::new(0x19, MpduLayout { insert_zone: 0 }, Basis::Dual);
        for mut cadu in writer.channel(VCID, self.sent, packets) {
            randomize(&mut cadu[ASM_BYTES..]);
            self.link
                .push_vcdu(&cadu[ASM_BYTES..ASM_BYTES + VCDU_BYTES], &mut on_file);
            self.sent += 1;
        }
    }
}

fn shade(row: usize) -> u8 {
    (row % SHADES) as u8
}

fn image_headers(name: &str, columns: u16, lines: u16) -> Vec<u8> {
    let headers = HeaderWriter::new()
        .image(ImageStructure {
            bits_per_pixel: 8,
            columns,
            lines,
            compression: 1,
        })
        .annotation(name)
        .noaa(Noaa {
            agency: *b"NOAA",
            product: 16,
            subproduct: 0,
            parameter: 0,
            compression: 1,
        })
        .rice(Rice {
            flags: RICE_FLAGS,
            pixels_per_block: PIXELS_PER_BLOCK,
            lines_per_packet: 1,
        });
    let mut file = headers.file(header::IMAGE, &[]);
    let data_bits = u64::from(columns) * u64::from(lines) * 8;
    file[8..16].copy_from_slice(&data_bits.to_be_bytes());
    file
}

/// A Rice image in one file, every row one shade.
fn image_packets(name: &str, columns: u16, lines: u16) -> Vec<Vec<u8>> {
    let params = RiceParams {
        flags: RICE_FLAGS,
        bits_per_pixel: 8,
        pixels_per_block: PIXELS_PER_BLOCK,
        columns: usize::from(columns),
    };
    let shades: Vec<Vec<u8>> = (0..SHADES)
        .map(|row| rice_encode(params, &vec![shade(row); usize::from(columns)]))
        .collect();
    let coded: Vec<Vec<u8>> = (0..usize::from(lines))
        .map(|row| shades[row % SHADES].clone())
        .collect();
    rice_image_packets(APID, 0, 1, &image_headers(name, columns, lines), &coded)
}

#[test]
fn the_longest_files_noaa_sends_come_whole() {
    let side = FULL_DISK_SIDE as u16;
    let mut down = Downlink::new();
    for (name, columns, lines) in [
        (RAIN_RATE, side, side),
        (MESOSCALE_2, 2_000, 2_000),
        (SEGMENT_13, side, 339),
    ] {
        let mut files = 0;
        down.receive(&image_packets(name, columns, lines), |file| {
            let headers = Headers::parse(file.bytes).expect("headers");
            let data = &file.bytes[headers.primary.header_len..];
            assert_eq!(data.len(), usize::from(columns) * usize::from(lines));
            assert_eq!(file.lines_missing, 0);
            for (row, pixels) in data.chunks(usize::from(columns)).enumerate() {
                assert!(pixels.iter().all(|&pixel| pixel == shade(row)), "row {row}");
            }
            files += 1;
        });
        assert_eq!(files, 1, "{name}");
    }
    assert_eq!(down.link.stats().lost(), 0);
}

#[test]
fn a_full_disk_in_one_file_is_drawn() {
    let side = FULL_DISK_SIDE as u16;
    let mut down = Downlink::new();
    let mut pictures = Pictures::new();
    let mut out = ChannelOutputs::default();
    down.receive(&image_packets(RAIN_RATE, side, side), |file| {
        pictures.take(&file, GoesPicture::All, &mut out);
    });
    let images: Vec<DecodedImage> = out.drain_images().collect();
    assert_eq!(images.len(), 1);
    assert!(images[0].complete);
    assert_eq!(images[0].mode, "GOES-19 RRQPE full disk");
    let scale = FULL_DISK_SIDE.div_ceil(MAX_SIDE);
    assert_eq!(usize::from(images[0].lines), FULL_DISK_SIDE.div_ceil(scale));
    let width = usize::from(images[0].picture.width);
    for (row, pixels) in images[0].picture.luma.chunks(width).enumerate() {
        assert!(
            pixels.iter().all(|&pixel| pixel == shade(row * scale)),
            "row {row}"
        );
    }
    assert_eq!(down.link.stats().lost(), 0);
}

#[test]
fn a_file_past_the_longest_is_refused_at_its_header() {
    let side = FULL_DISK_SIDE as u16;
    let mut down = Downlink::new();
    let over = (LONGEST_FILE - FULL_DISK_SIDE * FULL_DISK_SIDE) / FULL_DISK_SIDE + 1;
    let image = image_headers(RAIN_RATE, side, side + over as u16);
    let text = HeaderWriter::new()
        .annotation("LONG.lrit")
        .file(header::TEXT, &vec![b'L'; LONGEST_FILE]);
    for (lost, file) in [(1, image), (2, text)] {
        let packets = file_packets(APID, 0, 1, &file, file.len().min(1_000), 8_000);
        let (first, rest) = packets.split_at(1);
        down.receive(first, |_| panic!("a file"));
        assert_eq!(down.link.stats().session.files_lost, lost);
        down.receive(&rest[..rest.len().min(8)], |_| panic!("a file"));
        assert_eq!(down.link.stats().session.files_lost, lost);
    }
    let mut files = 0;
    down.receive(&image_packets(SEGMENT_13, side, 339), |_| files += 1);
    assert_eq!(files, 1);
}
