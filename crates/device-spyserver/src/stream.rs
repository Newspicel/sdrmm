use std::{
    cell::Cell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

use num_complex::Complex;
use sdrmm_device::{
    Block, BlockPool, CaptureStream, Loss, Next, OutsideTuning, Sample, SampleConverter,
    SequenceGap, Sequenced, StreamFailure, lock,
    net::{Connection, Read, SocketStop},
};

use crate::proto::{
    ClientSync, HEADER_LEN, IqFormat, MSG_CLIENT_SYNC, MessageHeader, STREAM_TYPE_IQ,
};

const MAX_DIGITAL_GAIN_DB: u16 = 96;

#[derive(Clone, Debug, Default)]
pub(crate) struct Coding(Arc<AtomicU32>);

impl Coding {
    fn publish(&self, format: IqFormat, gain_db: u16) {
        self.0.store(
            format.code() | (u32::from(gain_db) << 16),
            Ordering::Relaxed,
        );
    }

    fn read(&self) -> (IqFormat, u16) {
        let word = self.0.load(Ordering::Relaxed);
        let format = match word & 0xFFFF {
            1 => IqFormat::Uint8,
            4 => IqFormat::Float32,
            _ => IqFormat::Int16,
        };
        (format, ((word >> 16) as u16).min(MAX_DIGITAL_GAIN_DB))
    }
}

fn scale(gain_db: u16) -> f32 {
    1.0 / 10f32.powf(f32::from(gain_db) / 20.0)
}

#[derive(Debug)]
pub(crate) struct SpyConverter {
    coding: Coding,
    out: Vec<Sample>,
}

impl SpyConverter {
    pub(crate) fn new(coding: Coding) -> Self {
        Self {
            coding,
            out: Vec::new(),
        }
    }
}

impl SampleConverter for SpyConverter {
    fn convert(&mut self, bytes: &[u8]) -> &[Sample] {
        let (format, gain_db) = self.coding.read();
        self.out.clear();
        self.out.reserve(bytes.len() / format.sample_bytes());
        match format {
            IqFormat::Uint8 => {
                let scale = scale(gain_db) / 128.0;
                let level = |code: u8| (f32::from(code) - 128.0) * scale;
                let (pairs, _) = bytes.as_chunks::<2>();
                self.out
                    .extend(pairs.iter().map(|&[i, q]| Complex::new(level(i), level(q))));
            }
            IqFormat::Int16 => {
                let scale = scale(gain_db) / 32_768.0;
                let (pairs, _) = bytes.as_chunks::<4>();
                self.out.extend(pairs.iter().map(|iq| {
                    Complex::new(
                        f32::from(i16::from_le_bytes([iq[0], iq[1]])) * scale,
                        f32::from(i16::from_le_bytes([iq[2], iq[3]])) * scale,
                    )
                }));
            }
            IqFormat::Float32 => {
                let scale = scale(gain_db);
                let (pairs, _) = bytes.as_chunks::<8>();
                self.out.extend(pairs.iter().map(|iq| {
                    Complex::new(
                        f32::from_le_bytes([iq[0], iq[1], iq[2], iq[3]]) * scale,
                        f32::from_le_bytes([iq[4], iq[5], iq[6], iq[7]]) * scale,
                    )
                }));
            }
        }
        &self.out
    }

    fn reset(&mut self) {}
}

/// What the server said about this client while it streams.
#[derive(Debug, Default)]
pub(crate) struct Heard {
    pub(crate) outside: OutsideTuning,
    pub(crate) sync: Option<ClientSync>,
}

impl Heard {
    fn note(&mut self, body: &[u8]) {
        match ClientSync::parse(body) {
            Ok(sync) => {
                self.outside.report_center(f64::from(sync.iq_center_hz));
                self.sync = Some(sync);
            }
            Err(error) => tracing::warn!(%error, "skipping a client sync"),
        }
    }
}

#[derive(Debug)]
enum Phase {
    Header {
        bytes: [u8; HEADER_LEN],
        got: usize,
    },
    Body {
        header: MessageHeader,
        block: Block,
        got: usize,
    },
}

impl Phase {
    fn header() -> Self {
        Self::Header {
            bytes: [0u8; HEADER_LEN],
            got: 0,
        }
    }
}

/// Messages the server skipped before the one numbered `number`.
fn skipped(sequence: &mut SequenceGap<u32>, number: u32) -> u64 {
    match sequence.place(number, 1) {
        Sequenced::Skipped(messages) => messages,
        _ => 0,
    }
}

#[derive(Debug)]
pub(crate) struct SpyStream {
    connection: Arc<Connection>,
    pool: BlockPool,
    coding: Coding,
    warned: AtomicBool,
    phase: Mutex<Phase>,
    sequence: Cell<SequenceGap<u32>>,
    skipped: Cell<u64>,
    heard: Arc<Mutex<Heard>>,
}

impl SpyStream {
    pub(crate) fn new(
        connection: Arc<Connection>,
        pool: BlockPool,
        coding: Coding,
        heard: Arc<Mutex<Heard>>,
    ) -> Self {
        Self {
            connection,
            pool,
            coding,
            warned: AtomicBool::new(false),
            phase: Mutex::new(Phase::header()),
            sequence: Cell::new(SequenceGap::ordered()),
            skipped: Cell::new(0),
            heard,
        }
    }

    fn count_skipped(&self, header: &MessageHeader) {
        if !header.sequenced() {
            return;
        }
        let mut sequence = self.sequence.get();
        let messages = skipped(&mut sequence, header.sequence);
        self.sequence.set(sequence);
        self.skipped
            .set(self.skipped.get().saturating_add(messages));
    }
}

impl CaptureStream for SpyStream {
    type Block = Block;
    type Stop = SocketStop;

    fn stop_handle(&self) -> SocketStop {
        self.connection.stop_handle()
    }

    fn next_block(&self, timeout: Duration) -> Next<Block> {
        let mut phase = lock(&self.phase);
        match &mut *phase {
            Phase::Header { bytes, got } => {
                match self.connection.read(&mut bytes[*got..], timeout) {
                    Read::Got(n) => *got += n,
                    Read::Idle => return Next::Idle,
                    Read::Ended => return Next::Ended,
                }
                if *got < HEADER_LEN {
                    return Next::Idle;
                }
                let header = match MessageHeader::parse(bytes) {
                    Ok(header) => header,
                    Err(e) => {
                        self.connection.fail(e.to_string());
                        return Next::Ended;
                    }
                };
                self.count_skipped(&header);
                *phase = if header.body_size == 0 {
                    Phase::header()
                } else {
                    Phase::Body {
                        header,
                        block: self.pool.take(header.body_size as usize),
                        got: 0,
                    }
                };
                Next::Idle
            }
            Phase::Body { header, block, got } => {
                match self
                    .connection
                    .read(&mut block.bytes_mut()[*got..], timeout)
                {
                    Read::Got(n) => *got += n,
                    Read::Idle => return Next::Idle,
                    Read::Ended => return Next::Ended,
                }
                if *got < block.len() {
                    return Next::Idle;
                }
                if header.kind == MSG_CLIENT_SYNC {
                    lock(&self.heard).note(block);
                }
                let format = (header.stream_type == STREAM_TYPE_IQ)
                    .then(|| IqFormat::from_message_type(header.kind))
                    .flatten();
                match format {
                    Some(format) => self.coding.publish(format, header.flags),
                    None if header.stream_type == STREAM_TYPE_IQ
                        && !self.warned.swap(true, Ordering::Relaxed) =>
                    {
                        tracing::warn!(
                            message_type = header.kind,
                            "SpyServer is sending IQ in a format SDRmm cannot decode; skipping it"
                        );
                    }
                    None => {}
                }
                let iq = format.is_some();
                let Phase::Body { block, .. } = std::mem::replace(&mut *phase, Phase::header())
                else {
                    unreachable!("the phase was matched as a body")
                };
                if iq { Next::Block(block) } else { Next::Idle }
            }
        }
    }

    fn loss(&self, _block: &Block, _bytes_per_sample: u64) -> Loss {
        Loss::transfers(self.skipped.take())
    }

    fn failure(&self) -> StreamFailure {
        self.connection.failure()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converted(format: IqFormat, gain_db: u16, bytes: &[u8]) -> Vec<Sample> {
        let coding = Coding::default();
        coding.publish(format, gain_db);
        SpyConverter::new(coding).convert(bytes).to_vec()
    }

    #[test]
    fn uint8_is_offset_binary_around_128() {
        let samples = converted(IqFormat::Uint8, 0, &[128, 255, 0, 128]);
        assert_eq!(samples.len(), 2);
        assert!((samples[0].re - 0.0).abs() < 1e-6);
        assert!((samples[0].im - 0.9921875).abs() < 1e-6);
        assert!((samples[1].re + 1.0).abs() < 1e-6);
    }

    #[test]
    fn every_uint8_code_converts_as_the_former_table_did() {
        let codes: Vec<u8> = (0..=255u8).collect();
        for gain_db in [0, 6, 17] {
            let scale = scale(gain_db) / 128.0;
            let samples = converted(IqFormat::Uint8, gain_db, &codes);
            for (pair, sample) in codes.as_chunks::<2>().0.iter().zip(samples) {
                let [i, q] = pair.map(|code| ((f32::from(code) - 128.0) * scale).to_bits());
                assert_eq!((sample.re.to_bits(), sample.im.to_bits()), (i, q));
            }
        }
    }

    #[test]
    fn int16_and_float_reach_the_same_full_scale() {
        let int16 = converted(IqFormat::Int16, 0, &16_384i16.to_le_bytes().repeat(2));
        assert!((int16[0].re - 0.5).abs() < 1e-6);
        assert!((int16[0].im - 0.5).abs() < 1e-6);
        let float = converted(IqFormat::Float32, 0, &0.5f32.to_le_bytes().repeat(2));
        assert!((float[0].re - 0.5).abs() < 1e-6);
    }

    #[test]
    fn the_servers_digital_gain_is_divided_back_out() {
        let plain = converted(IqFormat::Int16, 0, &16_384i16.to_le_bytes().repeat(2));
        let scaled = converted(IqFormat::Int16, 6, &16_384i16.to_le_bytes().repeat(2));
        assert!(scaled[0].re < plain[0].re);
        assert!((scaled[0].re - plain[0].re / 10f32.powf(0.3)).abs() < 1e-6);

        let plain = converted(IqFormat::Uint8, 0, &[255, 128]);
        let scaled = converted(IqFormat::Uint8, 6, &[255, 128]);
        assert!((scaled[0].re - plain[0].re / 10f32.powf(0.3)).abs() < 1e-6);
    }

    #[test]
    fn an_absurd_digital_gain_is_clamped_rather_than_believed() {
        let samples = converted(
            IqFormat::Int16,
            u16::MAX,
            &16_384i16.to_le_bytes().repeat(2),
        );
        assert!(samples[0].re > 0.0, "clamped to something representable");
    }

    #[test]
    fn a_body_that_ends_mid_sample_yields_only_whole_ones() {
        assert_eq!(converted(IqFormat::Uint8, 0, &[128, 200, 64]).len(), 1);
        assert_eq!(converted(IqFormat::Int16, 0, &[0, 1, 2]).len(), 0);
    }

    fn after(first: u32, number: u32) -> u64 {
        let mut sequence = SequenceGap::ordered();
        skipped(&mut sequence, first);
        skipped(&mut sequence, number)
    }

    #[test]
    fn a_gap_in_the_sequence_counts_the_messages_skipped() {
        assert_eq!(
            skipped(&mut SequenceGap::ordered(), 9),
            0,
            "nothing before the first message"
        );
        assert_eq!(after(4, 5), 0);
        assert_eq!(after(4, 8), 3);
        assert_eq!(after(u32::MAX, 1), 1, "the count wraps");
    }

    #[test]
    fn a_sequence_that_restarts_or_repeats_is_not_a_loss() {
        assert_eq!(after(500, 0), 0);
        assert_eq!(after(7, 7), 0);
    }

    #[test]
    fn the_output_buffer_is_reused_across_blocks() {
        let coding = Coding::default();
        coding.publish(IqFormat::Int16, 0);
        let mut converter = SpyConverter::new(coding);
        let block = vec![0u8; 4096];
        let first = converter.convert(&block).as_ptr();
        assert_eq!(
            converter.convert(&block).as_ptr(),
            first,
            "the capture thread must not allocate per block"
        );
    }
}
