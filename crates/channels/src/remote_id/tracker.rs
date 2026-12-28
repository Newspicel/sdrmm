use sdrmm_decoder::Tally;
use std::collections::VecDeque;

use crate::remote_id::RemoteIdFrame;

use crate::remote_id::RemoteIdMessage;

use crate::remote_id::RemoteIdPhy;

use crate::remote_id::RemoteIdTransport;

use super::odid;

const REMEMBERED: usize = 256;
/// An address as text: six bytes in hex, a colon between each.
const ADDRESS_ROOM: usize = 17;
/// A UAS ID as text, every byte of it at its longest.
const ID_ROOM: usize = 3 * odid::ID_SIZE;

/// Text kept in place, cut at `N` bytes.
#[derive(Clone, Copy)]
struct Kept<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Kept<N> {
    fn of(text: &str) -> Self {
        let len = text.floor_char_boundary(N);
        let mut bytes = [0; N];
        bytes[..len].copy_from_slice(&text.as_bytes()[..len]);
        Self { bytes, len }
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

pub(crate) struct Heard<'a> {
    pub transport: RemoteIdTransport,
    pub phy: RemoteIdPhy,
    pub address: String,
    pub channel: Option<u8>,
    pub counter: Option<u8>,
    pub ssid: Option<String>,
    pub level_dbfs: f32,
    pub payload: &'a [u8],
}

/// The UAS ID each address last sent, with room for all it remembers from the start.
pub(crate) struct Tracker {
    ids: VecDeque<(Kept<ADDRESS_ROOM>, Kept<ID_ROOM>)>,
    pub(crate) lost: Tally,
}

impl Default for Tracker {
    fn default() -> Self {
        Self {
            ids: VecDeque::with_capacity(REMEMBERED),
            lost: Tally::default(),
        }
    }
}

impl Tracker {
    pub(crate) fn refuse(&mut self) {
        self.lost.reject(1);
    }

    pub(crate) fn frame(&mut self, heard: Heard<'_>) -> Option<RemoteIdFrame> {
        let Ok(messages) = odid::parse(heard.payload) else {
            self.lost.reject(1);
            return None;
        };
        let uas_id = match odid::uas_id(&messages) {
            Some(id) => {
                self.remember(&heard.address, &id);
                Some(id)
            }
            None => self.recall(&heard.address),
        };
        Some(RemoteIdFrame {
            transport: heard.transport,
            phy: heard.phy,
            address: heard.address,
            channel: heard.channel,
            counter: heard.counter,
            uas_id,
            ssid: heard.ssid,
            level_dbfs: heard.level_dbfs,
            messages,
            dji: None,
        })
    }

    pub(crate) fn direct(
        &mut self,
        heard: Heard<'_>,
        messages: Vec<RemoteIdMessage>,
    ) -> RemoteIdFrame {
        let uas_id = odid::uas_id(&messages);
        if let Some(id) = &uas_id {
            self.remember(&heard.address, id);
        }
        RemoteIdFrame {
            transport: heard.transport,
            phy: heard.phy,
            address: heard.address,
            channel: heard.channel,
            counter: heard.counter,
            uas_id,
            ssid: heard.ssid,
            level_dbfs: heard.level_dbfs,
            messages,
            dji: None,
        }
    }

    fn remember(&mut self, address: &str, id: &str) {
        if let Some(index) = self
            .ids
            .iter()
            .position(|(known, _)| known.text() == address)
        {
            self.ids.remove(index);
        }
        if self.ids.len() == REMEMBERED {
            self.ids.pop_front();
        }
        self.ids.push_back((Kept::of(address), Kept::of(id)));
    }

    fn recall(&self, address: &str) -> Option<String> {
        self.ids
            .iter()
            .rev()
            .find(|(known, _)| known.text() == address)
            .map(|(_, id)| id.text().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(index: usize) -> String {
        format!("00:00:00:00:{:02X}:{:02X}", index >> 8, index & 0xFF)
    }

    #[test]
    fn remembering_takes_no_memory() {
        let mut tracker = Tracker::default();
        let addresses: Vec<String> = (0..=REMEMBERED).map(address).collect();
        let id = "é".repeat(odid::ID_SIZE);
        sdrmm_test_support::assert_no_alloc("an address remembered", || {
            for address in &addresses {
                tracker.remember(address, &id);
            }
        });
        assert_eq!(tracker.recall(&addresses[0]), None);
        assert_eq!(tracker.recall(&addresses[REMEMBERED]), Some(id));
    }

    #[test]
    fn an_address_keeps_only_its_last_id() {
        let mut tracker = Tracker::default();
        tracker.remember(&address(1), "FIRST");
        tracker.remember(&address(1), "SECOND");
        assert_eq!(tracker.recall(&address(1)).as_deref(), Some("SECOND"));
        assert_eq!(tracker.ids.len(), 1);
    }
}
