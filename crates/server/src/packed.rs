use std::io::{Read, Write};

use axum::http::{HeaderMap, header};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};

macro_rules! packed_data {
    ($name:literal) => {
        include_bytes!(concat!(env!("OUT_DIR"), "/data/", $name, ".gz"))
    };
}

pub(crate) use packed_data;

pub(crate) fn inflate(gzipped: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    GzDecoder::new(gzipped).read_to_end(&mut raw)?;
    Ok(raw)
}

pub(crate) fn deflate(raw: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::default());
    packed.write_all(raw)?;
    packed.finish()
}

/// Whether the client takes a gzipped body.
pub(crate) fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|coding| {
            let mut parts = coding.split(';').map(str::trim);
            let name = parts.next().unwrap_or_default();
            let refused = parts.any(|param| {
                param
                    .strip_prefix("q=")
                    .and_then(|q| q.parse::<f32>().ok())
                    .is_some_and(|q| q == 0.0)
            });
            (name.eq_ignore_ascii_case("gzip") || name == "*") && !refused
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_data_round_trips_to_the_committed_file() {
        let committed = include_bytes!("../data/bandplan/world.json");
        let unpacked = inflate(packed_data!("bandplan/world.json")).expect("inflate");
        assert_eq!(unpacked, committed);
    }

    fn with_accept(value: &'static str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT_ENCODING,
            axum::http::HeaderValue::from_static(value),
        );
        headers
    }

    #[test]
    fn gzip_is_accepted_only_when_offered() {
        assert!(accepts_gzip(&with_accept("gzip, deflate, br")));
        assert!(accepts_gzip(&with_accept("br;q=1.0, GZIP;q=0.5")));
        assert!(accepts_gzip(&with_accept("*")));
        assert!(!accepts_gzip(&with_accept("br, deflate")));
        assert!(!accepts_gzip(&with_accept("gzip;q=0")));
        assert!(!accepts_gzip(&HeaderMap::new()));
    }

    #[test]
    fn corrupt_input_is_an_error() {
        assert!(inflate(b"not gzip").is_err());
    }
}
