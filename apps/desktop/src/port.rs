use std::{
    fs,
    net::{Ipv4Addr, TcpListener},
    path::Path,
};

/// The port the last run served on, when it is still free, else any port. Chromium keys local
/// storage by origin, port included, so a new port each launch would forget what the UI keeps
/// there.
pub fn pick(file: &Path) -> u16 {
    remembered(file).filter(|port| free(*port)).unwrap_or(0)
}

pub fn remember(file: &Path, port: u16) {
    if let Err(error) = fs::write(file, port.to_string()) {
        tracing::warn!(%error, "the next launch serves on another port");
    }
}

fn remembered(file: &Path) -> Option<u16> {
    fs::read_to_string(file)
        .ok()?
        .trim()
        .parse()
        .ok()
        .filter(|port| *port != 0)
}

fn free(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_port_is_served_on_again_while_it_is_free() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("port");
        assert_eq!(pick(&file), 0);
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        remember(&file, port);
        assert_eq!(pick(&file), port);
    }

    #[test]
    fn a_taken_or_unreadable_port_falls_back_to_any() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("port");
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        remember(&file, taken.local_addr().unwrap().port());
        assert_eq!(pick(&file), 0);
        fs::write(&file, "not a port").unwrap();
        assert_eq!(pick(&file), 0);
    }
}
