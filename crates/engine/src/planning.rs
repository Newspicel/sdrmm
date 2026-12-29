use std::{ops::Deref, sync::Arc};

use sdrmm_decoder::{ChannelError, Decoder};
use sdrmm_device::{DeviceError, check_stream_settings};
use sdrmm_wire::{
    BandMiss, Capabilities, ChannelBand, ChannelDescriptor, ChannelInfo, ChannelParams,
    ChannelSettings, DcArtifact, DeviceSettings, StreamSettings,
};

use crate::{DEFAULT_CENTER_HZ, EngineError, center_of, sample_rate_of};

/// A registered decoder read as its descriptor. Looking one up clones two `Arc`s and no
/// descriptor, so planning can ask per channel on every pass.
pub(crate) struct Described(Arc<dyn Decoder>);

impl Deref for Described {
    type Target = ChannelDescriptor;

    fn deref(&self) -> &ChannelDescriptor {
        self.0.descriptor()
    }
}

impl Described {
    /// `settings` as the decoder reads them, on a channel that holds `held`. The engine holds
    /// these, so a face shows the settings in effect, and what was asked comes back once the
    /// decoder takes it.
    pub(crate) fn shaped(
        &self,
        held: Option<&ChannelSettings>,
        mut settings: ChannelSettings,
    ) -> Result<ChannelSettings, EngineError> {
        let held = held.map(|held| &held.params);
        settings.params = sdrmm_decoder::reshape(self.0.as_ref(), held, &settings.params)?;
        Ok(settings)
    }

    /// `settings` shaped again from what was asked, for a decoder that replaced the one that
    /// shaped them.
    pub(crate) fn reshaped(
        &self,
        settings: &ChannelSettings,
    ) -> Result<ChannelSettings, EngineError> {
        self.shaped(
            None,
            ChannelSettings {
                params: settings.params.asking(),
                ..settings.clone()
            },
        )
    }
}

pub(crate) fn descriptor_for(params: &ChannelParams) -> Result<Described, EngineError> {
    let type_id = params.type_id();
    sdrmm_decoder::registry()
        .find(type_id)
        .cloned()
        .map(Described)
        .ok_or_else(|| ChannelError::UnknownType(type_id.to_owned()).into())
}

pub(crate) fn validate_channel(
    descriptor: &ChannelDescriptor,
    settings: &ChannelSettings,
) -> Result<(), EngineError> {
    settings
        .check_limits(&descriptor.settings)
        .map_err(|reason| EngineError::from(ChannelError::InvalidSettings(reason)))?;
    if settings.blanker.enabled && !descriptor.has_audio {
        return Err(ChannelError::InvalidSettings(format!(
            "{} produces no audio, so it has no use for a noise blanker",
            descriptor.type_id
        ))
        .into());
    }
    Ok(())
}

pub(crate) fn hears(
    capabilities: &Capabilities,
    tuning: &DeviceSettings,
    stream: u32,
    settings: &ChannelSettings,
) -> bool {
    hears_at(
        center_of(tuning, stream, capabilities.per_stream),
        sample_rate_of(tuning),
        settings,
    )
}

pub(crate) fn hears_at(center_hz: f64, rate: f64, settings: &ChannelSettings) -> bool {
    let (low, high) = sdrmm_decoder::occupied_band(&settings.params);
    crate::runtime::reaches(settings.frequency_hz - center_hz, low, high, rate)
}

pub(crate) fn tuner_reaches(capabilities: &Capabilities, hz: f64) -> bool {
    capabilities.freq_ranges.is_empty()
        || capabilities
            .freq_ranges
            .iter()
            .any(|r| hz >= r.min && hz <= r.max)
}

pub(crate) fn band_miss(
    capabilities: &Capabilities,
    rate: f64,
    follows_decoders: bool,
    settings: &ChannelSettings,
) -> BandMiss {
    let (low, high) = sdrmm_decoder::occupied_band(&settings.params);
    let Some(span) = tuning_span(settings.frequency_hz, low, high, rate) else {
        return BandMiss::TooWide {
            needs_hz: high - low,
            top_rate_hz: top_rate_hz(capabilities),
        };
    };
    if !tuner_meets(capabilities, span) {
        BandMiss::OffTuner
    } else if follows_decoders {
        BandMiss::Crowded
    } else {
        BandMiss::TunedAway
    }
}

fn top_rate_hz(capabilities: &Capabilities) -> Option<f64> {
    capabilities
        .sample_rates
        .iter()
        .copied()
        .chain(
            capabilities
                .sample_rate_ranges
                .iter()
                .map(|range| range.max),
        )
        .reduce(f64::max)
}

fn tuner_meets(capabilities: &Capabilities, (low, high): Span) -> bool {
    capabilities.freq_ranges.is_empty()
        || capabilities
            .freq_ranges
            .iter()
            .any(|range| range.min <= high && low <= range.max)
}

/// Room left between the DC term at the centre and the edge of a channel it must not sit in.
const LO_ARTIFACT_MARGIN_HZ: f64 = 2_000.0;

/// A centre stepped aside from a decoder lands on this grid, so the dial reads a round number.
const CENTRE_GRID_HZ: f64 = 1_000.0;

/// The offsets around a channel the DC term must stay out of: its band and a margin.
fn keep_out(params: &ChannelParams) -> ChannelBand {
    ChannelBand::from(sdrmm_decoder::occupied_band(params)).widened(LO_ARTIFACT_MARGIN_HZ)
}

/// Whether the centre, where a zero-IF front end lands its DC term, sits inside no channel.
#[cfg(test)]
pub(crate) fn centre_clears_channels(
    settings: &DeviceSettings,
    capabilities: &Capabilities,
    channels: &[ChannelInfo],
) -> bool {
    centre_clears(settings, capabilities, channels, &keep_outs(channels))
}

fn keep_outs(channels: &[ChannelInfo]) -> Vec<ChannelBand> {
    channels
        .iter()
        .map(|channel| keep_out(&channel.settings.params))
        .collect()
}

fn centre_clears(
    settings: &DeviceSettings,
    capabilities: &Capabilities,
    channels: &[ChannelInfo],
    keep_outs: &[ChannelBand],
) -> bool {
    channels.iter().zip(keep_outs).all(|(channel, keep_out)| {
        let center_hz = settings
            .for_stream(channel.stream, &capabilities.per_stream)
            .center_hz
            .unwrap_or(DEFAULT_CENTER_HZ);
        let offset_hz = center_hz - channel.settings.frequency_hz;
        offset_hz < keep_out.low_hz || offset_hz > keep_out.high_hz
    })
}

/// Whether the front end removes its DC term: the operator's choice, starting on for hardware
/// known to land one and never for a source without a front end.
pub(crate) fn dc_block(capabilities: &Capabilities, settings: &DeviceSettings) -> bool {
    match capabilities.dc_artifact {
        DcArtifact::None => false,
        DcArtifact::Managed => settings.dc_block.unwrap_or(true),
        DcArtifact::Operator => settings.dc_block.unwrap_or(false),
    }
}

pub(crate) fn validate_streams(
    capabilities: &Capabilities,
    delta: &DeviceSettings,
) -> Result<(), EngineError> {
    check_stream_settings(delta, capabilities)?;
    for entry in &delta.streams {
        if let Some(hz) = entry.center_hz
            && !tuner_reaches(capabilities, hz)
        {
            return Err(DeviceError::Unsupported(format!(
                "streams[{}].center_hz: {hz} Hz is outside this device's tuning range",
                entry.stream
            ))
            .into());
        }
    }
    Ok(())
}

const SPAN_EPSILON_HZ: f64 = 1e-6;

/// The lowest and highest centre that carries a signal.
pub(crate) type Span = (f64, f64);

fn frequency_key(hz: f64) -> u64 {
    let bits = hz.to_bits();
    if hz.is_sign_negative() {
        !bits
    } else {
        bits ^ (1 << 63)
    }
}

fn key_frequency(key: u64) -> f64 {
    f64::from_bits(if key & (1 << 63) == 0 {
        !key
    } else {
        key ^ (1 << 63)
    })
}

fn first_frequency(mut holds: impl FnMut(f64) -> bool) -> f64 {
    let mut low = frequency_key(-f64::MAX);
    let mut high = frequency_key(f64::MAX);
    while low < high {
        let middle = low + (high - low) / 2;
        if holds(key_frequency(middle)) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    key_frequency(low)
}

pub(crate) fn tuning_span(frequency: f64, low: f64, high: f64, rate: f64) -> Option<Span> {
    if !frequency.is_finite()
        || !low.is_finite()
        || !high.is_finite()
        || !rate.is_finite()
        || rate <= 0.0
    {
        return None;
    }
    let lowest = first_frequency(|center| (frequency - center) + high <= rate / 2.0);
    let highest =
        -first_frequency(|negative_center| (frequency + negative_center) + low >= -rate / 2.0);
    (lowest <= highest).then_some((lowest, highest))
}

fn feasible_span(channel: &ChannelInfo, rate: f64) -> Option<Span> {
    let (low, high) = sdrmm_decoder::occupied_band(&channel.settings.params);
    tuning_span(channel.settings.frequency_hz, low, high, rate)
}

fn holds(span: Span, center_hz: f64) -> bool {
    span.0 <= center_hz && center_hz <= span.1
}

fn covered_count(spans: &[Span], center_hz: f64) -> usize {
    spans.iter().filter(|span| holds(**span, center_hz)).count()
}

fn narrowest_margin_hz(spans: &[Span], center_hz: f64) -> f64 {
    spans
        .iter()
        .filter(|span| holds(**span, center_hz))
        .map(|(low, high)| (center_hz - low).min(high - center_hz))
        .fold(f64::INFINITY, f64::min)
}

fn with_center(
    settings: &DeviceSettings,
    capabilities: &Capabilities,
    stream: u32,
    center_hz: f64,
) -> DeviceSettings {
    let mut probe = settings.clone();
    if capabilities.per_stream.tuning {
        match probe.streams.iter_mut().find(|s| s.stream == stream) {
            Some(existing) => existing.center_hz = Some(center_hz),
            None => probe.streams.push(StreamSettings {
                stream,
                center_hz: Some(center_hz),
                tuning: None,
                gains: Vec::new(),
                antenna: None,
                agc: None,
            }),
        }
    } else {
        probe.center_hz = Some(center_hz);
    }
    probe
}

fn artifact_is_clear(
    capabilities: &Capabilities,
    settings: &DeviceSettings,
    (stream, center_hz): (u32, f64),
    channels: &[ChannelInfo],
    keep_outs: &[ChannelBand],
) -> bool {
    let probe = with_center(settings, capabilities, stream, center_hz);
    centre_clears(&probe, capabilities, channels, keep_outs)
}

fn candidate_centers(
    spans: &[Span],
    channels: &[ChannelInfo],
    keep_outs: &[ChannelBand],
    current_hz: f64,
) -> Vec<f64> {
    let mut candidates = vec![current_hz];
    for anchor in spans {
        let held = spans.iter().filter(|span| holds(**span, anchor.0));
        let (low, high) = held.fold((f64::NEG_INFINITY, f64::INFINITY), |(low, high), span| {
            (low.max(span.0), high.min(span.1))
        });
        if !(low.is_finite() && high.is_finite() && low <= high) {
            continue;
        }
        candidates.push(f64::midpoint(low, high));
        for ((channel, span), keep_out) in channels.iter().zip(spans).zip(keep_outs) {
            let clear_of = keep_out.widened(1.0);
            let frequency_hz = channel.settings.frequency_hz;
            candidates.extend(
                [
                    ((frequency_hz + clear_of.low_hz) / CENTRE_GRID_HZ).floor() * CENTRE_GRID_HZ,
                    ((frequency_hz + clear_of.high_hz) / CENTRE_GRID_HZ).ceil() * CENTRE_GRID_HZ,
                    f64::midpoint(span.0, frequency_hz),
                    f64::midpoint(frequency_hz, span.1),
                ]
                .into_iter()
                .filter(|hz| (low..=high).contains(hz)),
            );
        }
    }
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|hz| seen.insert(hz.to_bits()));
    candidates
}

fn nearest_carrier_hz(channels: &[ChannelInfo], center_hz: f64) -> f64 {
    channels
        .iter()
        .map(|channel| (channel.settings.frequency_hz - center_hz).abs())
        .fold(f64::INFINITY, f64::min)
}

fn best_center_hz(
    capabilities: &Capabilities,
    settings: &DeviceSettings,
    stream: u32,
    (channels, also): (&[ChannelInfo], &[Span]),
    current_hz: f64,
) -> Option<f64> {
    best_center_in(
        capabilities,
        settings,
        stream,
        (channels, also),
        (current_hz, sample_rate_of(settings)),
    )
}

pub(crate) fn best_center_in(
    capabilities: &Capabilities,
    settings: &DeviceSettings,
    stream: u32,
    (channels, also): (&[ChannelInfo], &[Span]),
    (current_hz, rate): (f64, f64),
) -> Option<f64> {
    let (channels, mut spans): (Vec<ChannelInfo>, Vec<Span>) = channels
        .iter()
        .filter_map(|channel| Some((channel.clone(), feasible_span(channel, rate)?)))
        .unzip();
    spans.extend(also);
    if spans.is_empty() {
        return None;
    }
    let keep_outs = keep_outs(&channels);
    let rank = |center_hz: f64| {
        let clear = artifact_is_clear(
            capabilities,
            settings,
            (stream, center_hz),
            &channels,
            &keep_outs,
        );
        let stays = (center_hz - current_hz).abs() <= SPAN_EPSILON_HZ;
        let margin = narrowest_margin_hz(&spans, center_hz);
        let room = if clear {
            0.0
        } else {
            nearest_carrier_hz(&channels, center_hz).min(margin)
        };
        (
            covered_count(&spans, center_hz),
            clear,
            clear && stays,
            room,
            margin,
        )
    };
    candidate_centers(&spans, &channels, &keep_outs, current_hz)
        .into_iter()
        .chain(
            capabilities
                .freq_ranges
                .iter()
                .flat_map(|range| [range.min, range.max]),
        )
        .filter(|hz| hz.is_finite() && tuner_reaches(capabilities, *hz))
        .max_by(|a, b| {
            rank(*a)
                .partial_cmp(&rank(*b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

/// Where the radio's centre has to move to carry the most of `channels` and, within `sent`, its
/// transmitter, which sends from the first stream's centre.
pub(crate) fn plan_center(
    capabilities: &Capabilities,
    settings: &DeviceSettings,
    channels: &[ChannelInfo],
    sent: Option<Span>,
) -> Option<DeviceSettings> {
    let sent: Vec<(u32, Span)> = sent.map(|span| (0, span)).into_iter().collect();
    plan_center_over(capabilities, settings, channels, &sent)
}

/// [`plan_center`] for a radio that also has to stand on `also`: for each a stream and the
/// centres it may take, such as its transmitter's or the window a monitor sweeps.
pub(crate) fn plan_center_over(
    capabilities: &Capabilities,
    settings: &DeviceSettings,
    channels: &[ChannelInfo],
    also: &[(u32, Span)],
) -> Option<DeviceSettings> {
    let scope = capabilities.per_stream;
    let on = |stream: u32| -> Vec<Span> {
        also.iter()
            .filter(|(of, _)| !scope.tuning || *of == stream)
            .map(|(_, span)| *span)
            .collect()
    };
    if !scope.tuning {
        if !settings.tunes_itself() {
            return None;
        }
        let current_hz = center_of(settings, 0, scope);
        let center_hz = best_center_hz(capabilities, settings, 0, (channels, &on(0)), current_hz)?;
        return (center_hz != current_hz).then(|| DeviceSettings {
            center_hz: Some(center_hz),
            ..DeviceSettings::default()
        });
    }
    let mut streams = Vec::new();
    for stream in 0..capabilities.rx_streams {
        if !settings.for_stream(stream, &scope).tunes_itself() {
            continue;
        }
        let heard: Vec<ChannelInfo> = channels
            .iter()
            .filter(|channel| channel.stream == stream)
            .cloned()
            .collect();
        let current_hz = center_of(settings, stream, scope);
        let Some(center_hz) = best_center_hz(
            capabilities,
            settings,
            stream,
            (&heard, &on(stream)),
            current_hz,
        ) else {
            continue;
        };
        if center_hz != current_hz {
            streams.push(StreamSettings {
                stream,
                center_hz: Some(center_hz),
                ..StreamSettings::default()
            });
        }
    }
    (!streams.is_empty()).then(|| DeviceSettings {
        streams,
        ..DeviceSettings::default()
    })
}
