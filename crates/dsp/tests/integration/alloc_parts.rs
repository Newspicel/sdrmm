use sdrmm_dsp::Parts;
use sdrmm_test_support::measure_growth;

#[test]
fn a_parts_store_files_and_releases_in_the_room_it_holds() {
    let mut parts = Parts::holding(256, 16);
    let mut refused = 0;
    let grown = measure_growth(|| {
        for round in 0..64u32 {
            let (a, b) = (parts.open(), parts.open());
            for place in 0..12 {
                refused += u32::from(!parts.file(a, place, &[round as u8; 20]));
                refused += u32::from(!parts.file(b, place, &[!round as u8; 9]));
            }
            assert!(parts.used() <= parts.room());
            parts.release(a);
            parts.release(b);
        }
    });
    assert!(refused > 0, "the store never filled");
    assert!(parts.is_empty());
    assert_eq!(grown, 0);
}
