use num_complex::Complex;
use sdrmm_decoder::Tally;
use sdrmm_dsp::{Decimator, ReedSolomon, design_lowpass_blackman_harris};
use serde_json::{Value, json};

use sdrmm_aviation::acars::{
    assembler::Assembler,
    block::{AcarsBlock, parse as parse_acars},
};

use super::atn::{
    self, ClnpReassembler, CompressedReassembler, CotpPush, CotpReassembler, X25Reassembler,
};
use super::avlc::{AddressType, AvlcFrame, Control, Payload};
use super::demod::{Burst, SYMBOL_RATE, Vdl2Demod};
use super::interleave;

const SELECTIVITY_TAPS: usize = 101;
const SELECTIVITY_CUTOFF: f64 = 0.7 * SYMBOL_RATE;
const ACARS_FILL: u8 = 0xFF;
const ACARS_TIMEOUT_S: f64 = 120.0;
/// Bursts one block may finish without the list of them growing.
const BURSTS_HELD: usize = 8;

pub struct Vdl2Frame {
    pub avlc: AvlcFrame,
    pub acars: Option<AcarsBlock>,
    pub atn: Option<Value>,
    pub rs_corrected: usize,
    pub freq_skew_hz: f32,
    pub snr_db: f32,
}

struct Reassembly {
    acars: Assembler,
    x25: X25Reassembler,
    clnp: ClnpReassembler,
    compressed: CompressedReassembler,
    cotp: CotpReassembler,
}

/// Who sent an ATN frame, `air` true for the aircraft, and the AVLC addresses that key its
/// reassembly.
#[derive(Clone, Default)]
pub(super) struct AtnLink {
    pub air: Option<bool>,
    pub src: String,
    pub dst: String,
}

impl AtnLink {
    fn of(frame: &AvlcFrame) -> Self {
        let air = match frame.src.kind {
            AddressType::Aircraft => Some(true),
            AddressType::GroundIcao | AddressType::GroundDelegated => Some(false),
            _ => None,
        };
        Self {
            air,
            src: frame.src.addr.clone(),
            dst: frame.dst.addr.clone(),
        }
    }

    fn pair(&self) -> (&str, &str) {
        (&self.src, &self.dst)
    }
}

pub struct Vdl2Decoder {
    selectivity: Decimator,
    filtered: Vec<Complex<f32>>,
    demod: Vdl2Demod,
    bursts: Vec<Burst>,
    rs: ReedSolomon,
    reassembly: Reassembly,
    samples_seen: u64,
    input_rate: f64,
}

impl Vdl2Decoder {
    /// Holds room for blocks of up to `block` samples, so the first one grows nothing.
    #[must_use]
    pub fn holding(mut self, block: usize) -> Self {
        self.filtered.reserve(block);
        self.demod.hold(block);
        self
    }

    pub fn new(input_rate: f64) -> Self {
        Self {
            selectivity: selectivity(SELECTIVITY_CUTOFF / input_rate),
            filtered: Vec::new(),
            demod: Vdl2Demod::new(input_rate),
            bursts: Vec::with_capacity(BURSTS_HELD),
            rs: interleave::vdl2_rs(),
            reassembly: Reassembly::new(),
            samples_seen: 0,
            input_rate,
        }
    }

    #[cfg(test)]
    pub fn differential(input_rate: f64) -> Self {
        Self {
            selectivity: selectivity(SYMBOL_RATE / input_rate),
            demod: Vdl2Demod::differential(input_rate),
            ..Self::new(input_rate)
        }
    }

    pub fn points(&self) -> &[Complex<f32>] {
        self.demod.points()
    }

    /// The samples its demodulator holds room for.
    #[cfg(test)]
    pub fn room(&self) -> usize {
        self.demod.room()
    }

    pub fn freq_skew_hz(&self) -> f32 {
        self.bursts.last().map_or(0.0, |burst| burst.freq_skew_hz)
    }

    /// What the demodulator lost since it last booked.
    pub fn lost(&mut self) -> &mut Tally {
        &mut self.demod.lost
    }

    pub fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<Vdl2Frame>) {
        self.samples_seen += input.len() as u64;
        let now = self.samples_seen as f64 / self.input_rate;
        self.selectivity.process(input, &mut self.filtered);
        self.bursts.clear();
        self.demod
            .process(&self.filtered, &self.rs, &mut self.bursts);
        for burst in &mut self.bursts {
            for frame in std::mem::take(&mut burst.frames) {
                out.push(self.reassembly.frame(frame, burst, now));
            }
        }
        self.demod.lost += self.reassembly.take_lost();
    }
}

impl Reassembly {
    fn new() -> Self {
        Self {
            acars: Assembler::new(ACARS_TIMEOUT_S),
            x25: X25Reassembler::new(),
            clnp: ClnpReassembler::new(),
            compressed: CompressedReassembler::new(),
            cotp: CotpReassembler::new(),
        }
    }

    /// What the layers lost since the last call.
    fn take_lost(&mut self) -> Tally {
        std::mem::take(&mut self.x25.lost)
            + std::mem::take(&mut self.clnp.lost)
            + std::mem::take(&mut self.compressed.lost)
            + std::mem::take(&mut self.cotp.lost)
            + Tally::new(self.acars.take_dropped(), 0)
    }

    fn frame(&mut self, frame: AvlcFrame, burst: &Burst, now: f64) -> Vdl2Frame {
        let mut acars = match frame.payload {
            Payload::Acars => {
                let start = frame
                    .info
                    .iter()
                    .position(|&b| b != ACARS_FILL)
                    .unwrap_or(0);
                parse_acars(&frame.info[start..])
            }
            _ => None,
        };
        if let Some(block) = &mut acars {
            self.acars.join(block, now);
        }
        let atn = if acars.is_none() && matches!(frame.control, Control::Info { .. }) {
            self.decode_atn(&frame.info, &AtnLink::of(&frame), now)
        } else {
            None
        };
        Vdl2Frame {
            avlc: frame,
            acars,
            atn,
            rs_corrected: burst.rs_corrected,
            freq_skew_hz: burst.freq_skew_hz,
            snr_db: burst.snr_db,
        }
    }

    /// An I-frame's information field as ATN: an ISO 8208 packet on most links, else bare
    /// CLNP, ES-IS or IDRP.
    pub(super) fn decode_atn(&mut self, info: &[u8], link: &AtnLink, now: f64) -> Option<Value> {
        let Some(pkt) = atn::parse_x25(info) else {
            return self.decode_network(info, link, now);
        };
        let mut v = serde_json::to_value(&pkt).unwrap_or_default();
        v["layer"] = json!("x25");
        if pkt.kind == "data" {
            if let Some(full) = self.x25.push(&link.src, &link.dst, &pkt, now) {
                if full.len() != pkt.payload.len() {
                    v["x25_reassembled"] = json!(true);
                }
                if let Some(net) = self.decode_network(&full, link, now) {
                    v["network"] = net;
                }
            } else {
                v["reassembling"] = json!(true);
            }
        } else if !pkt.payload.is_empty()
            && let Some(net) = self.decode_network(&pkt.payload, link, now)
        {
            v["network"] = net;
        }
        Some(v)
    }

    /// An ATN network payload, segmented CLNP data units (ISO/IEC 8473 6.7), full or
    /// compressed, put back together first. A segment that does not complete its unit shows
    /// its own header, marked `reassembling`. Whole data units feed the COTP TSDU reassembler
    /// (ISO/IEC 8073 6.6).
    pub(super) fn decode_network(&mut self, b: &[u8], link: &AtnLink, now: f64) -> Option<Value> {
        let air = link.air;
        if b.first() == Some(&0x81) {
            let Some(full) = self.clnp.push(b, now) else {
                return reassembling(b, air);
            };
            let mut v = atn::parse_network(&full, air)?;
            if let Some(tpdu) = atn::clnp_cotp_tpdu(&full) {
                self.cotp_reassemble(tpdu, &mut v, link, now);
            }
            return Some(v);
        }
        if atn::clnp_compressed_segment(b).is_some() {
            let Some((first, payload)) = self.compressed.push(b, link.pair(), now) else {
                return reassembling(b, air);
            };
            let mut v = atn::parse_clnp_compressed_reassembled(&first, &payload, air)?;
            self.cotp_reassemble(&payload, &mut v, link, now);
            return Some(v);
        }
        let mut v = atn::parse_network(b, air)?;
        if let Some(tpdu) = atn::clnp_compressed_cotp_tpdu(b) {
            self.cotp_reassemble(tpdu, &mut v, link, now);
        }
        Some(v)
    }

    /// Feeds a whole data unit's COTP TPDU to the TSDU reassembler. When it completes a TSDU of
    /// several DTs, the application decoded from all of them replaces the last DT's.
    fn cotp_reassemble(&mut self, tpdu: &[u8], v: &mut Value, link: &AtnLink, now: f64) {
        let Some(pushed) = self.cotp.push(link.pair(), tpdu, now) else {
            return;
        };
        let Some(c) = v.get_mut("cotp") else {
            return;
        };
        match pushed {
            CotpPush::Reassembled(tsdu) => {
                if let Some(m) = c.as_object_mut() {
                    m.remove("tsdu_segment");
                }
                atn::merge_user_app(c, &tsdu, link.air);
                c["tsdu_reassembled"] = json!(true);
                c["reasm_status"] = json!("complete");
                c["tsdu_len"] = json!(tsdu.len());
            }
            CotpPush::Pending => {
                c["tsdu_reassembling"] = json!(true);
                c["reasm_status"] = json!("in progress");
            }
            CotpPush::Whole => c["reasm_status"] = json!("skipped"),
        }
    }
}

/// A segment's own header, marked as waiting for the rest of its data unit.
fn reassembling(b: &[u8], air: Option<bool>) -> Option<Value> {
    let mut v = atn::parse_network(b, air)?;
    v["reassembling"] = json!(true);
    Some(v)
}

fn selectivity(cutoff: f64) -> Decimator {
    Decimator::new(&design_lowpass_blackman_harris(SELECTIVITY_TAPS, cutoff), 1)
}

#[cfg(test)]
mod atn_fixtures;

#[cfg(test)]
mod cotp_pipeline_tests {
    use super::*;
    use sdrmm_aviation::cpdlc::atn as cpdlc;

    fn link(air: Option<bool>) -> AtnLink {
        AtnLink {
            air,
            src: "A1B2C3".into(),
            dst: "10ABCD".into(),
        }
    }

    fn clnp_dt(cotp: &[u8]) -> Vec<u8> {
        let mut b = vec![0x81, 15, 1, 0x3F, 0x1C, 0x00, 0x00, 0x00, 0x00];
        b.extend_from_slice(&[2, 0x47, 0x01]);
        b.extend_from_slice(&[2, 0x47, 0x02]);
        b.extend_from_slice(cotp);
        b
    }

    fn cotp_dt(dst_ref: u16, eot: bool, seq: u8, user: &[u8]) -> Vec<u8> {
        let mut b = vec![0x04, 0xF0];
        b.extend_from_slice(&dst_ref.to_be_bytes());
        b.push(if eot { 0x80 } else { 0x00 } | (seq & 0x7F));
        b.extend_from_slice(user);
        b
    }

    fn x25_info(apdu: &[u8]) -> Vec<u8> {
        let mut info = vec![0x10, 0x23, 0x00];
        info.extend(clnp_dt(&cotp_dt(
            0x0003,
            true,
            0,
            &cpdlc::fully_encoded(apdu),
        )));
        info
    }

    #[test]
    fn ground_sent_cpdlc_decodes_as_uplink() {
        let info = x25_info(&cpdlc::build_uplink_unable_for_test());
        let v = Reassembly::new()
            .decode_atn(&info, &link(Some(false)), 0.0)
            .expect("ATN");
        let app = &v["network"]["cotp"]["app"];
        assert_eq!(app["direction"], "uplink");
        assert_eq!(app["pdu"], "send");
        assert_eq!(app["message"]["elements"][0]["element"], "uM0NULL");
        assert_eq!(v["network"]["cotp"]["reasm_status"], "skipped");
    }

    #[test]
    fn aircraft_sent_cpdlc_decodes_as_downlink() {
        let info = x25_info(&cpdlc::build_downlink_wilco_for_test());
        let v = Reassembly::new()
            .decode_atn(&info, &link(Some(true)), 0.0)
            .expect("ATN");
        let app = &v["network"]["cotp"]["app"];
        assert_eq!(app["direction"], "downlink");
        assert_eq!(app["message"]["elements"][0]["element"], "dM0NULL");
    }

    #[test]
    fn cpdlc_reassembled_across_two_cotp_dt_segments() {
        let apdu = cpdlc::fully_encoded(&cpdlc::build_downlink_wilco_for_test());
        let split = apdu.len() / 2;
        let s0 = cotp_dt(0x0001, false, 0, &apdu[..split]);
        let s1 = cotp_dt(0x0001, true, 1, &apdu[split..]);
        let mut r = Reassembly::new();
        let link = link(None);
        let v0 = r.decode_network(&clnp_dt(&s0), &link, 0.0).expect("first");
        assert_eq!(v0["cotp"]["tpdu"], "DT");
        assert_eq!(v0["cotp"]["tsdu_segment"], true);
        assert!(v0["cotp"].get("app").is_none());
        assert_eq!(v0["cotp"]["tsdu_reassembling"], true);
        assert_eq!(v0["cotp"]["reasm_status"], "in progress");
        let v1 = r.decode_network(&clnp_dt(&s1), &link, 1.0).expect("last");
        assert_eq!(v1["cotp"]["tsdu_reassembled"], true);
        assert_eq!(v1["cotp"]["reasm_status"], "complete");
        let app = &v1["cotp"]["app"];
        assert_eq!(app["application"], "CPDLC");
        assert_eq!(app["pdu"], "send");
        assert_eq!(app["message"]["elements"][0]["element"], "dM0NULL");
    }

    #[test]
    fn single_segment_cotp_still_decodes_inline() {
        let apdu = cpdlc::fully_encoded(&cpdlc::build_downlink_wilco_for_test());
        let dt = cotp_dt(0x0002, true, 0, &apdu);
        let v = Reassembly::new()
            .decode_network(&clnp_dt(&dt), &link(None), 0.0)
            .expect("CLNP");
        assert_eq!(v["cotp"]["app"]["pdu"], "send");
        assert!(v["cotp"].get("tsdu_reassembled").is_none());
    }

    #[test]
    fn compressed_clnp_segments_reassemble() {
        let user = cpdlc::fully_encoded(&cpdlc::build_downlink_wilco_for_test());
        let mut payload = cotp_dt(0x0003, true, 0, &[]);
        payload.extend(&user);
        let split = 4;
        let total = payload.len() as u16;
        let seg = |kind: u8, offset: u16, data: &[u8]| {
            let mut b = vec![(kind << 4) | 0x0B, 100, 0xC0, 66, 0x12, 0x34];
            b.extend(offset.to_be_bytes());
            b.extend(total.to_be_bytes());
            b.extend(data);
            b
        };
        let link = link(Some(true));
        let mut r = Reassembly::new();
        let v0 = r
            .decode_network(&seg(7, 0, &payload[..split]), &link, 0.0)
            .expect("first");
        assert_eq!(v0["reassembling"], true);
        assert_eq!(v0["segmented"], true);
        let last = seg(6, split as u16, &payload[split..]);
        let v1 = r.decode_network(&last, &link, 1.0).expect("last");
        assert_eq!(v1["reassembled"], true);
        assert_eq!(v1["pdu_id"], 0x1234);
        assert_eq!(v1["cotp"]["app"]["pdu"], "send");
    }

    #[test]
    fn a_reassembled_x25_packet_says_so() {
        let info = x25_info(&cpdlc::build_downlink_wilco_for_test());
        let (head, tail) = info[3..].split_at(10);
        let mut first = vec![0x10, 0x23, 0x10];
        first.extend(head);
        let mut last = vec![0x10, 0x23, 0x02];
        last.extend(tail);
        let mut r = Reassembly::new();
        let link = link(Some(true));
        assert_eq!(
            r.decode_atn(&first, &link, 0.0).expect("head")["reassembling"],
            true
        );
        let v = r.decode_atn(&last, &link, 1.0).expect("tail");
        assert_eq!(v["x25_reassembled"], true);
        assert_eq!(v["network"]["cotp"]["app"]["application"], "CPDLC");
    }
}
