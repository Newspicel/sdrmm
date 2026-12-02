use super::*;
use sdrmm_modem::atsc3::signalling::{Core, Subslicing};

fn plp(start: u32, size: u32, slicing: Option<Subslicing>) -> Plp {
    Plp {
        start,
        size,
        core: Some(Core {
            subslicing: slicing,
            ..Core::default()
        }),
        ..Plp::default()
    }
}

#[test]
fn a_plain_plp_is_one_span() {
    let plp = plp(100, 50, None);
    assert_eq!(overlap(&plp, 0..120).collect::<Vec<_>>(), vec![100..120]);
    assert_eq!(overlap(&plp, 120..400).collect::<Vec<_>>(), vec![120..150]);
    assert_eq!(overlap(&plp, 150..400).count(), 0);
}

#[test]
fn a_dispersed_plp_takes_each_subslice() {
    let plp = plp(
        10,
        40,
        Some(Subslicing {
            count: 4,
            interval: 100,
        }),
    );
    assert_eq!(
        overlap(&plp, 0..1_000).collect::<Vec<_>>(),
        [10..20, 110..120, 210..220, 310..320]
    );
    assert_eq!(
        overlap(&plp, 115..215).collect::<Vec<_>>(),
        [115..120, 210..215]
    );
}
