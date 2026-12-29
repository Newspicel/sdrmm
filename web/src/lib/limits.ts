import limits from "../generated/limits.json" with { type: "json" };
import type { components } from "../generated/schema";

export type Bounds = components["schemas"]["Bounds_f64"];

export const LIGHT_SPEED_M_S = limits.light_speed_m_s;
export const BAND_SEED_HZ = limits.band_seed_hz;
export const SPECTRUM_SIGNAL_MARGIN_DB = limits.spectrum_signal_margin_db;
export const ARRAY_LIMITS = limits.array;
export const FUSION_LIMITS = limits.fusion;
export const RANGE_DOPPLER_DB = limits.range_doppler_db;
export const HUNT_LIMITS = limits.hunt;
export const PRESENCE_LIMITS = limits.presence;
export const ROTATOR_LIMITS = limits.rotator;
export const SCHEDULE_LIMITS = limits.schedule;
export const MAX_NODES = limits.patch.nodes;
export const MAX_COORD = limits.patch.coord;
export const DECODER_LOG_ROWS = limits.decoder_log_rows;
export const MAX_EDGES = limits.patch.wires;
export const MAX_STREAMS = limits.patch.streams;
export const MAX_CHANNELS_PER_RADIO = limits.patch.channels_per_radio;
export const MAX_SCAN_TARGETS = limits.scan.targets;
export const SWEEP_DWELL_MS = limits.scan.sweep_dwell_ms;
export const MAX_NAME_LEN = limits.name_len;
export const MAX_NOTE_LEN = limits.note_len;
export const MAX_FILTER_KINDS = limits.filter.kinds;
export const MAX_FILTER_IDS = limits.filter.ids;
export const MAX_FILTER_DURATION_MS = limits.filter.duration_ms;
export const MAX_FILTER_TEXT_LEN = limits.filter.text_len;
export const MESSAGE_LIMITS = limits.message;
export const CHANNEL_FREQUENCY_SEED_HZ = limits.channel_frequency_seed_hz;
export const AUDIO = limits.audio;
export const AUDIO_RATE_HZ = limits.audio.rate_hz;
export const IF_FILTER_LIMITS = limits.if_filter;
export const SURVEY_LIMITS = limits.survey;
export const WORKSPACE_STATE_VERSION = limits.workspace_state_version;
export const WORKSPACE_SNAPSHOT_VERSION = limits.workspace_snapshot_version;
export const VOICE_CHAT_LIMITS = limits.voice_chat;
export const ACCOUNT_LIMITS = limits.account;
export const TRUNK_LIMITS = limits.trunk;
export const PRE_ROLL_LIMITS = limits.pre_roll;
export const TRANSMIT_LIMITS = limits.transmit;
export const RECORDING_LIMITS = limits.recording;
export const POSITION_LIMITS = limits.position;
export const EVENT_OUTPUT_LIMITS = limits.event_output;

export function lowest(bounds: Bounds, step: number): number {
  return bounds.above === true ? bounds.min + step : bounds.min;
}

export function scaled(bounds: Bounds, factor: number): Bounds {
  return { ...bounds, min: bounds.min * factor, max: bounds.max * factor };
}

export function holds(bounds: Bounds, value: number): boolean {
  const low = bounds.above === true ? value > bounds.min : value >= bounds.min;
  return low && value <= bounds.max;
}

export function powersOfTwo(bounds: Bounds): number[] {
  const powers: number[] = [];
  for (let value = 1; value <= bounds.max; value *= 2) {
    if (holds(bounds, value)) {
      powers.push(value);
    }
  }
  return powers;
}
