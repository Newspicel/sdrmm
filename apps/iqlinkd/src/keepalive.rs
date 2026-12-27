use std::{io, net::TcpStream, os::fd::AsRawFd};

const IDLE_S: libc::c_int = 4;
const INTERVAL_S: libc::c_int = 2;
const PROBES: libc::c_int = 3;
const TIMEOUT_MS: libc::c_int = 10_000;

const OPTIONS: [(libc::c_int, libc::c_int, libc::c_int); 5] = [
    (libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1),
    (libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, IDLE_S),
    (libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, INTERVAL_S),
    (libc::IPPROTO_TCP, libc::TCP_KEEPCNT, PROBES),
    (libc::IPPROTO_TCP, libc::TCP_USER_TIMEOUT, TIMEOUT_MS),
];

/// Fails reads on `control` about ten seconds after its peer vanished without closing.
pub fn enable(control: &TcpStream) -> io::Result<()> {
    for (level, name, value) in OPTIONS {
        let set = unsafe {
            libc::setsockopt(
                control.as_raw_fd(),
                level,
                name,
                (&raw const value).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if set != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn assert_enabled(control: &TcpStream) {
    for (level, name, wanted) in OPTIONS {
        let mut value: libc::c_int = 0;
        let mut len = size_of::<libc::c_int>() as libc::socklen_t;
        let got = unsafe {
            libc::getsockopt(
                control.as_raw_fd(),
                level,
                name,
                (&raw mut value).cast(),
                &raw mut len,
            )
        };
        assert_eq!(got, 0, "{}", io::Error::last_os_error());
        assert_eq!(value, wanted, "option {name}");
    }
}
