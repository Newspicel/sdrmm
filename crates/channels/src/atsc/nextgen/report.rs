//! What the receiver tells the face: lock, signal quality, the waveform and PLP found.

use std::f64::consts::TAU;

use sdrmm_decoder::{SymbolTap, broadcast::BroadcastStatus};

use super::Receiver;

impl Receiver {
    /// Hands each IPv4 packet decoded so far to `each`, with the PLP that carried it.
    pub fn drain_datagrams(&mut self, each: impl FnMut(Option<u8>, &[u8])) {
        self.plp.drain_datagrams(each);
    }

    pub fn request_tap(&mut self) {
        self.plp.request_tap();
    }

    pub fn tap(&mut self, out: &mut SymbolTap, rate: f64) {
        self.plp
            .tap(out, rate, self.stream.frequency() * rate / TAU);
    }

    /// Signal to noise ratio: the PLP's cells once it decodes, the pilots before.
    fn snr_db(&self) -> f32 {
        self.plp
            .mer_db()
            .unwrap_or_else(|| -10.0 * self.equalizer.noise().max(1e-6).log10())
    }

    #[must_use]
    pub fn status(&self, rate: f64) -> BroadcastStatus {
        let plp = self.plp.report();
        BroadcastStatus {
            locked: self.locked,
            snr_db: if self.frames > 0 { self.snr_db() } else { 0.0 },
            frequency_error_hz: (self.stream.frequency() * rate / TAU) as f32,
            code_rate: self.waveform().map(|waveform| match plp.label {
                Some(label) => format!("{waveform} {label}"),
                None => waveform,
            }),
            frames_ok: plp.ok,
            frames_bad: plp.bad.saturating_add(self.errors),
            bit_error_rate: plp.bit_error_rate,
            data_error: self.last_error.map(|error| error.to_string()).or(plp.error),
            ..BroadcastStatus::default()
        }
    }

    /// The first subframe's FFT and guard interval, as `16K G4 768` reads.
    fn waveform(&self) -> Option<String> {
        let first = self.basic?.first;
        Some(format!(
            "{}K GI {}",
            first.fft.points() / 1024,
            first.guard.samples()
        ))
    }
}
