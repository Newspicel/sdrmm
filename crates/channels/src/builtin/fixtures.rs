//! The harness every decoder's positive fixture runs in. Each decoder keeps its fixture, what it
//! must read and how to make the signal, in its own `fixture` module.

use num_complex::Complex;
use sdrmm_decoder::broadcast::BroadcastStatus;
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelFront, ChannelOutputs, DecodedImage, Decoder, Retune,
    Tally, create, input_rate, retune_of,
};
use sdrmm_decoder_test_support::allocations::{
    assert_first_find_holds, longest_block, read, reserved,
};
use sdrmm_decoder_test_support::{complex_noise, settings};
use sdrmm_wire::EventContract;
use sdrmm_wire::{Capability, ChannelParams, ChannelSettings, DecoderEvent, EventKind};

const CHUNK: usize = 4_096;
const PLACE_TOLERANCE_DEG: f64 = 0.001;
const VOICE_RATE: f64 = 48_000.0;
/// Hiss power against the signal's: noise every frame decoder still syncs through, yet enough to
/// break a weak frame.
const HISS_TO_SIGNAL: f32 = 0.1;
/// What a slip cuts: a few symbols, as a sample clock that jumps does.
const SLIP: usize = 60;
/// How long every run listens on after the fixture, so a decoder can notice what it lost.
const LISTEN_S: f64 = 1.0;
/// The faint noise it listens to.
const LISTEN_NOISE: f32 = 0.01;
/// Samples weaker than this share of the strongest count as silence when the signal is measured.
const QUIET_SHARE: f32 = 0.1;
/// How long a fixture cut off halfway is left to listen, long enough for any decoder to give up
/// on the signal and hand out what it read.
const LEFT_S: f64 = 10.0;
/// What the live view may copy over a run, in finished picture bytes: redraws paced to the
/// picture, not to the blocks. A whole frame redrawn every eight of its 256 lines copies 32 times
/// itself; one redrawn every line or block copies hundreds.
const LIVE_SHARE: usize = 40;

/// How a fixture's signal stops halfway.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Cut {
    /// The radio moves away, and the channel listens its usual while after.
    Retuned,
    /// The signal just ends, and the channel is left to listen until it gives up.
    Left,
}

/// What a run does to the fixture's signal on its way to the channel.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Script {
    /// The signal as made.
    Clean,
    /// Noise at a tenth of the signal's power added all through, repeatable by `seed`.
    Hiss { seed: u32 },
    /// A few samples cut from the body of the transmission, the stream running on.
    Slip,
}

/// Opens the channel a fixture runs in.
pub(crate) type Open = fn(ChannelCtx, &ChannelSettings) -> Result<Box<dyn Channel>, ChannelError>;

fn registered(
    ctx: ChannelCtx,
    settings: &ChannelSettings,
) -> Result<Box<dyn Channel>, ChannelError> {
    create(ctx, settings)
}

#[derive(Default)]
pub(crate) struct Heard {
    kinds: Vec<EventKind>,
    events: Vec<DecoderEvent>,
    audio_samples: usize,
    pictures: usize,
    unfinished: usize,
    images: Vec<DecodedImage>,
    live_bytes: usize,
    /// A picture is being drawn: its progress came out and it has not been handed out since.
    drawing: bool,
    losses: Tally,
}

/// A fixture's signal stopped halfway.
pub(crate) struct CutShort {
    /// A picture was being drawn when it stopped.
    drawing: bool,
    /// What the channel handed out from then on.
    after: Heard,
}

impl Heard {
    fn take(&mut self, out: &mut ChannelOutputs) {
        for event in out.events.drain(..) {
            self.kinds.push(event.kind());
            self.events.push(event);
        }
        self.audio_samples += out.audio_pcm.len();
        self.pictures += out.video().len() + out.images().len();
        self.unfinished += out.images().iter().filter(|image| !image.complete).count();
        self.images.extend_from_slice(out.images());
        if !out.images().is_empty() {
            self.drawing = false;
        } else if !out.video().is_empty() {
            self.drawing = true;
        }
        out.drain_live(|picture| self.live_bytes += picture.bytes());
        self.losses += out.losses();
    }

    /// Events that say they were cut short.
    fn cut_short(&self) -> usize {
        self.events
            .iter()
            .filter(|event| event.data().get("complete") == Some(&serde_json::Value::Bool(false)))
            .count()
    }

    /// Events of a kind that carries text.
    fn text(&self) -> usize {
        let catalog = sdrmm_wire::catalog();
        self.kinds
            .iter()
            .filter(|kind| catalog.has(kind, Capability::Text))
            .count()
    }

    /// Events read, a broadcast status left out: it reports on a timer, not on a decode.
    pub(crate) fn events(&self) -> usize {
        self.kinds
            .iter()
            .filter(|&kind| *kind != BroadcastStatus::KIND)
            .count()
    }

    /// What every block booked lost.
    pub(crate) const fn losses(&self) -> Tally {
        self.losses
    }

    fn rendered(&self) -> String {
        let events = self.events.iter().map(|event| {
            let view = event.present();
            let fields = view
                .fields
                .iter()
                .map(|field| format!("{}={:?}", field.label, field.value))
                .collect::<Vec<_>>()
                .join(" ");
            format!(
                "{} | {} | {} | {} | {} | {}",
                serde_json::to_string(event).unwrap_or_default(),
                view.summary,
                view.headline.unwrap_or_default(),
                view.entity.unwrap_or_default(),
                view.text.unwrap_or_default(),
                fields
            )
        });
        events.collect::<Vec<_>>().join("\n")
    }

    fn places(&self) -> Vec<(f64, f64)> {
        self.events
            .iter()
            .filter_map(|event| event.present().place)
            .map(|place| (place.at.lat, place.at.lon))
            .collect()
    }
}

/// The most a default channel may reserve as it opens, unless its fixture allows it more.
const USUAL_RESERVE: usize = 16 << 20;

/// What a decoder must read from its positive fixture, and the fixture.
pub(crate) struct Positive {
    carries: &'static [&'static str],
    at: Option<(f64, f64)>,
    audio_samples: usize,
    pictures: usize,
    reserve: usize,
    fixture: fn() -> Fixture,
}

/// What a fixture must carry, as text its rendered events contain.
pub(crate) const fn reads(carries: &'static [&'static str]) -> Expected {
    Expected {
        carries,
        at: None,
        audio_samples: 0,
        pictures: 0,
        reserve: USUAL_RESERVE,
    }
}

pub(crate) struct Expected {
    carries: &'static [&'static str],
    at: Option<(f64, f64)>,
    audio_samples: usize,
    pictures: usize,
    reserve: usize,
}

impl Expected {
    pub(crate) const fn at(self, lat: f64, lon: f64) -> Self {
        Self {
            at: Some((lat, lon)),
            ..self
        }
    }

    pub(crate) const fn audio(self, audio_samples: usize) -> Self {
        Self {
            audio_samples,
            ..self
        }
    }

    pub(crate) const fn pictures(self, pictures: usize) -> Self {
        Self { pictures, ..self }
    }

    /// Lets a default channel reserve up to `bytes` as it opens, for a decoder that has to
    /// hold more than most do.
    pub(crate) const fn reserving(self, bytes: usize) -> Self {
        Self {
            reserve: bytes,
            ..self
        }
    }

    /// The positive this expectation makes of the fixture `fixture` makes.
    pub(crate) const fn hearing(self, fixture: fn() -> Fixture) -> Positive {
        Positive {
            carries: self.carries,
            at: self.at,
            audio_samples: self.audio_samples,
            pictures: self.pictures,
            reserve: self.reserve,
            fixture,
        }
    }
}

impl Positive {
    pub(crate) fn proves_a_decode(&self) -> bool {
        !self.carries.is_empty() || self.audio_samples > 0 || self.pictures > 0
    }

    /// The fixture, made afresh.
    pub(crate) fn fixture(&self) -> Fixture {
        (self.fixture)()
    }
}

/// A signal a decoder must read, with the settings it is read with.
pub(crate) struct Fixture {
    settings: ChannelSettings,
    iq: Vec<Complex<f32>>,
    open: Open,
    listen_s: f64,
}

impl Fixture {
    pub(crate) fn new(params: ChannelParams, iq: Vec<Complex<f32>>) -> Self {
        Self {
            settings: settings(params),
            iq,
            open: registered,
            listen_s: LISTEN_S,
        }
    }

    /// Listens `seconds` after the fixture, for a protocol that waits that long on a frame
    /// before it gives the frame up.
    pub(crate) const fn listening(mut self, seconds: f64) -> Self {
        self.listen_s = seconds;
        self
    }

    /// Runs in a channel `open` makes rather than the registry's, for a decoder whose results
    /// need waiting on.
    pub(crate) fn opened_by(mut self, open: Open) -> Self {
        self.open = open;
        self
    }

    pub(crate) fn tuned(mut self, frequency_hz: f64) -> Self {
        self.settings.frequency_hz = frequency_hz;
        self
    }

    pub(crate) fn rate(params: &ChannelParams) -> f64 {
        input_rate(params)
    }

    /// What the channel reads from the fixture as `script` delivers it.
    pub(crate) fn run(&self, script: Script) -> Heard {
        self.watched(script, true)
    }

    /// What the channel reads as `script` delivers it, with someone watching its live view or
    /// not.
    fn watched(&self, script: Script, watched: bool) -> Heard {
        let mut rig = Rig::open(self);
        rig.out.set_video_wanted(watched);
        let delivered = self.delivered(script, rig.rate);
        let mut heard = Heard::default();
        rig.feed(&delivered, &mut heard);
        heard
    }

    /// What the channel hands out once the signal stops halfway as `cut` stops it.
    pub(crate) fn cut(&self, cut: Cut) -> CutShort {
        let mut rig = Rig::open(self);
        rig.out.set_video_wanted(true);
        let mut before = Heard::default();
        rig.feed(&self.iq[..signal_half(&self.iq)], &mut before);
        let listen_s = match cut {
            Cut::Retuned => {
                rig.retune();
                self.listen_s
            }
            Cut::Left => LEFT_S,
        };
        let mut heard = Heard::default();
        let quiet = complex_noise(0x7a11, LISTEN_NOISE, (listen_s * rig.rate) as usize);
        rig.feed(&quiet, &mut heard);
        CutShort {
            drawing: before.drawing,
            after: heard,
        }
    }

    /// The fixture as the engine hands it to the channel: through its front, block by block.
    fn blocks(&self, rate: f64) -> Vec<Vec<Complex<f32>>> {
        let mut front = ChannelFront::new(&self.settings.params, rate, 0.0).expect("front");
        self.delivered(Script::Clean, rate)
            .chunks(CHUNK)
            .map(|block| {
                let mut filtered = Vec::new();
                front.process(block, &mut filtered);
                filtered
            })
            .collect()
    }

    fn delivered(&self, script: Script, rate: f64) -> Vec<Complex<f32>> {
        let mut delivered = self.scripted(script);
        delivered.extend(complex_noise(
            0x7a11,
            LISTEN_NOISE,
            (self.listen_s * rate) as usize,
        ));
        delivered
    }

    fn scripted(&self, script: Script) -> Vec<Complex<f32>> {
        match script {
            Script::Clean => self.iq.clone(),
            Script::Hiss { seed } => {
                let amplitude = (1.5 * HISS_TO_SIGNAL * signal_power(&self.iq)).sqrt();
                let hiss = complex_noise(seed, amplitude, self.iq.len());
                self.iq.iter().zip(hiss).map(|(&s, n)| s + n).collect()
            }
            Script::Slip => {
                let cut = signal_middle(&self.iq);
                let mut slipped = self.iq[..cut].to_vec();
                slipped.extend_from_slice(self.iq.get(cut + SLIP..).unwrap_or_default());
                slipped.resize(self.iq.len(), Complex::default());
                slipped
            }
        }
    }
}

/// A fixture's channel, run block by block as the engine runs it: `out` is emptied only once a
/// block is read, so what a hook between blocks writes goes out with the next.
struct Rig {
    rate: f64,
    front: ChannelFront,
    channel: Box<dyn Channel>,
    filtered: Vec<Complex<f32>>,
    out: ChannelOutputs,
    open: Open,
    settings: ChannelSettings,
}

impl Rig {
    fn open(fixture: &Fixture) -> Self {
        let rate = input_rate(&fixture.settings.params);
        Self {
            rate,
            front: ChannelFront::new(&fixture.settings.params, rate, 0.0).expect("front"),
            channel: (fixture.open)(ChannelCtx::at(rate), &fixture.settings).expect("builds"),
            filtered: Vec::new(),
            out: ChannelOutputs::default(),
            open: fixture.open,
            settings: fixture.settings.clone(),
        }
    }

    /// Moves the radio as the engine does: the channel hands out what the move cuts short, then
    /// a fresh one takes over unless its decoder keeps its state.
    fn retune(&mut self) {
        self.front.reset();
        self.channel.retuned(&mut self.out);
        if retune_of(self.settings.params.type_id()) == Retune::Fresh {
            self.channel = (self.open)(ChannelCtx::at(self.rate), &self.settings).expect("reopens");
        }
    }

    fn feed(&mut self, iq: &[Complex<f32>], heard: &mut Heard) {
        for block in iq.chunks(CHUNK) {
            self.front.process(block, &mut self.filtered);
            self.channel.process(&self.filtered, &mut self.out);
            heard.take(&mut self.out);
            self.out.reset();
        }
    }
}

/// Halfway from the first to the last sample that carry the signal.
fn signal_half(iq: &[Complex<f32>]) -> usize {
    let (first, last) = signal_span(iq);
    first + (last - first) / 2
}

/// The first and the last sample that carry the signal.
fn signal_span(iq: &[Complex<f32>]) -> (usize, usize) {
    let floor = quiet_floor(iq);
    let loud = |s: &Complex<f32>| s.norm_sqr() >= floor;
    let first = iq.iter().position(loud).unwrap_or(0);
    let last = iq.iter().rposition(loud).unwrap_or(iq.len());
    (first, last)
}

/// The power below which a sample counts as silence.
fn quiet_floor(iq: &[Complex<f32>]) -> f32 {
    let peak = iq.iter().map(Complex::norm_sqr).fold(0.0f32, f32::max);
    peak * QUIET_SHARE * QUIET_SHARE
}

/// Two thirds of the way from the first to the last sample that carry the signal: past the
/// preamble and the headers that come first, into a frame's body.
fn signal_middle(iq: &[Complex<f32>]) -> usize {
    let (first, last) = signal_span(iq);
    first + 2 * (last - first) / 3
}

/// The mean power of the samples that carry the signal, its silences left out.
fn signal_power(iq: &[Complex<f32>]) -> f32 {
    let floor = quiet_floor(iq);
    let (sum, count) = iq
        .iter()
        .map(Complex::norm_sqr)
        .filter(|&power| power >= floor)
        .fold((0.0f64, 0usize), |(sum, count), power| {
            (sum + f64::from(power), count + 1)
        });
    if count == 0 {
        return 0.0;
    }
    (sum / count as f64) as f32
}

pub(crate) fn with_tail(mut iq: Vec<Complex<f32>>, rate: f64, seconds: f64) -> Vec<Complex<f32>> {
    iq.extend(sdrmm_modem::synth::silence((seconds * rate) as usize));
    iq
}

pub(crate) fn with_lead(iq: Vec<Complex<f32>>, rate: f64, seconds: f64) -> Vec<Complex<f32>> {
    let mut led = sdrmm_modem::synth::silence((seconds * rate) as usize);
    led.extend(iq);
    led
}

pub(crate) fn ci16_le(bytes: &[u8]) -> Vec<Complex<f32>> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|s| {
            Complex::new(
                f32::from(i16::from_le_bytes([s[0], s[1]])) / 32_768.0,
                f32::from(i16::from_le_bytes([s[2], s[3]])) / 32_768.0,
            )
        })
        .collect()
}

pub(crate) fn cu8(bytes: &[u8]) -> Vec<Complex<f32>> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[i, q]| {
            Complex::new(
                (f32::from(i) - 127.5) / 127.5,
                (f32::from(q) - 127.5) / 127.5,
            )
        })
        .collect()
}

/// A keyed-up voice transmission: a little noise before `iq`, then half a second of silence.
pub(crate) fn keyed_after_noise(iq: Vec<Complex<f32>>) -> Vec<Complex<f32>> {
    let mut keyed = complex_noise(1, 0.01, 19_200);
    keyed.extend(iq);
    with_tail(keyed, VOICE_RATE, 0.5)
}

/// Runs `decoder`'s fixture hissed and slipped: damage that costs events must be booked as
/// rejected, unless the decoder declares it has no frames to check, and then it rejects none.
/// What it skips for want of room it books either way.
pub(crate) fn books_its_losses(decoder: &dyn Decoder, expected: &Positive) {
    let type_id = &decoder.descriptor().type_id;
    let fixture = expected.fixture();
    let wanted = fixture.run(Script::Clean).events();
    for script in [Script::Hiss { seed: 0x11 }, Script::Slip] {
        let heard = fixture.run(script);
        if let Some(reason) = decoder.lossless() {
            assert_eq!(
                heard.losses().rejected(),
                0,
                "{type_id} says {reason}, yet booked {:?} {script:?}",
                heard.losses()
            );
            continue;
        }
        assert!(
            heard.events() >= wanted || heard.losses().rejected() > 0,
            "{type_id} read {} of {wanted} events {script:?} and booked none rejected",
            heard.events()
        );
    }
}

/// Runs `decoder`'s fixture watched and not: unwatched, nothing is drawn for the live view and
/// the same pictures finish; watched, the redraws copy in proportion to the finished pictures.
pub(crate) fn draws_only_for_a_viewer(decoder: &dyn Decoder, expected: &Positive) {
    if expected.pictures == 0 {
        return;
    }
    let type_id = &decoder.descriptor().type_id;
    let fixture = expected.fixture();
    let watched = fixture.watched(Script::Clean, true);
    let unwatched = fixture.watched(Script::Clean, false);
    assert_eq!(
        unwatched.live_bytes, 0,
        "{type_id} drew a live view for nobody"
    );
    assert!(
        unwatched.images == watched.images,
        "{type_id} finished other pictures unwatched"
    );
    let finished: usize = watched
        .images
        .iter()
        .map(|image| image.picture.bytes())
        .sum();
    assert!(
        finished == 0 || watched.live_bytes <= LIVE_SHARE * finished,
        "{type_id} copied {} bytes to show {finished}",
        watched.live_bytes
    );
}

/// Cuts `decoder`'s fixture halfway with a retune: what the decoder would hand out unfinished
/// had the signal just ended there comes out all the same, and so do a picture it was drawing
/// and text it holds unchecked.
pub(crate) fn hands_out_what_a_retune_cuts(decoder: &dyn Decoder, expected: &Positive) {
    let descriptor = decoder.descriptor();
    let type_id = &descriptor.type_id;
    let draws = descriptor
        .emits
        .iter()
        .any(|kind| sdrmm_wire::catalog().has(kind, Capability::Picture));
    let fixture = expected.fixture();
    let retuned = fixture.cut(Cut::Retuned);
    let left = fixture.cut(Cut::Left);
    assert!(
        left.after.cut_short() == 0 || retuned.after.cut_short() > 0,
        "{type_id} hands out what the signal cuts short, nothing when retuned"
    );
    if draws && (retuned.drawing || left.after.unfinished > 0) {
        assert!(
            retuned.after.unfinished > 0,
            "{type_id} lost the picture a retune cut short"
        );
    }
    if decoder.lossless().is_some() {
        assert!(
            left.after.text() == 0 || retuned.after.text() > 0,
            "{type_id} hands out text when the signal ends, none when retuned"
        );
    }
}

/// Runs `decoder`'s fixture, retunes and runs it again: a decoder that keeps its state over a
/// retune must read the second run as a fresh channel reads the first.
pub(crate) fn starts_over_on_a_retune(decoder: &dyn Decoder, expected: &Positive) {
    let Retune::Keeps(reason) = decoder.retune() else {
        return;
    };
    let type_id = &decoder.descriptor().type_id;
    let fixture = expected.fixture();
    let fresh = fixture.run(Script::Clean);
    let mut rig = Rig::open(&fixture);
    let delivered = fixture.delivered(Script::Clean, rig.rate);
    rig.feed(&delivered, &mut Heard::default());
    rig.retune();
    rig.out.reset();
    let mut again = Heard::default();
    rig.feed(&delivered, &mut again);
    assert_eq!(
        again.rendered(),
        fresh.rendered(),
        "{type_id} keeps its state over a retune ({reason}) and kept what the retune ends"
    );
}

/// Reads `decoder`'s fixture twice in blocks the channel was told of: it allocates only for
/// what it hands out, and keeps none of it.
pub(crate) fn finds_without_growing(decoder: &dyn Decoder, expected: &Positive) {
    let type_id = &decoder.descriptor().type_id;
    let fixture = expected.fixture();
    let rate = input_rate(&fixture.settings.params);
    let blocks = fixture.blocks(rate);
    let largest_block = blocks.iter().map(Vec::len).max().unwrap_or(0);
    let ctx = ChannelCtx {
        input_rate: rate,
        largest_block,
    };
    let mut channel = (fixture.open)(ctx, &fixture.settings).expect("builds");
    let first = read(channel.as_mut(), &blocks, rate);
    let again = read(channel.as_mut(), &blocks, rate);
    assert!(
        first.handed_out > 0 || !expected.proves_a_decode(),
        "{type_id} read nothing"
    );
    assert_first_find_holds(type_id, &first, &again);
}

/// Opens `decoder` on its defaults for the engine's longest block: one more such channel
/// reserves no more than its fixture allows.
pub(crate) fn reserves_within_its_bound(decoder: &dyn Decoder, expected: &Positive) {
    let descriptor = decoder.descriptor();
    let settings = descriptor.defaults.clone().expect("defaults");
    let rate = input_rate(&settings.params);
    let ctx = ChannelCtx {
        input_rate: rate,
        largest_block: longest_block(rate),
    };
    let held = reserved(|| create(ctx, &settings).expect("opens"));
    assert!(
        held <= expected.reserve as i64,
        "{} reserves {held} bytes as it opens, over the {} it may",
        descriptor.type_id,
        expected.reserve
    );
}

/// Runs `decoder`'s positive fixture and checks it read what it must, in kinds it declares.
pub(crate) fn check(decoder: &dyn Decoder, expected: &Positive) {
    let descriptor = decoder.descriptor();
    let type_id = &descriptor.type_id;
    let heard = expected.fixture().run(Script::Clean);
    if !expected.carries.is_empty() {
        assert!(
            !heard.kinds.is_empty(),
            "{type_id} produced nothing from its fixture"
        );
    }
    for kind in &heard.kinds {
        assert!(
            descriptor.emits.contains(kind),
            "{type_id} emitted {kind} but declares {:?}",
            descriptor.emits
        );
    }
    let rendered = heard.rendered();
    for carry in expected.carries {
        assert!(
            rendered.contains(carry),
            "{type_id} fixture read {rendered} and never carried {carry}"
        );
    }
    if let Some((lat, lon)) = expected.at {
        let places = heard.places();
        assert!(
            places.iter().any(|&(heard_lat, heard_lon)| {
                (heard_lat - lat).abs() < PLACE_TOLERANCE_DEG
                    && (heard_lon - lon).abs() < PLACE_TOLERANCE_DEG
            }),
            "{type_id} fixture placed {places:?} and never {lat}, {lon}"
        );
    }
    assert!(
        heard.audio_samples >= expected.audio_samples,
        "{type_id} fixture gave {} audio samples, short of {}",
        heard.audio_samples,
        expected.audio_samples
    );
    assert!(
        heard.pictures >= expected.pictures,
        "{type_id} fixture gave {} pictures, short of {}",
        heard.pictures,
        expected.pictures
    );
}
