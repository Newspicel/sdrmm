use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::{DeviceError, lock, net::Endpoint};

type Keys = BTreeMap<String, String>;

/// The keys of servers whose certificate nobody vouches for, trusted on the first connection and
/// held to it afterwards.
#[derive(Clone, Debug, Default)]
pub struct Pins {
    path: Option<PathBuf>,
    held: Arc<Mutex<Keys>>,
}

impl Pins {
    /// Keeps the pins in `path`, so they outlive the program.
    #[must_use]
    pub fn kept_in(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            held: Arc::default(),
        }
    }

    pub(crate) fn of(&self, server: &Endpoint) -> Result<Option<String>, DeviceError> {
        let mut held = lock(&self.held);
        self.refresh(&mut held)?;
        Ok(held.get(&server.authority()).cloned())
    }

    pub(crate) fn keep(&self, server: &Endpoint, pin: &str) -> Result<(), DeviceError> {
        let mut held = lock(&self.held);
        self.refresh(&mut held)?;
        if held.get(&server.authority()).is_some_and(|old| old == pin) {
            return Ok(());
        }
        let mut next = held.clone();
        next.insert(server.authority(), pin.to_string());
        self.store(&next)?;
        *held = next;
        Ok(())
    }

    /// Drops what is known about `server`, so its next certificate is trusted anew.
    pub fn forget(&self, server: &Endpoint) -> Result<(), DeviceError> {
        let mut held = lock(&self.held);
        self.refresh(&mut held)?;
        let mut next = held.clone();
        if next.remove(&server.authority()).is_some() {
            self.store(&next)?;
            *held = next;
        }
        Ok(())
    }

    fn refresh(&self, held: &mut Keys) -> Result<(), DeviceError> {
        if let Some(path) = &self.path {
            *held = read(path)?;
        }
        Ok(())
    }

    fn store(&self, keys: &Keys) -> Result<(), DeviceError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        write(path, keys)
            .map_err(|e| DeviceError::Io(format!("cannot write {}: {e}", path.display())))
    }
}

/// A file this cannot read is an error and not an empty list, which would trust anyone again.
fn read(path: &Path) -> Result<Keys, DeviceError> {
    let unreadable =
        |why: String| DeviceError::Io(format!("cannot read {}: {why}", path.display()));
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Keys::new()),
        Err(e) => return Err(unreadable(e.to_string())),
    };
    text.lines()
        .map(|line| {
            line.split_once(' ')
                .filter(|(_, pin)| sdrmm_wire::phone::valid_pin(pin))
                .map(|(server, pin)| (server.to_string(), pin.to_string()))
                .ok_or_else(|| unreadable(format!("{line:?} is not a server and its key")))
        })
        .collect()
}

fn write(path: &Path, keys: &Keys) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text: String = keys
        .iter()
        .flat_map(|(server, pin)| [server.as_str(), " ", pin.as_str(), "\n"])
        .collect();
    let fresh = path.with_extension("new");
    std::fs::write(&fresh, text)?;
    std::fs::rename(&fresh, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "aa";
    const SECOND: &str = "bb";

    fn pin(byte: &str) -> String {
        byte.repeat(32)
    }

    fn server(host: &str) -> Endpoint {
        Endpoint::parse(host, 5454).expect("parses")
    }

    #[test]
    fn a_kept_pin_outlives_the_program_and_a_forgotten_one_does_not() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("new").join("pins");
        let pins = Pins::kept_in(path.clone());
        assert_eq!(pins.of(&server("a.local")).expect("reads"), None);
        pins.keep(&server("a.local"), &pin(FIRST)).expect("kept");
        pins.keep(&server("[::1]"), &pin(SECOND)).expect("kept");

        let again = Pins::kept_in(path.clone());
        assert_eq!(
            again.of(&server("a.local")).expect("reads"),
            Some(pin(FIRST))
        );
        assert_eq!(
            again.of(&server("[::1]")).expect("reads"),
            Some(pin(SECOND))
        );
        again.forget(&server("a.local")).expect("forgotten");
        assert_eq!(
            Pins::kept_in(path).of(&server("a.local")).expect("reads"),
            None
        );
    }

    #[test]
    fn a_damaged_file_trusts_nobody() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("pins");
        std::fs::write(&path, "a.local:5454 aaaa\n").expect("written");
        let pins = Pins::kept_in(path);
        assert!(pins.of(&server("a.local")).is_err());
        assert!(pins.keep(&server("a.local"), &pin(FIRST)).is_err());
    }
}
