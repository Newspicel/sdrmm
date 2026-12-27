use num_complex::Complex;
use sdrmm_decoder::{SymbolTap, Tally};
use sdrmm_dsp::Decimator;
use serde_json::{Value, json};

use super::{
    Scope,
    burst::{AeroBurstDecoder, BurstChannel, BurstEvent},
    cchannel::{CChannelDeframer, CChannelEvent, su_type_name},
    decoder::{INPUT_RATE, front_filter},
    oqpsk::{self, OqpskDemod},
    su::AcarsReader,
};

const VOICE_GAP_SECONDS: f64 = 1.0;

pub(super) struct BurstReceiver {
    front: Decimator,
    channel: Vec<Complex<f32>>,
    decoder: AeroBurstDecoder,
    acars: AcarsReader,
}

impl BurstReceiver {
    pub(super) fn new() -> Self {
        Self {
            front: front_filter(),
            channel: Vec::new(),
            decoder: AeroBurstDecoder::new(),
            acars: AcarsReader::new(),
        }
    }

    /// Makes room for blocks of up to `block` samples, so the first one grows nothing.
    pub(super) fn hold(&mut self, block: usize) {
        self.channel.reserve(block);
    }

    pub(super) fn process(
        &mut self,
        input: &[Complex<f32>],
        losses: &mut Tally,
    ) -> Vec<BurstEvent> {
        self.acars.advance(input.len());
        self.channel.clear();
        self.front.process(input, &mut self.channel);
        let mut events = self.decoder.process(&self.channel, losses);
        for event in &mut events {
            event.acars = event
                .user
                .as_ref()
                .and_then(|user| self.acars.read(&user.data, losses));
        }
        events
    }

    pub(super) fn tap(&self, tap: &mut SymbolTap, scope: &Scope) {
        let (levels, rate) = self.decoder.shown();
        if !levels.is_empty() {
            tap.levels(levels, &[], &scope.binary, f64::from(rate), 0.0);
        }
    }
}

pub(super) fn burst_tag(channel: BurstChannel) -> &'static str {
    match channel {
        BurstChannel::R => "r-channel",
        BurstChannel::T => "t-channel",
    }
}

pub(super) enum CircuitEvent {
    SignalUnit { kind: &'static str, details: Value },
    VoiceStarted,
}

pub(super) struct CircuitReceiver {
    demod: OqpskDemod,
    deframer: CChannelDeframer,
    soft: Vec<(f32, u8)>,
    samples: u64,
    last_voice: Option<u64>,
}

impl CircuitReceiver {
    pub(super) fn new() -> Self {
        Self {
            demod: OqpskDemod::new_c_channel(oqpsk::CHANNEL_RATE_HR),
            deframer: CChannelDeframer::new(),
            soft: Vec::new(),
            samples: 0,
            last_voice: None,
        }
    }

    /// Makes room for blocks of up to `block` samples, so the first one grows nothing.
    pub(super) fn hold(&mut self, block: usize) {
        self.demod.hold(block);
        self.soft.reserve(block);
    }

    pub(super) fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<CircuitEvent>) {
        self.samples += input.len() as u64;
        self.soft.clear();
        self.demod.process(input, &mut self.soft);
        for index in 0..self.soft.len() {
            let (soft, _) = self.soft[index];
            for event in self.deframer.push(soft) {
                if let Some(event) = self.translate(&event) {
                    out.push(event);
                }
            }
        }
    }

    pub(super) fn tap(&self, tap: &mut SymbolTap, scope: &Scope) {
        tap.linear(
            self.demod.points(),
            &scope.qpsk,
            self.demod.symbol_rate(),
            self.demod.frequency_error_hz(),
        );
    }

    fn translate(&mut self, event: &CChannelEvent) -> Option<CircuitEvent> {
        match event {
            CChannelEvent::SignalUnit(su) => Some(CircuitEvent::SignalUnit {
                kind: su_type_name(su[0]),
                details: json!({ "channel": "c-channel", "su": sdrmm_crypto::hex_string(su) }),
            }),
            CChannelEvent::Voice(_) => {
                let gap = (VOICE_GAP_SECONDS * INPUT_RATE) as u64;
                let fresh = self
                    .last_voice
                    .is_none_or(|last| self.samples.saturating_sub(last) > gap);
                self.last_voice = Some(self.samples);
                fresh.then_some(CircuitEvent::VoiceStarted)
            }
        }
    }
}
