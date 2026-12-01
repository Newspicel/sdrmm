use crate::proto::{HEADER_LEN, Header};

pub fn read_packet(bytes: &[u8]) {
    let Some((head, rest)) = bytes.split_first_chunk::<HEADER_LEN>() else {
        return;
    };
    let Some(header) = Header::parse(head) else {
        return;
    };
    let body = &rest[..rest.len().min(header.size - HEADER_LEN)];
    let mut samples = Vec::new();
    header.decode(body, &mut samples);
    assert!(samples.len() <= header.pairs() * 2);
}
