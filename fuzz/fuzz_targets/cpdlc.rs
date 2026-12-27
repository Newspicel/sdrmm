#![no_main]

use libfuzzer_sys::fuzz_target;
use sdrmm_aviation::cpdlc::{atn, fans};

fuzz_target!(|data: &[u8]| {
    let Some((&direction, body)) = data.split_first() else {
        return;
    };
    let _ = serde_json::to_value(fans::decode(body, direction & 1 == 1));
    let air = match direction % 3 {
        0 => None,
        1 => Some(true),
        _ => Some(false),
    };
    let _ = atn::parse(body, air);
});
