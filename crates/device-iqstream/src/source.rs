use std::{
    fmt,
    net::{IpAddr, SocketAddr},
};

use sdrmm_device::{DeviceError, net::Endpoint};

use crate::proto::{Coding, DEFAULT_PORT};

const UDP: &str = "udp://";
const TCP: &str = "tcp://";
/// The address field of the app drops a scheme, so UDP is also asked for behind the address.
const UDP_FLAG: &str = "udp";
const MIN_RATE: u32 = 1_000;
const MAX_RATE: u32 = 100_000_000;

/// Who starts the stream: this end dials the sender, or listens for its datagrams.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Transport {
    Tcp,
    Udp,
}

/// A stream without a header, which says nothing about itself: the operator names its samples,
/// its rate and the bytes to leave out in front of the connection or of every datagram.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Bare {
    pub coding: Coding,
    pub rate: u32,
    pub skip: u16,
}

/// Where a stream comes from, as the address field spells it: `host:port`,
/// `address:port?udp`, and `?samples=cs16&rate=2000000&skip=12` behind either for a stream
/// without a header. `udp://address:port` says the same as `?udp`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Source {
    pub transport: Transport,
    pub endpoint: Endpoint,
    pub bare: Option<Bare>,
}

fn scheme(key: &str) -> (Transport, &str) {
    let cut = |scheme: &str| {
        key.get(..scheme.len())
            .filter(|head| head.eq_ignore_ascii_case(scheme))
            .map(|_| &key[scheme.len()..])
    };
    match (cut(UDP), cut(TCP)) {
        (Some(rest), _) => (Transport::Udp, rest),
        (None, Some(rest)) => (Transport::Tcp, rest),
        (None, None) => (Transport::Tcp, key),
    }
}

fn query(text: &str) -> Result<(bool, Option<Bare>), String> {
    let (flags, named): (Vec<&str>, Vec<&str>) = text
        .split('&')
        .filter(|part| !part.is_empty())
        .partition(|part| part.eq_ignore_ascii_case(UDP_FLAG));
    let bare = if named.is_empty() {
        None
    } else {
        Some(bare(&named)?)
    };
    Ok((!flags.is_empty(), bare))
}

fn bare(parts: &[&str]) -> Result<Bare, String> {
    let mut coding = None;
    let mut rate = None;
    let mut skip = 0;
    for part in parts {
        let (name, value) = part
            .split_once('=')
            .ok_or_else(|| format!("{part}: expected name=value"))?;
        match name {
            "samples" => {
                coding = Some(Coding::named(value).ok_or_else(|| {
                    format!("samples={value}: cu8, cs8, cs16, cs16be, cf32 or cf32be")
                })?);
            }
            "rate" => {
                rate = value
                    .parse::<u32>()
                    .ok()
                    .filter(|rate| (MIN_RATE..=MAX_RATE).contains(rate));
                if rate.is_none() {
                    return Err(format!("rate={value}: {MIN_RATE} to {MAX_RATE} Hz"));
                }
            }
            "skip" => {
                skip = value
                    .parse()
                    .map_err(|_| format!("skip={value}: 0 to 65535 bytes"))?;
            }
            _ => return Err(format!("{name}: samples, rate or skip")),
        }
    }
    match (coding, rate) {
        (Some(coding), Some(rate)) => Ok(Bare { coding, rate, skip }),
        _ => Err("a stream without a header needs samples and rate".to_string()),
    }
}

impl Source {
    pub fn parse(key: &str) -> Result<Self, DeviceError> {
        let refused = |why: String| DeviceError::NotFound(format!("{key}: {why}"));
        let (scheme, rest) = scheme(key.trim());
        let (address, behind) = rest.split_once('?').unwrap_or((rest, ""));
        let (udp, bare) = query(behind).map_err(refused)?;
        let transport = if udp { Transport::Udp } else { scheme };
        let source = Self {
            transport,
            endpoint: Endpoint::parse(address.trim_end_matches('/'), DEFAULT_PORT)?,
            bare,
        };
        if transport == Transport::Udp {
            source.listen_at()?;
        }
        Ok(source)
    }

    /// The local address a UDP stream is heard on.
    pub fn listen_at(&self) -> Result<SocketAddr, DeviceError> {
        let ip: IpAddr = self.endpoint.host().parse().map_err(|_| {
            DeviceError::NotFound(format!(
                "{self}: UDP listens on 0.0.0.0, an address of this computer or a multicast group"
            ))
        })?;
        Ok(SocketAddr::new(ip, self.endpoint.port()))
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut behind = Vec::new();
        if self.transport == Transport::Udp {
            behind.push(UDP_FLAG.to_string());
        }
        if let Some(bare) = self.bare {
            behind.push(format!("samples={}", bare.coding.name()));
            behind.push(format!("rate={}", bare.rate));
            if bare.skip > 0 {
                behind.push(format!("skip={}", bare.skip));
            }
        }
        write!(f, "{}", self.endpoint)?;
        if !behind.is_empty() {
            write!(f, "?{}", behind.join("&"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spelled(key: &str) -> String {
        Source::parse(key).expect("parses").to_string()
    }

    #[test]
    fn a_bare_address_is_a_tcp_stream_with_a_header_on_the_default_port() {
        let source = Source::parse("Radio.local").expect("parses");
        assert_eq!(source.transport, Transport::Tcp);
        assert_eq!(source.bare, None);
        assert_eq!(source.to_string(), "radio.local:12000");
        assert_eq!(spelled("tcp://radio.local:12001/"), "radio.local:12001");
    }

    #[test]
    fn udp_names_the_local_address_it_listens_on() {
        let source = Source::parse("0.0.0.0:12001?udp").expect("parses");
        assert_eq!(source.transport, Transport::Udp);
        assert_eq!(source.to_string(), "0.0.0.0:12001?udp");
        assert_eq!(
            Source::parse("UDP://0.0.0.0:12001").expect("parses"),
            source
        );
        assert_eq!(
            source.listen_at().expect("an address"),
            "0.0.0.0:12001".parse().expect("valid")
        );
        assert_eq!(spelled("239.1.2.3?udp"), "239.1.2.3:12000?udp");
        assert_eq!(spelled("udp://[::]:9000"), "[::]:9000?udp");
        assert!(Source::parse("radio.local:12001?udp").is_err());
    }

    #[test]
    fn a_stream_without_a_header_carries_its_samples_and_rate_in_the_address() {
        let source = Source::parse("10.0.0.5:5000?rate=2000000&samples=cs16&skip=12").expect("ok");
        assert_eq!(
            source.bare,
            Some(Bare {
                coding: Coding::Cs16,
                rate: 2_000_000,
                skip: 12,
            })
        );
        assert_eq!(
            source.to_string(),
            "10.0.0.5:5000?samples=cs16&rate=2000000&skip=12"
        );
        assert_eq!(
            spelled("0.0.0.0:7000?samples=cu8&rate=250000&udp"),
            "0.0.0.0:7000?udp&samples=cu8&rate=250000"
        );
    }

    #[test]
    fn two_spellings_of_one_stream_are_one_source() {
        assert_eq!(
            Source::parse("HOST:12000?samples=cf32&rate=48000&skip=0").expect("ok"),
            Source::parse("host?rate=48000&samples=cf32").expect("ok")
        );
    }

    #[test]
    fn what_cannot_be_a_stream_is_refused_with_the_reason() {
        for (key, reason) in [
            ("host?samples=cs16", "needs samples and rate"),
            ("host?rate=48000", "needs samples and rate"),
            ("host?samples=cs24&rate=48000", "cu8, cs8"),
            ("host?samples=cs16&rate=12", "1000 to 100000000"),
            ("host?samples=cs16&rate=48000&skip=70000", "0 to 65535"),
            (
                "host?samples=cs16&rate=48000&gain=3",
                "samples, rate or skip",
            ),
            ("host?samples", "name=value"),
            ("host:port", "port"),
        ] {
            let refused = Source::parse(key).expect_err(key).to_string();
            assert!(refused.contains(reason), "{key}: {refused}");
        }
    }
}
