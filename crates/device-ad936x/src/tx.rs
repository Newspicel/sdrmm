use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use sdrmm_device::{DeviceError, Direction, DuplexState, Sample, TxStream, lock};

use crate::{
    chip::REGISTER_ATTR,
    convert::to_elements,
    iio::{
        Link, close_buffer, mask, open_buffer, read_debug, set_remote_timeout, write_buf,
        write_debug,
    },
    layout::Stream,
    source::Source,
};

const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const REMOTE_TIMEOUT: Duration = Duration::from_secs(2);
/// The transmit core's status register.
const STATUS: u32 = 0x8000_0088;
/// Raised in the status register when the core ran out of samples. Writing it lowers it.
const UNDERFLOW: u32 = 1;
const STATUS_EVERY: Duration = Duration::from_millis(250);
/// How long a stretch one buffer holds, memory allowing. The radio starts on a buffer only once
/// it has all of it, so a burst that fits goes out without a hole however the link stalls.
const WHOLE: Duration = Duration::from_millis(350);
const MAX_BUFFER_BYTES: usize = 4 << 20;
const ALIGN: usize = 8;

/// The transmit buffer for `rate`: `WHOLE` of it, never less than `least` samples.
pub(crate) fn buffer_samples(rate: f64, sample_bytes: usize, least: usize) -> usize {
    let most = (MAX_BUFFER_BYTES / sample_bytes.max(1)).max(least);
    let wanted = if rate.is_finite() && rate > 0.0 {
        (rate * WHOLE.as_secs_f64()) as usize
    } else {
        least
    };
    wanted.clamp(least, most).div_ceil(ALIGN) * ALIGN
}

/// Counts the times the radio ran out of samples inside a burst. The flag stands whenever
/// nothing is sent, so it is lowered once a burst is under way and read from then on.
#[derive(Debug, Default)]
struct Underflows {
    count: u64,
    watched: Option<Instant>,
    unreadable: bool,
}

impl Underflows {
    /// Takes stock after a buffer went out at `now`, the last of its burst with `end_burst`.
    fn watch(&mut self, link: &mut Link, device: &str, now: Instant, end_burst: bool) {
        if self.unreadable {
            return;
        }
        let dry = match self.watched {
            None => lower(link, device).map(|()| false),
            Some(last) if end_burst || now.duration_since(last) >= STATUS_EVERY => {
                ran_dry(link, device)
            }
            Some(_) => return,
        };
        match dry {
            Ok(dry) => {
                self.count += u64::from(dry);
                self.watched = (!end_burst).then_some(now);
            }
            Err(e) => {
                tracing::warn!("{device} does not say when it runs out of samples: {e}");
                self.unreadable = true;
            }
        }
    }
}

fn lower(link: &mut Link, device: &str) -> Result<(), DeviceError> {
    write_debug(
        link,
        device,
        REGISTER_ATTR,
        &format!("{STATUS:#x} {UNDERFLOW:#x}"),
    )
}

fn ran_dry(link: &mut Link, device: &str) -> Result<bool, DeviceError> {
    write_debug(link, device, REGISTER_ATTR, &format!("{STATUS:#x}"))?;
    let text = read_debug(link, device, REGISTER_ATTR)?;
    let status = u32::from_str_radix(text.trim().trim_start_matches("0x"), 16)
        .map_err(|_| DeviceError::Io(format!("{text:?} is not a status")))?;
    let dry = status & UNDERFLOW != 0;
    if dry {
        lower(link, device)?;
    }
    Ok(dry)
}

/// The transmit buffer of one radio, held open for as long as the stream is.
pub(crate) struct Ad936xTx {
    link: Option<Link>,
    device: String,
    stream: Stream,
    lanes: usize,
    samples: usize,
    whole: Duration,
    bytes: Vec<u8>,
    frame: Vec<Sample>,
    underflows: Underflows,
    duplex: Arc<Mutex<DuplexState>>,
}

impl Ad936xTx {
    pub(crate) fn open(
        source: &Source,
        stream: &Stream,
        lanes: usize,
        samples: usize,
        rate: f64,
        duplex: Arc<Mutex<DuplexState>>,
    ) -> Result<Self, DeviceError> {
        let mut link = Link::new(source.open()?);
        set_remote_timeout(&mut link, REMOTE_TIMEOUT)?;
        let elements = stream.elements(0, lanes);
        open_buffer(
            &mut link,
            &stream.device,
            samples,
            &mask(&elements, stream.scan_total),
        )?;
        tracing::debug!(
            device = stream.device,
            lanes,
            samples,
            "ad936x transmit buffer opened"
        );
        Ok(Self {
            link: Some(link),
            device: stream.device.clone(),
            stream: stream.clone(),
            lanes,
            samples,
            whole: whole(samples, rate),
            bytes: Vec::new(),
            frame: Vec::new(),
            underflows: Underflows::default(),
            duplex,
        })
    }

    /// Sends one buffer's worth and reports what the radio took.
    ///
    /// IIOD acknowledges the request before the payload and again after it, so a buffer the radio
    /// will not take costs nothing but the first answer.
    fn send(&mut self) -> Result<usize, DeviceError> {
        let Some(link) = self.link.as_mut() else {
            return Err(DeviceError::Io("transmit stream is stopped".to_string()));
        };
        link.send(&write_buf(&self.device, self.bytes.len()))?;
        link.answer("offer a transmit buffer", WRITE_TIMEOUT)?;
        link.transport().send(&self.bytes)?;
        link.answer("hand over a transmit buffer", WRITE_TIMEOUT)
    }

    /// Gives the buffer and the transmit claim back, once: a stream that was stopped and is
    /// then dropped must not release a claim a newer stream has since taken.
    fn release(&mut self) {
        let Some(mut link) = self.link.take() else {
            return;
        };
        close_buffer(&mut link, &self.device);
        link.close();
        lock(&self.duplex).release(Direction::Tx);
    }
}

/// How long `samples` last at `rate`.
fn whole(samples: usize, rate: f64) -> Duration {
    if rate.is_finite() && rate > 0.0 {
        Duration::from_secs_f64(samples as f64 / rate)
    } else {
        Duration::ZERO
    }
}

/// Lays the first `most` samples of the lanes out the way the buffer carries them: one sample
/// of each, in lane order.
fn interleave(channels: &[&[Sample]], most: usize, out: &mut Vec<Sample>) -> usize {
    let span = channels
        .iter()
        .map(|lane| lane.len())
        .min()
        .unwrap_or(0)
        .min(most);
    out.clear();
    out.reserve(span * channels.len());
    for index in 0..span {
        for lane in channels {
            out.push(lane[index]);
        }
    }
    span
}

impl TxStream for Ad936xTx {
    fn write_channels(
        &mut self,
        channels: &[&[Sample]],
        _timeout: Duration,
        end_burst: bool,
    ) -> Result<usize, DeviceError> {
        if channels.len() != self.lanes {
            return Err(DeviceError::Unsupported(format!(
                "this radio transmits on {} lanes, got {}",
                self.lanes,
                channels.len()
            )));
        }
        let span = interleave(channels, self.samples, &mut self.frame);
        if span == 0 {
            return Ok(0);
        }
        let end_burst = end_burst && channels.iter().all(|lane| lane.len() == span);
        let frame = std::mem::take(&mut self.frame);
        to_elements(&frame, self.stream.format, &mut self.bytes);
        self.frame = frame;
        let accepted = self.send()?;
        if let Some(link) = self.link.as_mut() {
            self.underflows
                .watch(link, &self.device, Instant::now(), end_burst);
        }
        Ok(accepted / self.stream.sample_bytes(self.lanes).max(1))
    }

    fn underflows(&self) -> u64 {
        self.underflows.count
    }

    fn whole(&self) -> Duration {
        self.whole
    }

    fn stop(&mut self) -> Result<(), DeviceError> {
        self.release();
        Ok(())
    }
}

impl Drop for Ad936xTx {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_device::lock;

    use super::*;
    use crate::iio::testing::Scripted;

    fn samples(values: &[f32]) -> Vec<Sample> {
        values.iter().map(|v| Sample::new(*v, 0.0)).collect()
    }

    const DAC: &str = "cf-ad9361-dds-core-lpc";

    fn sent(transport: &Scripted) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut *lock(&transport.sent))).into_owned()
    }

    #[test]
    fn a_burst_the_radio_ran_dry_in_is_counted_and_the_flag_lowered() {
        let transport = Scripted::with(&[b"15\n"]);
        let mut link = Link::new(transport.clone());
        let mut underflows = Underflows::default();
        let start = Instant::now();
        underflows.watch(&mut link, DAC, start, false);
        assert_eq!(
            sent(&transport),
            format!("WRITE {DAC} DEBUG direct_reg_access 15\r\n0x80000088 0x1\0"),
            "the flag that stood while nothing was sent is lowered, not read"
        );
        underflows.watch(&mut link, DAC, start + STATUS_EVERY / 2, false);
        assert_eq!(sent(&transport), "", "too soon to ask again");
        transport.feed(&[b"11\n", b"3\n", b"0x1\n", b"15\n"]);
        underflows.watch(&mut link, DAC, start + STATUS_EVERY, false);
        assert_eq!(underflows.count, 1);
        assert!(
            sent(&transport).ends_with("0x80000088 0x1\0"),
            "lowered again"
        );
        transport.feed(&[b"11\n", b"3\n", b"0x0\n"]);
        underflows.watch(&mut link, DAC, start + STATUS_EVERY, true);
        assert_eq!(
            underflows.count, 1,
            "the end of a burst is read whenever it comes"
        );
        transport.feed(&[b"15\n"]);
        underflows.watch(&mut link, DAC, start + STATUS_EVERY, false);
        assert!(
            sent(&transport).contains("0x80000088 0x1"),
            "the next burst starts over"
        );
        assert_eq!(underflows.count, 1);
    }

    #[test]
    fn a_radio_without_the_register_is_asked_once() {
        let transport = Scripted::with(&[b"-2\n"]);
        let mut link = Link::new(transport.clone());
        let mut underflows = Underflows::default();
        let start = Instant::now();
        underflows.watch(&mut link, DAC, start, false);
        assert!(!sent(&transport).is_empty());
        underflows.watch(&mut link, DAC, start + STATUS_EVERY, true);
        assert_eq!(sent(&transport), "");
        assert_eq!(underflows.count, 0);
    }

    #[test]
    fn lanes_are_laid_out_one_sample_of_each_in_turn() {
        let first = samples(&[1.0, 3.0, 5.0]);
        let second = samples(&[2.0, 4.0, 6.0]);
        let mut out = Vec::new();
        let span = interleave(&[&first, &second], usize::MAX, &mut out);
        assert_eq!(span, 3);
        assert_eq!(
            out.iter().map(|s| s.re).collect::<Vec<_>>(),
            vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]
        );
    }

    #[test]
    fn lanes_of_different_lengths_send_only_what_every_lane_has() {
        let first = samples(&[1.0, 3.0, 5.0]);
        let second = samples(&[2.0]);
        let mut out = Vec::new();
        assert_eq!(interleave(&[&first, &second], usize::MAX, &mut out), 1);
        assert_eq!(out.iter().map(|s| s.re).collect::<Vec<_>>(), vec![1.0, 2.0]);
    }

    #[test]
    fn no_more_than_one_buffer_is_laid_out() {
        let first = samples(&[1.0, 3.0, 5.0]);
        let second = samples(&[2.0, 4.0, 6.0]);
        let mut out = Vec::new();
        assert_eq!(interleave(&[&first, &second], 2, &mut out), 2);
        assert_eq!(out.len(), 4);
    }

    #[test]
    fn a_buffer_holds_a_burst_whole_within_the_memory_it_may_take() {
        assert_eq!(buffer_samples(1e6, 8, 20_000), 350_000);
        assert_eq!(whole(350_000, 1e6), Duration::from_millis(350));
        assert_eq!(buffer_samples(20e6, 8, 400_000), 524_288, "4 MiB of it");
        assert_eq!(buffer_samples(1e3, 8, 4_096), 4_096, "never less");
        assert_eq!(buffer_samples(f64::NAN, 8, 4_096), 4_096);
        assert_eq!(whole(4_096, 0.0), Duration::ZERO);
    }

    #[test]
    fn one_lane_is_laid_out_as_it_came() {
        let only = samples(&[1.0, 2.0]);
        let mut out = Vec::new();
        assert_eq!(interleave(&[&only], usize::MAX, &mut out), 2);
        assert_eq!(out, only);
    }

    #[test]
    fn nothing_to_send_is_not_an_error() {
        let empty: Vec<Sample> = Vec::new();
        let mut out = Vec::new();
        assert_eq!(interleave(&[&empty], usize::MAX, &mut out), 0);
        assert!(out.is_empty());
        assert_eq!(interleave(&[], usize::MAX, &mut out), 0);
    }
}
