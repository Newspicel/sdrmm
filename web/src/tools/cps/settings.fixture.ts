import type { Codeplug, RadioModelDescriptor } from "../../lib/types";

export const MODEL = {
  id: "radio",
  manufacturer: "Maker",
  model: "One",
  limits: { channels: 4000, features: {} },
  settings: {
    sections: [
      {
        id: "keys",
        label: "Buttons",
        fields: [
          {
            id: "key_1",
            label: "Key 1",
            kind: {
              type: "choice",
              options: [
                { value: 0, label: "Off" },
                { value: 7, label: "Monitor" },
              ],
            },
          },
          {
            id: "home",
            label: "Home zone",
            kind: { type: "entry", list: "zones", others: [{ value: 0, label: "None" }] },
          },
          { id: "start", label: "Start", kind: { type: "rows", table: "places", max: 1 } },
        ],
        tables: [],
      },
      {
        id: "sound",
        label: "Sound",
        fields: [
          { id: "volume", label: "Volume", kind: { type: "level", min: 1, max: 9 } },
          {
            id: "delay",
            label: "Delay",
            help: "Before it sends",
            personal: true,
            kind: { type: "number", min: 5, max: 25, step: 5, decimals: 1, unit: "s" },
          },
          { id: "beacon", label: "Beacon", kind: { type: "frequency" } },
          { id: "code", label: "Code", kind: { type: "text", max_len: 4, characters: "0123" } },
        ],
        tables: [
          {
            id: "places",
            label: "Places",
            max_rows: 4,
            columns: [
              { id: "name", label: "Name", kind: { type: "text", max_len: 6 } },
              {
                id: "channel",
                label: "Channel",
                kind: { type: "entry", list: "channels", others: [] },
              },
            ],
          },
          {
            id: "tours",
            label: "Tours",
            max_rows: 2,
            columns: [
              { id: "name", label: "Name", kind: { type: "text", max_len: 6 } },
              { id: "stops", label: "Stops", kind: { type: "rows", table: "places", max: 3 } },
            ],
          },
          {
            id: "sides",
            label: "Sides",
            max_rows: 2,
            rows: ["A", "B"],
            columns: [
              { id: "zone", label: "Zone", kind: { type: "entry", list: "zones", others: [] } },
            ],
          },
        ],
      },
    ],
    channel: [
      {
        id: "scan",
        label: "Auto scan",
        kind: {
          type: "choice",
          options: [
            { value: 0, label: "Off" },
            { value: 1, label: "On" },
          ],
        },
      },
      { id: "place", label: "Place", kind: { type: "rows", table: "places", max: 1 } },
    ],
    contact: [{ id: "city", label: "City", kind: { type: "text", max_len: 16 } }],
  },
} as unknown as RadioModelDescriptor;

export const CODEPLUG: Codeplug = {
  version: 1,
  channels: [
    { name: "Team", rx_hz: 1, tx_hz: 1, mode: "dmr", contact: "TG 1", radio_id: "Me", key: "K" },
    { name: "PMR", rx_hz: 2, tx_hz: 2, mode: "fm", scan_list: "All" },
  ],
  contacts: [{ name: "TG 1", number: 1 }],
  group_lists: [{ name: "Crew", contacts: ["TG 1"] }],
  radio_ids: [{ name: "Me", number: 7 }],
  settings: { default_radio_id: "Me" },
  zones: [{ name: "Home", channels_a: ["Team", "PMR"], channels_b: [], current_a: "Team" }],
  scan_lists: [
    { name: "All", channels: ["PMR", "Team"], primary: { target: "channel", name: "Team" } },
  ],
  radio_settings: {
    radio: {
      values: { key_1: 7, home: "Home", start: ["Lake"] },
      tables: {
        places: [
          { name: "Hill", channel: "Team" },
          { name: "Lake", channel: "PMR" },
        ],
        tours: [{ name: "Day", stops: ["Hill", "Lake"] }],
      },
      channels: { Team: { scan: 1, place: ["Lake"] } },
      contacts: { "TG 1": { city: "Wien" } },
    },
    other: { values: { key_1: 1 } },
  },
};
