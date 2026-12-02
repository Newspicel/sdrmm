mod spec;

use num_complex::Complex32;
use sdrmm_test_support::assert_no_alloc;

use super::*;
use crate::atsc3::{GuardInterval, PilotPattern};

const FFTS: [FftSize; 3] = [FftSize::K8, FftSize::K16, FftSize::K32];

fn tones(fft: FftSize) -> usize {
    fft.points() / 8192 * 72
}

fn subframe(
    fft: FftSize,
    pattern: PilotPattern,
    reduction: u8,
    boost: u8,
    tr: bool,
) -> SubframeLayout {
    SubframeLayout::new(SubframeSpec {
        fft,
        pattern,
        boost,
        reduction,
        tone_reservation: tr,
        boundary_first: true,
        boundary_last: true,
        symbols: pattern.dy() + 2,
        null_cells: None,
    })
    .unwrap()
}

#[test]
fn reference_sequence_starts_as_printed() {
    let bits: String = ReferenceSequence::new()
        .take(24)
        .map(|r| if r { '1' } else { '0' })
        .collect();
    assert_eq!(bits, "110110000000000101000000");
}

#[test]
fn common_continual_pilots_follow_annex_d_and_table_8_4() {
    let listed =
        |fft| -> Vec<usize> { pilots::common_continual(Carriers::new(fft, 0).unwrap()).collect() };
    let cp16: Vec<usize> = spec::CP16.iter().map(|&k| usize::from(k)).collect();
    let cp8: Vec<usize> = spec::CP8.iter().map(|&k| usize::from(k)).collect();
    assert_eq!(listed(FftSize::K16), cp16);
    assert_eq!(listed(FftSize::K8), cp8);
    assert_eq!(listed(FftSize::K32).len(), 192);
    for (reduction, counts) in spec::COMMON_PILOTS.iter().enumerate() {
        for (fft, &count) in FFTS.iter().zip(counts) {
            let carriers = Carriers::new(*fft, reduction as u8).unwrap();
            assert_eq!(
                pilots::common_continual(carriers).count(),
                count,
                "{fft:?} {reduction}"
            );
        }
    }
}

#[test]
fn data_symbols_match_tables_7_3_and_7_4() {
    for (f, &fft) in FFTS.iter().enumerate() {
        for reduction in 0..=MAX_REDUCTION {
            for pattern in PilotPattern::ALL
                .into_iter()
                .filter(|&p| pattern_usable(fft, p))
            {
                let expected =
                    usize::from(spec::DATA_CELLS[f][usize::from(reduction)][pattern as usize]);
                for (tr, less) in [(false, 0), (true, tones(fft))] {
                    let layout = subframe(fft, pattern, reduction, 0, tr);
                    for l in 1..=pattern.dy() {
                        let symbol = layout.symbol(l).unwrap();
                        assert_eq!(
                            symbol.kind(),
                            SymbolKind::Data {
                                phase: l % pattern.dy()
                            }
                        );
                        assert_eq!(
                            symbol.cells(),
                            expected - less,
                            "{fft:?} {pattern:?} {reduction} {l}"
                        );
                        assert_eq!(symbol.reserved_carriers().len(), less);
                    }
                }
            }
        }
    }
}

#[test]
fn boundary_symbols_match_tables_7_5_7_6_and_annex_f() {
    for (f, &fft) in FFTS.iter().enumerate() {
        for reduction in 0..=MAX_REDUCTION {
            let r = usize::from(reduction);
            for pattern in PilotPattern::ALL
                .into_iter()
                .filter(|&p| pattern_usable(fft, p))
            {
                let total = usize::from(spec::BOUNDARY_CELLS[f][r][pattern as usize]);
                for boost in 0..5u8 {
                    let active =
                        usize::from(spec::ACTIVE_CELLS[f][r][usize::from(boost)][pattern as usize]);
                    for (tr, less) in [(false, 0), (true, tones(fft))] {
                        let layout = subframe(fft, pattern, reduction, boost, tr);
                        let symbol = layout.symbol(0).unwrap();
                        let label = format!("{fft:?} {pattern:?} {reduction} {boost} {tr}");
                        assert_eq!(symbol.kind(), SymbolKind::Boundary);
                        assert_eq!(symbol.cells(), total - less, "{label}");
                        assert_eq!(symbol.active_cells().len(), active - less, "{label}");
                        assert_eq!(layout.null_cells(), total - active, "{label}");
                    }
                }
            }
        }
    }
}

#[test]
fn null_cells_sit_half_below_and_half_above() {
    let layout = subframe(FftSize::K8, PilotPattern::Sp3_4, 0, 4, false);
    let symbol = layout.symbol(0).unwrap();
    let nulls = layout.null_cells();
    assert_eq!(nulls, 4560 - 1534);
    assert_eq!(symbol.active_cells(), nulls / 2..4560 - nulls.div_ceil(2));
    let signalled = SubframeLayout::new(SubframeSpec {
        null_cells: Some(7),
        ..*layout.spec()
    })
    .unwrap();
    assert_eq!(signalled.symbol(0).unwrap().active_cells(), 3..4560 - 4);
}

#[test]
fn preamble_symbols_match_table_7_2() {
    for (row, config) in PreambleConfig::ALL.into_iter().enumerate() {
        for reduction in 0..=MAX_REDUCTION {
            let expected = usize::from(spec::PREAMBLE_CELLS[row][usize::from(reduction)]);
            for (tr, less) in [(false, 0), (true, tones(config.fft))] {
                let layout = PreambleLayout::new(PreambleSpec {
                    config,
                    symbols: 3,
                    reduction,
                    tone_reservation: tr,
                })
                .unwrap();
                let first = layout.symbol(0).unwrap();
                assert_eq!(first.cells(), usize::from(spec::PREAMBLE_CELLS[row][4]));
                assert!(first.reserved_carriers().is_empty());
                assert_eq!(
                    layout.symbol(2).unwrap().cells(),
                    expected - less,
                    "{config:?} {reduction}"
                );
                assert!(layout.symbol(3).is_none());
            }
        }
    }
}

#[test]
fn amplitudes_match_tables_8_5_8_6_and_9_15() {
    let thousandths = |a: f32| (f64::from(a) * 1000.0).round() as u16;
    for pattern in PilotPattern::ALL {
        for boost in 0..5u8 {
            let amplitude = scattered_amplitude(pattern, boost).unwrap();
            let printed = spec::SCATTERED_AMPLITUDE[pattern as usize][usize::from(boost)];
            assert!(
                thousandths(amplitude).abs_diff(printed) <= 1,
                "{pattern:?} {boost}"
            );
        }
        assert_eq!(scattered_amplitude(pattern, 5), None);
    }
    for (config, printed) in PreambleConfig::ALL
        .into_iter()
        .zip(spec::PREAMBLE_AMPLITUDE)
    {
        assert!(
            thousandths(config.amplitude().unwrap()).abs_diff(printed) <= 1,
            "{config:?}"
        );
    }
    assert_eq!(thousandths(continual_amplitude()), 2_667);
}

#[test]
fn numerology_follows_tables_8_3_8_8_and_8_9() {
    assert_eq!(sample_rate_hz(2), 6_912_000);
    assert_eq!(sample_rate_hz(8), 9_216_000);
    assert_eq!(symbol_samples(FftSize::K8, GuardInterval::G1024), 9_216);
    let k = Carriers::new(FftSize::K8, 0).unwrap();
    assert_eq!(
        (k.count(), k.bin(3456), k.bin(3457), k.bin(3455)),
        (6913, 0, 1, 8191)
    );
    let reduced = Carriers::new(FftSize::K32, 4).unwrap();
    assert_eq!((reduced.count(), reduced.first_absolute()), (26_113, 768));
    assert_eq!(reduced.relative(767), None);
    assert_eq!(Carriers::new(FftSize::K16, 5), None);
    assert!(!guard_allowed(FftSize::K8, GuardInterval::G2432));
    assert!(!guard_allowed(FftSize::K16, GuardInterval::G4864));
    assert!(pattern_allowed(
        FftSize::K32,
        GuardInterval::G4864,
        PilotPattern::Sp3_2
    ));
    assert!(!pattern_allowed(
        FftSize::K32,
        GuardInterval::G4864,
        PilotPattern::Sp3_4
    ));
    let allowed = |fft| {
        let guards = (1..=12).filter_map(GuardInterval::from_signalled);
        guards
            .flat_map(|g| PilotPattern::ALL.map(|p| pattern_allowed(fft, g, p)))
            .filter(|&a| a)
            .count()
    };
    assert_eq!(
        (
            allowed(FftSize::K8),
            allowed(FftSize::K16),
            allowed(FftSize::K32)
        ),
        (24, 36, 21)
    );
    for (fft, usable) in [(FftSize::K8, 14), (FftSize::K16, 16), (FftSize::K32, 7)] {
        assert_eq!(
            PilotPattern::ALL
                .into_iter()
                .filter(|&p| pattern_usable(fft, p))
                .count(),
            usable
        );
    }
}

#[test]
fn subframe_symbols_count_from_the_first_boundary() {
    let spec = SubframeSpec {
        fft: FftSize::K16,
        pattern: PilotPattern::Sp6_4,
        boost: 1,
        reduction: 0,
        tone_reservation: false,
        boundary_first: false,
        boundary_last: true,
        symbols: 7,
        null_cells: None,
    };
    let layout = SubframeLayout::new(spec).unwrap();
    let kinds: Vec<SymbolKind> = (0..7).map(|l| layout.symbol(l).unwrap().kind()).collect();
    let data = |phase| SymbolKind::Data { phase };
    assert_eq!(
        kinds,
        [
            data(0),
            data(1),
            data(2),
            data(3),
            data(0),
            data(1),
            SymbolKind::Boundary
        ]
    );
    assert!(layout.symbol(7).is_none());
    let boundary = layout.symbol(6).unwrap().active_cells().len();
    assert_eq!(boundary, 9708);
    assert_eq!(layout.cells(), 6 * 13149 + boundary);
}

#[test]
fn rejects_what_the_standard_does_not_define() {
    let good = *subframe(FftSize::K8, PilotPattern::Sp4_2, 0, 0, false).spec();
    let fail = |spec| SubframeLayout::new(spec).unwrap_err();
    assert_eq!(
        fail(SubframeSpec {
            reduction: 5,
            ..good
        }),
        LayoutError::Reduction(5)
    );
    assert_eq!(
        fail(SubframeSpec { boost: 5, ..good }),
        LayoutError::Boost(5)
    );
    assert_eq!(
        fail(SubframeSpec { symbols: 1, ..good }),
        LayoutError::Symbols(1)
    );
    assert_eq!(
        fail(SubframeSpec {
            pattern: PilotPattern::Sp24_2,
            ..good
        }),
        LayoutError::Pattern {
            fft: FftSize::K8,
            pattern: PilotPattern::Sp24_2
        }
    );
    assert!(matches!(
        fail(SubframeSpec {
            null_cells: Some(6000),
            ..good
        }),
        LayoutError::NullCells {
            signalled: 6000,
            ..
        }
    ));
    let odd = PreambleConfig {
        fft: FftSize::K8,
        guard: GuardInterval::G192,
        dx: 3,
    };
    let preamble = PreambleSpec {
        config: odd,
        symbols: 1,
        reduction: 0,
        tone_reservation: false,
    };
    assert_eq!(
        PreambleLayout::new(preamble).unwrap_err(),
        LayoutError::Preamble(odd)
    );
}

#[test]
fn scatter_and_gather_round_trip_without_allocating() {
    let layout = subframe(FftSize::K32, PilotPattern::Sp8_2, 2, 3, true);
    let symbol = layout.symbol(1).unwrap();
    let cells: Vec<Complex32> = (0..symbol.cells())
        .map(|i| Complex32::new(i as f32, 1.0))
        .collect();
    let mut spectrum = vec![Complex32::ZERO; 32_768];
    symbol.scatter(&cells, &mut spectrum).unwrap();
    let carriers = symbol.carriers();
    for pilot in symbol.pilots() {
        assert_eq!(spectrum[carriers.bin(pilot.carrier as usize)], pilot.value);
    }
    for &k in symbol.reserved_carriers() {
        assert_eq!(spectrum[carriers.bin(k as usize)], Complex32::ZERO);
    }
    let state: Vec<f32> = (0..32_768).map(|i| i as f32).collect();
    let mut back = vec![Complex32::ZERO; cells.len()];
    let mut csi = vec![0.0; cells.len()];
    assert_no_alloc("atsc3 gather", || {
        symbol
            .gather_with_csi(&spectrum, &state, &mut back, &mut csi)
            .unwrap();
    });
    assert_eq!(back, cells);
    let bins: Vec<f32> = symbol
        .data_carriers()
        .iter()
        .map(|&k| carriers.bin(k as usize) as f32)
        .collect();
    assert_eq!(csi, bins);
    assert_eq!(
        symbol.gather(&spectrum[1..], &mut back),
        Err(LayoutError::Length {
            expected: 32_768,
            got: 32_767
        })
    );
}

/// One frame the reference transmitter built: its Preamble and first subframe.
struct Oracle {
    name: &'static str,
    preamble: PreambleSpec,
    subframe: SubframeSpec,
}

fn oracles() -> [Oracle; 4] {
    use FftSize::{K8, K16, K32};
    let preamble = |fft, guard, dx, symbols, reduction, tr| PreambleSpec {
        config: PreambleConfig { fft, guard, dx },
        symbols,
        reduction,
        tone_reservation: tr,
    };
    let subframe = |fft, pattern, boost, reduction, tr, first, symbols| SubframeSpec {
        fft,
        pattern,
        boost,
        reduction,
        tone_reservation: tr,
        boundary_first: first,
        boundary_last: true,
        symbols,
        null_cells: None,
    };
    [
        Oracle {
            name: "8k_sp6_2",
            preamble: preamble(K8, GuardInterval::G1024, 3, 2, 0, false),
            subframe: subframe(K8, PilotPattern::Sp6_2, 4, 0, false, true, 6),
        },
        Oracle {
            name: "16k_sp6_4_tr",
            preamble: preamble(K16, GuardInterval::G2048, 3, 2, 3, true),
            subframe: subframe(K16, PilotPattern::Sp6_4, 2, 3, true, false, 6),
        },
        Oracle {
            name: "32k_sp8_2_tr",
            preamble: preamble(K32, GuardInterval::G3072, 8, 1, 1, true),
            subframe: subframe(K32, PilotPattern::Sp8_2, 1, 1, true, true, 5),
        },
        Oracle {
            name: "8k_sp32_4_tr",
            preamble: preamble(K8, GuardInterval::G192, 16, 2, 1, true),
            subframe: subframe(K8, PilotPattern::Sp32_4, 3, 1, true, true, 7),
        },
    ]
}

/// The frame's symbols in order: Preamble first.
fn frame_symbols(oracle: &Oracle) -> Vec<SymbolLayout> {
    let preamble = PreambleLayout::new(oracle.preamble).unwrap();
    let subframe = SubframeLayout::new(oracle.subframe).unwrap();
    (0..preamble.len())
        .map(|l| preamble.symbol(l).unwrap().clone())
        .chain((0..subframe.len()).map(|l| subframe.symbol(l).unwrap().clone()))
        .collect()
}

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../fixtures/atsc3/frame/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Per symbol, the carriers gr-atsc3 put no data cell on and what it sent there.
fn oracle_pilots(bytes: &[u8]) -> Vec<(usize, Vec<(u32, f32)>)> {
    let word = |at: usize, n: usize| -> u32 {
        let mut le = [0; 4];
        le[..n].copy_from_slice(&bytes[at..at + n]);
        u32::from_le_bytes(le)
    };
    let mut symbols = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let (carriers, count) = (word(at, 4) as usize, word(at + 4, 4) as usize);
        at += 8;
        let entries = (0..count)
            .map(|i| (word(at + 6 * i, 2), f32::from_bits(word(at + 6 * i + 2, 4))))
            .collect();
        at += 6 * count;
        symbols.push((carriers, entries));
    }
    symbols
}

#[test]
fn pilots_match_gr_atsc3() {
    for oracle in oracles() {
        let expected = oracle_pilots(&fixture(&format!("pilots_{}.bin", oracle.name)));
        let symbols = frame_symbols(&oracle);
        assert_eq!(symbols.len(), expected.len(), "{}", oracle.name);
        for (l, (symbol, (carriers, entries))) in symbols.iter().zip(&expected).enumerate() {
            assert_eq!(
                symbol.carriers().count(),
                *carriers,
                "{} symbol {l}",
                oracle.name
            );
            let mut ours: Vec<(u32, f32)> = symbol
                .pilots()
                .iter()
                .map(|p| (p.carrier, p.value.re))
                .chain(symbol.reserved_carriers().iter().map(|&k| (k, 0.0)))
                .collect();
            ours.sort_by_key(|&(k, _)| k);
            assert_eq!(ours.len(), entries.len(), "{} symbol {l}", oracle.name);
            for (&(k, value), &(want_k, want)) in ours.iter().zip(entries) {
                assert_eq!(k, want_k, "{} symbol {l}", oracle.name);
                assert!(
                    (value - want).abs() < 1e-5,
                    "{} symbol {l} carrier {k}: {value} {want}",
                    oracle.name
                );
            }
            assert!(symbol.pilots().iter().all(|p| p.value.im == 0.0));
            assert_eq!(symbol.cells() + entries.len(), *carriers);
        }
    }
}

#[test]
fn cells_match_the_interleaver_fixtures() {
    for oracle in oracles() {
        let text = String::from_utf8(fixture(&format!("interleave_{}.txt", oracle.name))).unwrap();
        let cells: Vec<usize> = text
            .lines()
            .map(|line| line.split(' ').nth(1).unwrap().parse().unwrap())
            .collect();
        let ours: Vec<usize> = frame_symbols(&oracle)
            .iter()
            .map(SymbolLayout::cells)
            .collect();
        assert_eq!(ours, cells, "{}", oracle.name);
    }
}
