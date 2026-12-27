#![no_main]

use libfuzzer_sys::fuzz_target;
use sdrmm_aviation::acars::{block, decode};

fuzz_target!(|data: &[u8]| {
    if let Some(parsed) = block::parse(data) {
        let _ = serde_json::to_value(&parsed);
    }
    let Some((&[direction, first, second], text)) = data.split_first_chunk() else {
        return;
    };
    let ascii = |byte: u8| char::from(byte & 0x7F);
    let label: String = [first, second].into_iter().map(ascii).collect();
    let text: String = text.iter().copied().map(ascii).collect();
    let decoded = decode(&label, &text, direction & 1 == 1);
    if let Some(at) = decoded.position {
        assert!(
            (-90.0..=90.0).contains(&at.latitude) && (-180.0..=180.0).contains(&at.longitude),
            "label {label} placed an aircraft off the globe: {at:?}"
        );
    }
    let _ = serde_json::to_value(&decoded);
});
