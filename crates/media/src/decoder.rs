use std::ptr::NonNull;

use ffmpeg_the_third::{
    self as av, codec, ffi, frame,
    packet::Mut,
    software,
    util::format::{Pixel, Sample, sample::Type},
};

use super::{
    Codec, Payload,
    resampler::Resampler,
    viewing::{Fate, Viewing},
};
use sdrmm_codec::mp2::{FRAME_SAMPLES, Mp2Stream};
use sdrmm_decoder::{AUDIO_RATE, VideoPicture};

const MAX_VIDEO_THREADS: usize = 4;
/// Length of a picture whose stream names no rate, on the 90 kHz clock.
const PICTURE_TICKS: i64 = 3600;

unsafe extern "C" {
    /// `FFmpeg` 9 types the argument as `enum AVCodecID` where earlier releases take an `int`, so
    /// the generated binding changes with the installed library. Both share one C ABI, and the
    /// transparent `AVCodecID` wrapper matches it on every target, whatever integer the enum is.
    fn av_parser_init(codec_id: ffi::AVCodecID) -> *mut ffi::AVCodecParserContext;
}

fn parser_for(id: codec::Id) -> Option<NonNull<ffi::AVCodecParserContext>> {
    NonNull::new(unsafe { av_parser_init(id.into()) })
}

/// One elementary stream's decoder: MP2 in pure Rust, everything else through `FFmpeg`.
pub enum Decoder {
    Mp2(Box<Mp2Audio>),
    Av(Box<AvDecoder>),
}

impl Decoder {
    pub fn new(codec: &Codec) -> Result<Self, String> {
        let av = |decoder| Self::Av(Box::new(decoder));
        match codec {
            Codec::Mp2 => Mp2Audio::new().map(|audio| Self::Mp2(Box::new(audio))),
            Codec::Fdk(fdk) => AvDecoder::fdk(codec, &fdk.config).map(av),
            _ => AvDecoder::new(codec).map(av),
        }
    }

    pub fn recover(&mut self) -> Result<(), String> {
        match self {
            Self::Mp2(audio) => {
                audio.recover();
                Ok(())
            }
            Self::Av(decoder) => decoder.recover(),
        }
    }

    pub fn push(
        &mut self,
        bytes: &[u8],
        pts: Option<i64>,
        out: &mut Vec<(Option<i64>, Payload)>,
    ) -> Result<(), String> {
        match self {
            Self::Mp2(audio) => audio.push(bytes, pts, out),
            Self::Av(decoder) => decoder.push(bytes, pts, out),
        }
    }

    /// Whether someone watches the pictures. Unwatched, only keyframes are decoded.
    pub fn watch(&mut self, wanted: bool) {
        if let Self::Av(decoder) = self {
            decoder.viewing.wanted = wanted;
        }
    }

    /// Takes a buffer to draw a later picture into.
    pub fn lend(&mut self, rgb: Vec<u8>) {
        if let Self::Av(decoder) = self {
            decoder.spares.push(rgb);
        }
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn finish(&mut self, out: &mut Vec<(Option<i64>, Payload)>) -> Result<(), String> {
        match self {
            Self::Mp2(_) => Ok(()),
            Self::Av(decoder) => decoder.finish(out),
        }
    }
}

/// MPEG Layer II audio with the presentation time of each frame.
pub struct Mp2Audio {
    stream: Mp2Stream,
    next_pts: Option<i64>,
}

impl Mp2Audio {
    fn new() -> Result<Self, String> {
        Ok(Self {
            stream: Mp2Stream::new()?,
            next_pts: None,
        })
    }

    fn recover(&mut self) {
        self.stream.reset();
        self.next_pts = None;
    }

    /// `pts` belongs to the first frame that starts in `bytes`; later ones follow on from it.
    fn push(
        &mut self,
        bytes: &[u8],
        pts: Option<i64>,
        out: &mut Vec<(Option<i64>, Payload)>,
    ) -> Result<(), String> {
        let mut carried = self.stream.buffered() > 0;
        let mut start = pts;
        let mut failure = None;
        let next_pts = &mut self.next_pts;
        self.stream.push(bytes, |frame| match frame {
            Ok((header, pcm)) => {
                let frame_pts = if carried {
                    carried = false;
                    *next_pts
                } else {
                    start.take().or(*next_pts)
                };
                *next_pts = frame_pts
                    .map(|pts| pts + 90_000 * i64::from(FRAME_SAMPLES) / i64::from(header.rate));
                out.push((frame_pts, Payload::Audio(pcm.to_vec())));
            }
            Err(error) => {
                failure.get_or_insert(error);
            }
        });
        failure.map_or(Ok(()), |error| Err(error.to_owned()))
    }
}

pub struct AvDecoder {
    stream: Codec,
    next_pts: Option<i64>,
    pending_bytes: usize,
    parser: Option<NonNull<ffi::AVCodecParserContext>>,
    codec: codec::decoder::Opened,
    resampler: Option<Resampler>,
    scaler: Option<software::scaling::Context>,
    audio_spec: Option<(Sample, u32, Option<av::ChannelLayoutMask>)>,
    video_spec: Option<(Pixel, u32, u32, u32)>,
    rgb: frame::Video,
    spares: Vec<Vec<u8>>,
    viewing: Viewing,
    fields: u32,
}

/// A decoder handed noise complains to stderr about every frame it cannot make sense of, which
/// a receiver tuned away from a transmitter does constantly. Every one of those is already
/// reported through the channel's own error and frame counters, so the library's copy is
/// duplicate output that the process has to write from the decode thread.
fn silence_library_logging() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| av::util::log::set_level(av::util::log::Level::Fatal));
}

impl AvDecoder {
    pub fn recover(&mut self) -> Result<(), String> {
        if let Some(old) = self.parser {
            let parser = parser_for(self.stream.id())
                .ok_or_else(|| "Could not reset broadcast parser".to_owned())?;
            unsafe {
                ffi::av_parser_close(old.as_ptr());
            }
            self.parser = Some(parser);
        }
        self.pending_bytes = 0;
        self.codec.flush();
        self.resampler = None;
        self.audio_spec = None;
        self.next_pts = None;
        Ok(())
    }

    pub fn new(codec: &Codec) -> Result<Self, String> {
        silence_library_logging();
        let id = codec.id();
        let found =
            av::decoder::find(id).ok_or_else(|| format!("Decoder unavailable: {codec:?}"))?;
        let opened = open(found, &[])?;
        let parser = parser_for(id).ok_or_else(|| format!("Parser unavailable: {codec:?}"))?;
        Ok(Self::with(*codec, Some(parser), opened))
    }

    /// `FFmpeg`'s own parametric stereo assumes 32 QMF slots, so the 30-slot frames of DAB+
    /// and DRM HE-AAC v2 come out robotic. FDK takes raw blocks plus their config.
    pub fn fdk(codec: &Codec, config: &[u8]) -> Result<Self, String> {
        silence_library_logging();
        let found = av::decoder::find_by_name("libfdk_aac")
            .ok_or_else(|| "Decoder unavailable: FDK AAC".to_owned())?;
        let opened = open(found, config)?;
        Ok(Self::with(*codec, None, opened))
    }

    fn with(
        stream: Codec,
        parser: Option<NonNull<ffi::AVCodecParserContext>>,
        codec: codec::decoder::Opened,
    ) -> Self {
        Self {
            stream,
            next_pts: None,
            pending_bytes: 0,
            parser,
            codec,
            resampler: None,
            scaler: None,
            audio_spec: None,
            video_spec: None,
            rgb: frame::Video::empty(),
            spares: Vec::new(),
            viewing: Viewing::default(),
            fields: 0,
        }
    }

    pub fn push(
        &mut self,
        bytes: &[u8],
        pts: Option<i64>,
        out: &mut Vec<(Option<i64>, Payload)>,
    ) -> Result<(), String> {
        let Some(parser) = self.parser else {
            let mut packet = av::Packet::copy(bytes);
            packet.set_pts(pts);
            self.codec.send_packet(&packet).map_err(|e| e.to_string())?;
            return self.receive(out);
        };
        let mut padded =
            Vec::with_capacity(bytes.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize);
        padded.extend_from_slice(bytes);
        padded.resize(padded.capacity(), 0);
        let mut used = 0;
        while used < bytes.len() {
            let mut packet_data = std::ptr::null_mut();
            let mut packet_size = 0;
            let consumed = unsafe {
                ffi::av_parser_parse2(
                    parser.as_ptr(),
                    self.codec.as_mut_ptr(),
                    &raw mut packet_data,
                    &raw mut packet_size,
                    padded[used..].as_ptr(),
                    (bytes.len() - used) as i32,
                    if used == 0 {
                        pts.unwrap_or(ffi::AV_NOPTS_VALUE)
                    } else {
                        ffi::AV_NOPTS_VALUE
                    },
                    ffi::AV_NOPTS_VALUE,
                    -1,
                )
            };
            if consumed < 0 || (consumed == 0 && packet_size == 0) {
                return Err(format!(
                    "Invalid {kind:?} elementary stream",
                    kind = self.stream
                ));
            }
            self.pending_bytes = self.pending_bytes.saturating_add(consumed.max(0) as usize);
            if self.pending_bytes > 8 * 1024 * 1024 || packet_size > 8 * 1024 * 1024 {
                return Err("Broadcast elementary-stream frame exceeds 8 MiB".to_owned());
            }
            if packet_size > 0 {
                self.pending_bytes = 0;
                let mut packet = av::Packet::copy(unsafe {
                    std::slice::from_raw_parts(packet_data, packet_size as usize)
                });
                let parsed = unsafe { parser.as_ref() };
                let pts = (parsed.pts != ffi::AV_NOPTS_VALUE).then_some(parsed.pts);
                packet.set_pts(pts);
                if self.stream.video() {
                    self.number(&mut packet, starts_clean(parsed));
                }
                self.codec.send_packet(&packet).map_err(|e| e.to_string())?;
                self.receive(out)?;
                if self.stream.video() && self.viewing.skipping() && self.ends_picture(parsed) {
                    let pts = pts.or(self.next_pts);
                    self.next_pts = pts.map(|pts| pts + self.picture_ticks());
                    out.push((pts, Payload::Unseen));
                }
            }
            used += consumed as usize;
        }
        Ok(())
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn finish(&mut self, out: &mut Vec<(Option<i64>, Payload)>) -> Result<(), String> {
        let mut data = std::ptr::null_mut();
        let mut length = 0;
        if let Some(parser) = self.parser {
            unsafe {
                ffi::av_parser_parse2(
                    parser.as_ptr(),
                    self.codec.as_mut_ptr(),
                    &raw mut data,
                    &raw mut length,
                    std::ptr::null(),
                    0,
                    ffi::AV_NOPTS_VALUE,
                    ffi::AV_NOPTS_VALUE,
                    -1,
                );
            }
        }
        if length > 0 {
            let mut packet =
                av::Packet::copy(unsafe { std::slice::from_raw_parts(data, length as usize) });
            if let Some(parser) = self.parser
                && self.stream.video()
            {
                self.number(&mut packet, starts_clean(unsafe { parser.as_ref() }));
            }
            self.codec.send_packet(&packet).map_err(|e| e.to_string())?;
            self.receive(out)?;
        }
        self.codec.send_eof().map_err(|e| e.to_string())?;
        self.receive(out)
    }

    /// Numbers a coded picture. The number is no address: it rides in the packet's opaque
    /// pointer, which the decoder copies to the picture.
    fn number(&mut self, packet: &mut av::Packet, keyframe: bool) {
        let (number, discard) = self.viewing.coded(keyframe);
        unsafe {
            (*packet.as_mut_ptr()).opaque = std::ptr::without_provenance_mut(number);
            if let Some(discard) = discard {
                (*self.codec.as_mut_ptr()).skip_frame = discard.into();
            }
        }
    }

    /// Whether the packet parsed ends a picture: every one but the first field of two.
    fn ends_picture(&mut self, parsed: &ffi::AVCodecParserContext) -> bool {
        let field = [
            ffi::AVPictureStructure::TOP_FIELD,
            ffi::AVPictureStructure::BOTTOM_FIELD,
        ]
        .contains(&parsed.picture_structure);
        self.fields = if field { self.fields + 1 } else { 0 };
        self.fields.is_multiple_of(2)
    }

    fn picture_ticks(&self) -> i64 {
        self.codec
            .frame_rate()
            .filter(|rate| rate.numerator() > 0 && rate.denominator() > 0)
            .map_or(PICTURE_TICKS, |rate| {
                90000 * i64::from(rate.denominator()) / i64::from(rate.numerator())
            })
            .max(1)
    }

    fn receive(&mut self, out: &mut Vec<(Option<i64>, Payload)>) -> Result<(), String> {
        loop {
            if self.stream.video() {
                let mut frame = frame::Video::empty();
                match self.codec.receive_frame(&mut frame) {
                    Ok(()) => {
                        let fate = self.viewing.decoded(number_of(&frame));
                        if fate == Fate::Counted {
                            continue;
                        }
                        let pts = frame.pts().or(self.next_pts);
                        self.next_pts = pts.map(|pts| pts + self.picture_ticks());
                        let payload = if fate == Fate::Shown {
                            Payload::Video(self.picture(&frame)?)
                        } else {
                            Payload::Unseen
                        };
                        out.push((pts, payload));
                    }
                    Err(av::Error::Eof) => return Ok(()),
                    Err(av::Error::Other { errno })
                        if std::io::Error::from_raw_os_error(errno).kind()
                            == std::io::ErrorKind::WouldBlock =>
                    {
                        return Ok(());
                    }
                    Err(error) => return Err(error.to_string()),
                }
            } else {
                let mut frame = frame::Audio::empty();
                match self.codec.receive_frame(&mut frame) {
                    Ok(()) => {
                        let pcm = self.samples(&frame)?;
                        let pts = frame.pts().or(self.next_pts);
                        self.next_pts = pts.map(|pts| {
                            pts + 90000 * frame.samples() as i64 / i64::from(frame.rate())
                        });
                        out.push((pts, Payload::Audio(pcm)));
                    }
                    Err(av::Error::Eof) => return Ok(()),
                    Err(av::Error::Other { errno })
                        if std::io::Error::from_raw_os_error(errno).kind()
                            == std::io::ErrorKind::WouldBlock =>
                    {
                        return Ok(());
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
        }
    }

    fn samples(&mut self, frame: &frame::Audio) -> Result<Vec<f32>, String> {
        let spec = (frame.format(), frame.rate(), frame.ch_layout().mask());
        if !(8000..=192000).contains(&frame.rate())
            || frame.samples() > 8192
            || !(1..=8).contains(&frame.ch_layout().channels())
        {
            return Err("Unsupported broadcast audio geometry".to_owned());
        }
        if self.audio_spec != Some(spec) {
            self.resampler = Some(Resampler::new(frame)?);
            self.audio_spec = Some(spec);
        }
        let capacity = (frame.samples() * AUDIO_RATE as usize / frame.rate() as usize) + 256;
        let mut converted = frame::Audio::new(
            Sample::F32(Type::Packed),
            capacity,
            av::ChannelLayoutMask::STEREO,
        );
        converted.set_rate(AUDIO_RATE);
        let Some(resampler) = &mut self.resampler else {
            return Err("Audio resampler missing".to_owned());
        };
        resampler.run(frame, &mut converted)?;
        let mut pcm = Vec::with_capacity(converted.samples() * 2);
        for &(left, right) in converted.plane::<(f32, f32)>(0) {
            if !left.is_finite() || !right.is_finite() {
                return Err("Non-finite broadcast audio".to_owned());
            }
            pcm.extend_from_slice(&[left.clamp(-1.0, 1.0), right.clamp(-1.0, 1.0)]);
        }
        Ok(pcm)
    }

    fn picture(&mut self, frame: &frame::Video) -> Result<VideoPicture, String> {
        let aspect = frame.aspect_ratio();
        let width = if aspect.numerator() > 0 && aspect.denominator() > 0 {
            (u64::from(frame.width()) * aspect.numerator() as u64 + aspect.denominator() as u64 / 2)
                / aspect.denominator() as u64
        } else {
            u64::from(frame.width())
        };
        if width == 0 || width > 4096 {
            return Err("Unsupported broadcast video display width".to_owned());
        }
        let spec = (frame.format(), frame.width(), frame.height(), width as u32);
        if spec.1 == 0 || spec.2 == 0 || spec.1 > 4096 || spec.2 > 2160 {
            return Err("Unsupported broadcast video dimensions".to_owned());
        }
        if self.video_spec != Some(spec) {
            self.scaler = Some(
                software::scaling::Context::get(
                    spec.0,
                    spec.1,
                    spec.2,
                    Pixel::RGB24,
                    spec.3,
                    spec.2,
                    software::scaling::Flags::BILINEAR,
                )
                .map_err(|e| e.to_string())?,
            );
            self.rgb = frame::Video::empty();
            self.video_spec = Some(spec);
        }
        let Some(scaler) = &mut self.scaler else {
            return Err("Video scaler missing".to_owned());
        };
        scaler
            .run(frame, &mut self.rgb)
            .map_err(|e| e.to_string())?;
        let width = spec.3 as usize;
        let height = spec.2 as usize;
        let mut rgb = self.spares.pop().unwrap_or_default();
        rgb.clear();
        rgb.reserve_exact(width * height * 3);
        for row in self.rgb.data(0).chunks(self.rgb.stride(0)).take(height) {
            rgb.extend_from_slice(&row[..width * 3]);
        }
        Ok(VideoPicture::new(
            spec.3 as u16,
            spec.2 as u16,
            Vec::new(),
            rgb,
        ))
    }
}

fn number_of(frame: &frame::Video) -> usize {
    unsafe { (*frame.as_ptr()).opaque }.addr()
}

/// Whether decoding can start at the picture parsed. A parser that marks no keyframes, as the
/// one for MPEG-2, still names the picture type.
fn starts_clean(parsed: &ffi::AVCodecParserContext) -> bool {
    parsed.key_frame == 1
        || (parsed.key_frame < 0 && parsed.pict_type == ffi::AVPictureType::I.0 as i32)
}

/// Threads a decoder of `medium` runs on. A frame-threaded one hands each picture out a frame
/// later per extra thread, which the decode lead has to cover.
fn threads_for(medium: av::media::Type) -> i32 {
    if medium != av::media::Type::Video {
        return 1;
    }
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(MAX_VIDEO_THREADS) as i32
}

fn open(codec: av::Codec, extradata: &[u8]) -> Result<codec::decoder::Opened, String> {
    let mut context = codec::Context::new_with_codec(codec);
    unsafe {
        let raw = context.as_mut_ptr();
        (*raw).max_pixels = 4096 * 2160;
        (*raw).pkt_timebase = ffi::AVRational { num: 1, den: 90000 };
        if !extradata.is_empty() {
            let padded = extradata.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize;
            let buffer = ffi::av_mallocz(padded).cast::<u8>();
            if buffer.is_null() {
                return Err("Decoder configuration allocation failed".to_owned());
            }
            std::ptr::copy_nonoverlapping(extradata.as_ptr(), buffer, extradata.len());
            (*raw).extradata = buffer;
            (*raw).extradata_size = extradata.len() as i32;
        }
    }
    let threads = threads_for(codec.medium());
    unsafe {
        let raw = context.as_mut_ptr();
        (*raw).thread_count = threads;
        (*raw).thread_type = ffi::FF_THREAD_FRAME | ffi::FF_THREAD_SLICE;
        (*raw).flags |= ffi::AV_CODEC_FLAG_COPY_OPAQUE as i32;
    }
    context.decoder().open_as(codec).map_err(|e| e.to_string())
}

impl Drop for AvDecoder {
    fn drop(&mut self) {
        if let Some(parser) = self.parser {
            unsafe {
                ffi::av_parser_close(parser.as_ptr());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anamorphic_frames_are_resampled_to_square_pixels() {
        let mut decoder = AvDecoder::new(&Codec::Mpeg2).expect("decoder");
        let mut source = frame::Video::new(Pixel::RGB24, 720, 576);
        source.data_mut(0).fill(127);
        unsafe {
            (*source.as_mut_ptr()).sample_aspect_ratio = ffi::AVRational { num: 64, den: 45 };
        }
        let picture = decoder.picture(&source).expect("picture");
        assert_eq!((picture.width, picture.height), (1024, 576));
        assert_eq!(picture.rgb.len(), 1024 * 576 * 3);
        assert!(picture.rgb.iter().all(|&sample| sample.abs_diff(127) <= 1));
        unsafe {
            (*source.as_mut_ptr()).sample_aspect_ratio = ffi::AVRational { num: 1000, den: 1 };
        }
        assert!(decoder.picture(&source).is_err());
    }
}
