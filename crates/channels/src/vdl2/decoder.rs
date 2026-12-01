use num_complex::Complex;
use sdrmm_decoder::Tally;
use sdrmm_dsp::{Decimator, ReedSolomon, design_lowpass_blackman_harris};
use serde_json::{Value, json};

use sdrmm_aviation::acars::block::{AcarsBlock, parse as parse_acars};

use super::atn::{self, ClnpReassembler, CotpReassembler, X25Reassembler};
use super::avlc::{AddressType, AvlcFrame, Control, Payload};
use super::demod::{Burst, SYMBOL_RATE, Vdl2Demod};
use super::interleave;

const SELECTIVITY_TAPS: usize = 101;
const SELECTIVITY_CUTOFF: f64 = 0.7 * SYMBOL_RATE;
const ACARS_FILL: u8 = 0xFF;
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
    x25: X25Reassembler,
    clnp: ClnpReassembler,
    cotp: CotpReassembler,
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
            x25: X25Reassembler::new(),
            clnp: ClnpReassembler::new(),
            cotp: CotpReassembler::new(),
        }
    }

    /// What the three layers lost since the last call.
    fn take_lost(&mut self) -> Tally {
        std::mem::take(&mut self.x25.lost)
            + std::mem::take(&mut self.clnp.lost)
            + std::mem::take(&mut self.cotp.lost)
    }

    fn frame(&mut self, frame: AvlcFrame, burst: &Burst, now: f64) -> Vdl2Frame {
        let acars = match frame.payload {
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
        let atn = if acars.is_none() && matches!(frame.control, Control::Info { .. }) {
            self.decode_atn(&frame, now)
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

    fn decode_atn(&mut self, frame: &AvlcFrame, now: f64) -> Option<Value> {
        let downlink = frame.src.kind == AddressType::Aircraft;
        let Some(pkt) = atn::parse_x25(&frame.info) else {
            return decode_network(&frame.info, downlink, &mut self.clnp, &mut self.cotp, now);
        };
        let mut v = serde_json::to_value(&pkt).unwrap_or_default();
        v["layer"] = json!("x25");
        if pkt.kind == "data" {
            if let Some(full) = self.x25.push(&frame.src.addr, &frame.dst.addr, &pkt, now) {
                if let Some(net) =
                    decode_network(&full, downlink, &mut self.clnp, &mut self.cotp, now)
                {
                    v["network"] = net;
                }
            } else {
                v["reassembling"] = json!(true);
            }
        } else if !pkt.payload.is_empty()
            && let Some(net) =
                decode_network(&pkt.payload, downlink, &mut self.clnp, &mut self.cotp, now)
        {
            v["network"] = net;
        }
        Some(v)
    }
}

pub(super) fn decode_network(
    b: &[u8],
    downlink: bool,
    clnp: &mut ClnpReassembler,
    cotp: &mut CotpReassembler,
    now: f64,
) -> Option<Value> {
    if b.first() != Some(&0x81) {
        return atn::parse_network(b, downlink);
    }
    if let Some(full) = clnp.push(b, now) {
        let mut v = atn::parse_network(&full, downlink)?;
        cotp_reassemble(&full, downlink, &mut v, cotp, now);
        Some(v)
    } else {
        let mut v = atn::parse_network(b, downlink)?;
        v["reassembling"] = json!(true);
        Some(v)
    }
}

fn cotp_reassemble(
    full: &[u8],
    downlink: bool,
    v: &mut Value,
    cotp: &mut CotpReassembler,
    now: f64,
) {
    let Some(tpdu) = atn::clnp_cotp_tpdu(full) else {
        return;
    };
    let Some((_, eot, seq, _)) = atn::cotp_dt_segment(tpdu) else {
        return;
    };
    if seq == 0 && eot {
        return;
    }
    match cotp.push(full, now) {
        Some(tsdu) => {
            if let Some(app) = atn::parse_cotp_user_app(&tsdu, downlink)
                && let Some(c) = v.get_mut("cotp")
            {
                c["app"] = app;
                c["tsdu_reassembled"] = json!(true);
                c["tsdu_len"] = json!(tsdu.len());
            }
        }
        None => {
            if let Some(c) = v.get_mut("cotp") {
                c["tsdu_reassembling"] = json!(true);
            }
        }
    }
}

fn selectivity(cutoff: f64) -> Decimator {
    Decimator::new(&design_lowpass_blackman_harris(SELECTIVITY_TAPS, cutoff), 1)
}

#[cfg(test)]
mod cotp_pipeline_tests {
    use super::super::avlc::AvlcAddress;
    use super::*;
    use sdrmm_aviation::cpdlc::atn as cpdlc;

    fn x25_frame(src: AddressType, dst: AddressType, apdu: &[u8]) -> AvlcFrame {
        let address = |kind, addr: &str| AvlcAddress {
            kind,
            addr: addr.to_owned(),
            status_bit: false,
        };
        let mut info = vec![0x10, 0x23, 0x00];
        info.extend(clnp_dt(&cotp_dt(0x0003, true, 0, apdu)));
        AvlcFrame {
            dst: address(dst, "800F5C"),
            src: address(src, "10A234"),
            control: Control::Info {
                ns: 0,
                nr: 0,
                poll: false,
            },
            payload: Payload::Atn { ipi: 0 },
            info,
            raw: Vec::new(),
        }
    }

    #[test]
    fn ground_sent_cpdlc_decodes_as_uplink() {
        let apdu = cpdlc::build_uplink_unable_for_test();
        let frame = x25_frame(AddressType::GroundIcao, AddressType::Aircraft, &apdu);
        let v = Reassembly::new().decode_atn(&frame, 0.0).unwrap();
        let app = &v["network"]["cotp"]["app"];
        assert_eq!(app["direction"], "uplink");
        assert_eq!(app["pdu"], "send");
        assert_eq!(app["message"]["elements"][0]["element"], "uM0NULL");
    }

    #[test]
    fn aircraft_sent_cpdlc_decodes_as_downlink() {
        let apdu = cpdlc::build_downlink_wilco_for_test();
        let frame = x25_frame(AddressType::Aircraft, AddressType::GroundIcao, &apdu);
        let v = Reassembly::new().decode_atn(&frame, 0.0).unwrap();
        let app = &v["network"]["cotp"]["app"];
        assert_eq!(app["direction"], "downlink");
        assert_eq!(app["message"]["elements"][0]["element"], "dM0NULL");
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

    #[test]
    fn cpdlc_reassembled_across_two_cotp_dt_segments() {
        let apdu = cpdlc::build_downlink_wilco_for_test();
        assert!(apdu.len() >= 2, "need at least two octets to split");
        let split = apdu.len() / 2;
        let s0 = cotp_dt(0x0001, false, 0, &apdu[..split]);
        let s1 = cotp_dt(0x0001, true, 1, &apdu[split..]);
        let mut clnp = ClnpReassembler::new();
        let mut cotp = CotpReassembler::new();
        let v0 = decode_network(&clnp_dt(&s0), true, &mut clnp, &mut cotp, 0.0).unwrap();
        assert_eq!(v0["cotp"]["tpdu"], "DT");
        assert_eq!(v0["cotp"]["tsdu_segment"], true);
        assert!(v0["cotp"].get("app").is_none());
        assert_eq!(v0["cotp"]["tsdu_reassembling"], true);
        let v1 = decode_network(&clnp_dt(&s1), true, &mut clnp, &mut cotp, 1.0).unwrap();
        assert_eq!(v1["cotp"]["tsdu_reassembled"], true);
        let app = &v1["cotp"]["app"];
        assert_eq!(app["application"], "CPDLC");
        assert_eq!(app["pdu"], "send");
        assert_eq!(app["message"]["elements"][0]["element"], "dM0NULL");
    }

    #[test]
    fn single_segment_cotp_still_decodes_inline() {
        let apdu = cpdlc::build_downlink_wilco_for_test();
        let dt = cotp_dt(0x0002, true, 0, &apdu);
        let mut clnp = ClnpReassembler::new();
        let mut cotp = CotpReassembler::new();
        let v = decode_network(&clnp_dt(&dt), true, &mut clnp, &mut cotp, 0.0).unwrap();
        assert_eq!(v["cotp"]["app"]["pdu"], "send");
        assert!(v["cotp"].get("tsdu_reassembled").is_none());
    }
}
