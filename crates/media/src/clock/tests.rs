use super::*;

#[test]
fn audio_and_reordered_video_share_a_wrapping_presentation_clock() {
    let mut clock = Clock::default();
    let first = (1i64 << 33) - 1800;
    assert!(clock.due(first));
    assert!(!clock.due(1800));
    clock.advance(960, 48000.0);
    assert!(clock.due(0));
    assert!(!clock.due(1800));
    clock.advance(960, 48000.0);
    assert!(clock.due(1800));
    assert!(clock.due(900));
}

#[test]
fn a_late_frame_holds_back_the_frames_after_it() {
    let mut clock = Clock::default();
    clock.arrive(0);
    assert!(clock.due(0));
    clock.advance(9600, 48000.0);
    clock.arrive(1800);
    clock.arrive(3600);
    assert!(clock.due(1800));
    assert!(!clock.due(3600));
    clock.advance(962, 48000.0);
    assert!(clock.due(3600));
    assert!(!clock.due(5400));
}

#[test]
fn frames_seen_a_block_late_do_not_add_up_delay() {
    let mut clock = Clock::default();
    clock.arrive(0);
    let mut next = 1920;
    for _ in 0..5000 {
        clock.advance(310, 48000.0);
        while next as f64 <= clock.now {
            clock.arrive(next);
            next += 1920;
        }
    }
    assert!(clock.delay < 600.0 + GUARD, "{}", clock.delay);
}

#[test]
fn a_picture_goes_to_its_decoder_a_lead_ahead() {
    let mut clock = Clock::default();
    clock.arrive(0);
    assert!(clock.ready(9000, 9000.0));
    assert!(!clock.ready(9002, 9000.0));
    assert!(!clock.due(9000));
}

#[test]
fn a_large_timestamp_discontinuity_reanchors_playback() {
    let mut clock = Clock::default();
    assert!(clock.due(90000));
    assert!(clock.due(90_000_000));
    assert!(!clock.due(90_003_600));
}

const MS: f64 = 90.0;
const SECOND: f64 = 90_000.0;
const MINUTE: f64 = 60.0 * SECOND;
/// Ticks between frames: 24 ms.
const FRAME: f64 = 2_160.0;
/// Input samples and ticks of one simulated block: 10 ms.
const BLOCK: usize = 480;
const BLOCK_TICKS: f64 = 900.0;
/// Start-up a run is given before its margins count.
const SETTLED: f64 = 2.0 * MINUTE;

/// A repeatable value in 0 to 1 for frame `index`.
fn noise(index: usize) -> f64 {
    let mut state = (index as u64).wrapping_add(0x9E37_79B9_7F4A_7C15);
    state = (state ^ (state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    state = (state ^ (state >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (state ^ (state >> 31)) as f64 / u64::MAX as f64
}

/// Frames of one kind on their way in, in order: each arrives `late(index)` ticks after the
/// clock reaches its time, itself `offset` fast.
struct Line<F> {
    late: F,
    offset: f64,
    next: usize,
    arrival: f64,
}

impl<F: Fn(usize) -> f64> Line<F> {
    fn new(offset: f64, late: F) -> Self {
        let arrival = late(0);
        Self {
            late,
            offset,
            next: 0,
            arrival,
        }
    }

    fn take(&mut self, now: f64) -> Option<i64> {
        if self.arrival > now {
            return None;
        }
        let pts = (self.next as f64 * FRAME) as i64;
        self.next += 1;
        let sent = self.next as f64 * FRAME / (1.0 + self.offset);
        self.arrival = self.arrival.max(sent + (self.late)(self.next));
        Some(pts)
    }
}

/// What a simulated run did.
#[derive(Default)]
struct Run {
    /// The delay after each block.
    delays: Vec<f64>,
    /// Sound frames that arrived past their time, once settled.
    late: usize,
    /// The least time a sound frame arrived ahead of playout, once settled.
    margin: f64,
    /// The least time a picture had beyond its decode lead, once settled.
    picture_margin: f64,
    /// The mean speed over the second half, less 1.
    pace: f64,
}

impl Run {
    fn at(&self, ticks: f64) -> f64 {
        self.delays[(ticks / BLOCK_TICKS) as usize]
    }
}

/// Runs `clock` for `length` ticks, at most `queue` sound frames read ahead of playout.
fn run(
    clock: &mut Clock,
    length: f64,
    queue: usize,
    mut sound: Line<impl Fn(usize) -> f64>,
    mut pictures: Option<Line<impl Fn(usize) -> f64>>,
) -> Run {
    let blocks = (length / BLOCK_TICKS) as usize;
    let mut run = Run {
        margin: f64::INFINITY,
        picture_margin: f64::INFINITY,
        ..Run::default()
    };
    let mut waiting = std::collections::VecDeque::new();
    for block in 0..blocks {
        let before = clock.delay;
        clock.advance(BLOCK, 48_000.0);
        assert!((clock.speed() - 1.0).abs() <= MAX_TRIM + 1e-12);
        assert!(before - clock.delay <= BLOCK_TICKS * MAX_TRIM + 1e-6);
        let settled = clock.now > SETTLED;
        while let Some(pts) = pictures.as_mut().and_then(|line| line.take(clock.now)) {
            clock.expect_picture(pts);
            if let Some(at) = clock.place(pts).filter(|_| settled) {
                let margin = at + clock.delay - clock.now - DECODE_LEAD;
                run.picture_margin = run.picture_margin.min(margin);
            }
        }
        while waiting.len() < queue
            && let Some(pts) = sound.take(clock.now)
        {
            let ahead = clock.delay;
            clock.arrive(pts);
            if settled {
                let margin = ahead - (clock.now - clock.near(pts));
                run.margin = run.margin.min(margin);
                run.late += usize::from(margin < 0.0);
            }
            waiting.push_back(pts);
        }
        while waiting.front().is_some_and(|&pts| clock.due(pts)) {
            waiting.pop_front();
        }
        if block >= blocks / 2 {
            run.pace += clock.pace / (blocks - blocks / 2) as f64;
        }
        run.delays.push(clock.delay);
    }
    run
}

fn sound_only(length: f64, sound: Line<impl Fn(usize) -> f64>) -> Run {
    run(
        &mut Clock::default(),
        length,
        usize::MAX,
        sound,
        None::<Line<fn(usize) -> f64>>,
    )
}

const fn frame_at(ticks: f64) -> usize {
    (ticks / FRAME) as usize
}

fn one_late(at: f64, late: f64) -> impl Fn(usize) -> f64 {
    move |index| if index == frame_at(at) { late } else { 0.0 }
}

#[test]
fn one_late_frame_eases_back() {
    let at = 3.0 * MINUTE;
    let run = sound_only(12.0 * MINUTE, Line::new(0.0, one_late(at, 500.0 * MS)));
    let start = run.at(at - SECOND);
    let jump = run.at(at + 2.0 * SECOND);
    assert!(jump >= 500.0 * MS - BLOCK_TICKS, "{jump}");
    let held = run.at(at + 50.0 * SECOND);
    assert!((jump..=jump + GUARD).contains(&held), "{jump} to {held}");
    let end = run.at(at + 400.0 * SECOND);
    assert!((end - start).abs() < 5.0 * MS, "{start} to {end}");
    assert_eq!(run.late, 1);
}

#[test]
fn a_late_frame_beyond_the_queue_eases_back() {
    let at = 3.0 * MINUTE;
    let run = run(
        &mut Clock::default(),
        25.0 * MINUTE,
        23,
        Line::new(0.0, one_late(at, 1_500.0 * MS)),
        None::<Line<fn(usize) -> f64>>,
    );
    let start = run.at(at - SECOND);
    assert!(run.at(at + 3.0 * SECOND) >= 1_500.0 * MS - BLOCK_TICKS);
    let end = run.at(24.0 * MINUTE);
    assert!((end - start).abs() < 10.0 * MS, "{start} to {end}");
    assert_eq!(run.late, 1);
}

#[test]
fn steady_jitter_keeps_its_reserve() {
    let run = sound_only(
        60.0 * MINUTE,
        Line::new(0.0, |index| noise(index) * 40.0 * MS),
    );
    assert_eq!(run.late, 0);
    assert!(run.margin > 10.0 * MS, "{}", run.margin);
}

#[test]
fn burst_delivery_keeps_its_reserve() {
    let burst = 250.0 * MS;
    let run = sound_only(
        30.0 * MINUTE,
        Line::new(0.0, move |index| {
            let sent = index as f64 * FRAME;
            let burst_at = (sent / burst).ceil() * burst;
            burst_at - sent + noise((burst_at / burst) as usize) * 40.0 * MS
        }),
    );
    assert_eq!(run.late, 0);
    assert!(run.margin > 10.0 * MS, "{}", run.margin);
}

#[test]
fn a_clock_offset_neither_drifts_nor_runs_dry() {
    for ppm in [-200.0, -100.0, 100.0, 200.0] {
        let run = sound_only(
            120.0 * MINUTE,
            Line::new(ppm * 1e-6, |index| noise(index) * 20.0 * MS),
        );
        assert_eq!(run.late, 0, "{ppm} ppm");
        assert!(
            (10.0 * MS..60.0 * MS).contains(&run.margin),
            "{ppm} ppm: {}",
            run.margin
        );
        let pace = run.pace * 1e6;
        assert!((pace - ppm).abs() < 10.0, "{ppm} ppm: {pace}");
    }
}

#[test]
fn pictures_behind_the_sound_keep_their_time() {
    let early = -300.0 * MS;
    let pictures = || Some(Line::new(0.0, |_| -DECODE_LEAD));
    let steady = run(
        &mut Clock::default(),
        20.0 * MINUTE,
        usize::MAX,
        Line::new(0.0, |_| early),
        pictures(),
    );
    assert!(steady.picture_margin >= -MS, "{}", steady.picture_margin);
    let at = 3.0 * MINUTE;
    let disturbed = run(
        &mut Clock::default(),
        20.0 * MINUTE,
        usize::MAX,
        Line::new(0.0, move |index| {
            early
                + if index == frame_at(at) {
                    800.0 * MS
                } else {
                    0.0
                }
        }),
        pictures(),
    );
    let end = disturbed.at(19.0 * MINUTE);
    assert!(
        disturbed.picture_margin >= -MS,
        "{}",
        disturbed.picture_margin
    );
    assert!(end < disturbed.at(at + 5.0 * SECOND) - 100.0 * MS, "{end}");
}

#[test]
fn pictures_never_raise_the_delay() {
    let run = run(
        &mut Clock::default(),
        10.0 * MINUTE,
        usize::MAX,
        Line::new(0.0, |_| 0.0),
        Some(Line::new(0.0, |_| 2.0 * SECOND)),
    );
    let most = run.delays.iter().copied().fold(0.0, f64::max);
    assert!(most <= BLOCK_TICKS + GUARD, "{most}");
}

#[test]
fn a_picture_does_not_move_the_anchor() {
    let mut clock = Clock::default();
    clock.arrive(0);
    clock.expect_picture(90_000_000);
    assert!(clock.due(0));
    assert!(!clock.due(1800));
    clock.advance(960, 48_000.0);
    assert!(clock.due(1800));
}

#[test]
fn the_origin_follows_past_the_timestamp_wrap() {
    let mut clock = Clock::default();
    clock.arrive(0);
    let wrap = 1i64 << 33;
    for second in 1..=30 * 3600_i64 {
        clock.advance(48_000, 48_000.0);
        let sent = second as f64 * SECOND * (1.0 + 100e-6);
        clock.arrive(sent as i64 % wrap);
        assert!(clock.sound.peaks.iter().flatten().count() >= STEPS.min(second as usize / 10));
    }
    let margin = clock.delay - clock.sound.latest().expect("sound");
    assert!((0.0..60.0 * MS).contains(&margin), "{margin}");
}

#[test]
fn silence_holds_the_delay() {
    let mut clock = Clock::default();
    clock.arrive(0);
    clock.advance(48_000, 48_000.0);
    clock.arrive(0);
    for _ in 0..70 {
        clock.advance(48_000, 48_000.0);
    }
    let held = clock.delay;
    for _ in 0..300 {
        clock.advance(48_000, 48_000.0);
    }
    assert!((clock.delay - held).abs() < f64::EPSILON);
    assert!((clock.speed() - 1.0).abs() < f64::EPSILON);
}

#[test]
fn a_long_skip_does_not_pass_the_target() {
    let mut clock = Clock::default();
    clock.arrive(0);
    clock.delay = 10.0 * SECOND;
    clock.advance(480, 48_000.0);
    assert!(clock.speed() > 1.0);
    let target = clock.sound.latest().expect("sound") + GUARD;
    clock.advance(3600 * 48_000, 48_000.0);
    assert!(clock.delay >= target, "{}", clock.delay);
}
