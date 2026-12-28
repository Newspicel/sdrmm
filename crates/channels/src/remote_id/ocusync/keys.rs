use std::collections::VecDeque;

use sdrmm_crypto::{Aes, Sm2PrivateKey, ctr, hex, sha256};

use super::packet::{Handover, Sealed};
use crate::remote_id::DroneIdKey;

const REMEMBERED: usize = 64;
const MAX_KEYS: usize = 32;
const SESSION_KEY: usize = 16;
const PRIVATE_KEY: usize = 32;

struct Session {
    id: [u8; 4],
    aes: Aes,
}

impl Session {
    fn new(key: &[u8]) -> Option<Self> {
        let digest = sha256(&[key]);
        Some(Self {
            id: *digest.first_chunk()?,
            aes: Aes::new(key)?,
        })
    }
}

/// The keys the operator holds and the session keys drones have handed over since.
#[derive(Default)]
pub(crate) struct Keys {
    private: Vec<Sm2PrivateKey>,
    given: Vec<Session>,
    learned: VecDeque<Session>,
}

impl Keys {
    /// Takes on new settings and keeps what drones have handed over.
    pub(crate) fn set(&mut self, keys: &[DroneIdKey]) -> Result<(), String> {
        if keys.len() > MAX_KEYS {
            return Err(format!("at most {MAX_KEYS} DroneID keys"));
        }
        let (mut private, mut given) = (Vec::new(), Vec::new());
        for text in keys.iter().map(|key| key.key.trim()) {
            if text.is_empty() {
                continue;
            }
            let bytes = hex(text).unwrap_or_default();
            let known = match bytes.len() {
                SESSION_KEY => Session::new(&bytes).map(|session| given.push(session)),
                PRIVATE_KEY => bytes
                    .try_into()
                    .ok()
                    .and_then(Sm2PrivateKey::new)
                    .map(|key| private.push(key)),
                _ => None,
            };
            known.ok_or("a DroneID key is 32 hex digits (session) or 64 (SM2 private)")?;
        }
        self.private = private;
        self.given = given;
        Ok(())
    }

    /// Unwraps the session key a drone hands over, if one of the private keys fits.
    pub(crate) fn learn(&mut self, handover: &Handover<'_>) {
        if self.session(handover.sealed.session).is_some() {
            return;
        }
        let unwrapped = self
            .private
            .iter()
            .find_map(|key| key.unwrap(&handover.wrapped))
            .and_then(|key| Session::new(&key))
            .filter(|session| session.id == handover.sealed.session);
        if let Some(session) = unwrapped {
            if self.learned.len() == REMEMBERED {
                self.learned.pop_front();
            }
            self.learned.push_back(session);
        }
    }

    fn session(&self, id: [u8; 4]) -> Option<&Session> {
        self.given
            .iter()
            .chain(&self.learned)
            .find(|session| session.id == id)
    }

    pub(crate) fn open(&self, sealed: &Sealed<'_>) -> Option<Vec<u8>> {
        let session = self.session(sealed.session)?;
        let mut counter = [0; 16];
        counter[..sealed.nonce.len()].copy_from_slice(&sealed.nonce);
        let mut plain = sealed.data.to_vec();
        ctr(&session.aes, &counter, &mut plain);
        Some(plain)
    }
}
