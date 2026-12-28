mod keys;
mod packet;

use sdrmm_decoder::SymbolTap;
use sdrmm_modem::ocusync as phy;
use sdrmm_modem::wifi::{Grids, Points};
use sdrmm_wire::DecoderEvent;

pub(crate) use self::keys::Keys;
use self::packet::{FLIGHT, PURPOSE, Packet, Sealed};
use super::{
    DjiDetails, DroneIdSeal, RemoteIdFrame, RemoteIdPhy, RemoteIdTransport,
    dji::{self, Flags, Report},
    tracker::{Heard, Tracker},
};

pub(crate) struct Events<'a> {
    pub tracker: &'a mut Tracker,
    pub out: &'a mut Vec<DecoderEvent>,
    pub keys: &'a mut Keys,
    pub frequency_hz: f64,
    pub tap: &'a mut SymbolTap,
    pub grids: &'a Grids,
}

impl phy::Sink for Events<'_> {
    fn frame(&mut self, frame: phy::Frame<'_>) {
        let Some((session, report)) = packet::read(frame.payload).and_then(|p| self.report(&p))
        else {
            self.tracker.refuse();
            return;
        };
        let heard = Heard {
            transport: RemoteIdTransport::OcuSync,
            phy: RemoteIdPhy::Ofdm,
            address: session.unwrap_or_default(),
            channel: None,
            counter: None,
            ssid: None,
            level_dbfs: frame.level_dbfs,
            payload: &[],
        };
        let event = RemoteIdFrame {
            dji: Some(DjiDetails {
                frequency_hz: Some(self.frequency_hz),
                ..report.details
            }),
            ..self.tracker.direct(heard, report.messages)
        };
        self.out.push(DecoderEvent::of(&event));
    }

    fn points(&mut self, points: Points<'_>) {
        self.tap.carriers(
            points.symbols,
            self.grids.table(points.grid),
            points.rate_hz,
            points.offset_hz,
        );
    }
}

impl Events<'_> {
    /// The session a packet names, if it is encrypted, and what it says.
    fn report(&mut self, packet: &Packet<'_>) -> Option<(Option<String>, Report)> {
        match packet {
            Packet::Plain(content) => Some((None, record(content)?)),
            Packet::Sealed(sealed) => self.open(sealed, record),
            Packet::Handover(handover) => {
                self.keys.learn(handover);
                self.open(&handover.sealed, |plain| {
                    dji::introduction(plain.first_chunk()?)
                })
            }
        }
    }

    fn open(
        &self,
        sealed: &Sealed<'_>,
        read: impl Fn(&[u8]) -> Option<Report>,
    ) -> Option<(Option<String>, Report)> {
        let (seal, report) = match self.keys.open(sealed) {
            Some(plain) => (DroneIdSeal::Opened, read(&plain)?),
            None => (
                DroneIdSeal::Locked,
                Report {
                    messages: Vec::new(),
                    details: DjiDetails::default(),
                },
            ),
        };
        let details = DjiDetails {
            seal: Some(seal),
            ..report.details
        };
        let session = sdrmm_crypto::hex_string(&sealed.session);
        Some((Some(session), Report { details, ..report }))
    }
}

/// A record in the clear, from its type byte on.
fn record(content: &[u8]) -> Option<Report> {
    match content {
        [FLIGHT, version, body @ ..] => dji::flight(*version, body, Flags::Trusted),
        [PURPOSE, body @ ..] => dji::purpose(body),
        _ => None,
    }
}

#[cfg(any(test, feature = "synth"))]
pub mod build;

#[cfg(test)]
mod tests;
