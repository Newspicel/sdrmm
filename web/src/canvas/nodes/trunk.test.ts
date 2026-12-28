import { describe, expect, it } from "vitest";
import { formatHz } from "../../components/format";
import type {
  ChannelDescriptor,
  TrunkChannel,
  TrunkSpec,
  TrunkSystemStatus,
} from "../../lib/types";
import {
  activeScheme,
  adoptable,
  awaitingControlChannel,
  channelEntry,
  channelPlanEntries,
  channelPlanFrom,
  channelPlanRows,
  controlChannelStalled,
  fallbackControl,
  followerCall,
  followerPlace,
  formatSearchRanges,
  heardLatest,
  megahertzHz,
  otherControlLabel,
  parseSearchRanges,
  planLabel,
  planSummary,
  radioEntries,
  radiosFrom,
  searchCandidates,
  searchSummary,
  siteLabel,
  slotLabel,
  talkgroupEntries,
  talkgroupLabel,
  talkgroupsFrom,
  trunkChannelRoles,
  trunkDecoders,
  trunkProtocolLabel,
  trunkProtocols,
  trunkSpec,
  usable,
  voiceKeys,
  withChannel,
  withHeard,
  withoutChannel,
  withTalkgroups,
} from "./trunk";

const DMR_TRUNKING: TrunkSpec = {
  slots: 2,
  schemes: [
    { id: "capacity_plus", label: "Capacity Plus", kind: "distributed" },
    { id: "tier_three", label: "Tier III", kind: "grants" },
  ],
};

const NXDN_TRUNKING: TrunkSpec = {
  slots: 1,
  schemes: [{ id: "type_c", label: "Type-C", kind: "grants" }],
};

describe("radio names", () => {
  it("keeps a row being filled in, and drops one without a number", () => {
    expect(
      radiosFrom([
        { id: 1001, name: " Truck 7 " },
        { id: 1002, name: "  " },
        { id: null, name: "Nobody" },
      ]),
    ).toEqual([
      { id: 1001, name: "Truck 7" },
      { id: 1002, name: "" },
    ]);
  });

  it("lists the names it holds", () => {
    expect(radioEntries([{ id: 7, name: "Base" }])).toEqual([{ id: 7, name: "Base" }]);
    expect(radioEntries(undefined)).toEqual([]);
  });
});

describe("trunk decoders", () => {
  const types: ChannelDescriptor[] = [
    {
      type_id: "dmr",
      name: "DMR",
      band: { low_hz: -0.5, high_hz: 0.5 },
      input_rate_hz: 1,
      trunking: DMR_TRUNKING,
    },
    { type_id: "plain", name: "Plain", band: { low_hz: -0.5, high_hz: 0.5 }, input_rate_hz: 1 },
    {
      type_id: "nxdn",
      name: "NXDN",
      band: { low_hz: -0.5, high_hz: 0.5 },
      input_rate_hz: 1,
      trunking: NXDN_TRUNKING,
    },
  ];

  it("offers only the descriptors that trunk, in registry order", () => {
    expect(trunkDecoders(types)).toEqual([
      { value: "dmr", label: "DMR" },
      { value: "nxdn", label: "NXDN" },
    ]);
  });

  it("takes the protocols from the decoder the node runs", () => {
    expect(trunkSpec(types, "")).toBe(DMR_TRUNKING);
    expect(trunkSpec(types, "nxdn")).toBe(NXDN_TRUNKING);
    expect(trunkSpec(types, "plain")).toBeNull();
    expect(trunkProtocols(trunkSpec(types, "nxdn"))).toEqual([
      { value: "auto", label: "Auto-detect" },
      { value: "type_c", label: "Type-C" },
    ]);
  });
});

describe("trunk protocols", () => {
  it("names the protocol it settled on rather than the one that was picked", () => {
    expect(trunkProtocolLabel(activeScheme(DMR_TRUNKING, "tier_three"))).toBe("Tier III");
    expect(trunkProtocolLabel(activeScheme(DMR_TRUNKING, "auto", "capacity_plus"))).toBe(
      "Capacity Plus",
    );
    expect(trunkProtocolLabel(activeScheme(DMR_TRUNKING, "auto"))).toBe("Listening for signalling");
  });

  it("calls the plan what it is for each kind of system", () => {
    expect(planLabel(activeScheme(DMR_TRUNKING, "tier_three"))).toBe("Channel plan");
    expect(planLabel(activeScheme(DMR_TRUNKING, "auto", "tier_three"))).toBe("Channel plan");
    expect(planLabel(activeScheme(DMR_TRUNKING, "capacity_plus"))).toBe("Repeater outputs");
  });

  it("names a slot only where a carrier holds more than one call", () => {
    expect(slotLabel(2, 2)).toBe("TS 2");
    expect(slotLabel(1, 1)).toBe("Call");
    expect(slotLabel(null, 1)).toBe("Call");
    expect(slotLabel(undefined, 2)).toBe("Call");
  });
});

describe("voice keys", () => {
  it("keeps whole entries", () => {
    expect(voiceKeys([{ key_id: 137, key: "58FFA35A8C" }, { key_id: 1 }])).toEqual([
      { key_id: 137, key: "58FFA35A8C" },
    ]);
  });
});

describe("talkgroups", () => {
  const TALKGROUPS = {
    priority: [101],
    lockout: [900],
    listed_only: false,
    names: [
      { id: 91, name: "Fire Dispatch" },
      { id: 101, name: "Police" },
    ],
  };

  it("lists each talkgroup once, with its name and how it is followed", () => {
    expect(talkgroupEntries(TALKGROUPS)).toEqual([
      { id: 91, name: "Fire Dispatch", follow: "normal" },
      { id: 101, name: "Police", follow: "priority" },
      { id: 900, name: "", follow: "lockout" },
    ]);
  });

  it("reads the list back, dropping entries without a number", () => {
    expect(talkgroupsFrom([...talkgroupEntries(TALKGROUPS), { name: "Half typed" }])).toEqual({
      names: TALKGROUPS.names,
      priority: [101],
      lockout: [900],
    });
    expect(talkgroupsFrom([{ id: 7, name: "  ", follow: "normal" }]).names).toEqual([]);
  });

  it("drops Priority only with the last priority talkgroup, so the trunk still follows calls", () => {
    const only = { ...TALKGROUPS, listed_only: true };
    expect(withTalkgroups(only, { priority: [] }).listed_only).toBe(false);
    expect(withTalkgroups(only, { priority: [101, 102] }).listed_only).toBe(true);
  });

  const NAMES = [{ id: 91, name: "Fire Dispatch" }];
  const FOLLOWER = {
    device_set: 1,
    channel: 2,
    slot: 1,
    freq_hz: 451_012_500,
    logical_channel: 17,
    destination: 91,
    source: 5678,
    group_call: true,
    active: true,
  };

  it("names the call a traffic channel was granted to and who talks", () => {
    expect(followerCall(FOLLOWER, [])).toBe("TG 91 ← 5678");
    expect(followerCall(FOLLOWER, NAMES)).toBe("Fire Dispatch ← 5678");
    expect(followerCall({ ...FOLLOWER, group_call: false, source: undefined }, NAMES)).toBe(
      "ID 91",
    );
    expect(followerPlace(FOLLOWER)).toBe(`${formatHz(451_012_500)} · LCN 17`);
  });

  it("says when a traffic channel only repeats another", () => {
    expect(followerPlace({ ...FOLLOWER, repeating: true })).toBe(
      `${formatHz(451_012_500)} · LCN 17 · repeat of another channel`,
    );
  });

  it("labels a talkgroup without a name by number", () => {
    expect(talkgroupLabel(5, NAMES)).toBe("TG 5");
  });
});

function controlledAt(freq_hz: number): TrunkSystemStatus {
  return {
    node: "trunk",
    carriers: 1,
    control: { device_set: 1, channel: 1, freq_hz },
    followers: [],
    problems: [],
  };
}

describe("site", () => {
  it("names the site from whatever the control channel told", () => {
    expect(siteLabel({ network_id: 12, site_id: 3 })).toBe("net 12 · site 3");
    expect(siteLabel({})).toBeNull();
  });

  it("names a control channel only when the node had to leave the one set", () => {
    expect(fallbackControl(controlledAt(451_000_000), 451_000_000)).toBeNull();
    expect(fallbackControl(controlledAt(451_025_000), 451_000_000)).toBe(451_025_000);
  });
});

describe("DMR channel plan", () => {
  it("takes a logical channel and a frequency in MHz", () => {
    expect(channelEntry(17, 451.0125, 4095)).toEqual({ lcn: 17, freq_hz: 451_012_500 });
  });

  it("waits for both halves before it makes an entry", () => {
    expect(channelEntry(17, null, 4095)).toBeNull();
    expect(channelEntry(null, 451.0125, 4095)).toBeNull();
  });

  it("refuses a channel or a frequency the system could never use", () => {
    expect(channelEntry(-1, 451.0125, 4095)).toBeNull();
    expect(channelEntry(4096, 451.0125, 4095)).toBeNull();
    expect(channelEntry(0x1234, 851.06875, 65_535)).toEqual({ lcn: 0x1234, freq_hz: 851_068_750 });
    expect(channelEntry(99_999, 451.0125, 65_535)).toBeNull();
    expect(channelEntry(17.5, 451.0125, 4095)).toBeNull();
    expect(channelEntry(17, 0, 4095)).toBeNull();
  });

  it("keeps the plan ordered by logical channel", () => {
    const entries = withChannel([{ lcn: 18, freq_hz: 451_025_000 }], {
      lcn: 17,
      freq_hz: 451_012_500,
    });

    expect(entries).toEqual([
      { lcn: 17, freq_hz: 451_012_500 },
      { lcn: 18, freq_hz: 451_025_000 },
    ]);
  });

  it("replaces a logical channel rather than listing it twice", () => {
    const entries = withChannel([{ lcn: 17, freq_hz: 451_012_500 }], {
      lcn: 17,
      freq_hz: 451_050_000,
    });

    expect(entries).toEqual([{ lcn: 17, freq_hz: 451_050_000 }]);
  });
});

describe("DMR channel search", () => {
  it("reads a range as start and end in MHz over a step in kHz", () => {
    expect(parseSearchRanges("451.0-451.5 / 12.5")).toEqual([
      { start_hz: 451_000_000, end_hz: 451_500_000, step_hz: 12_500 },
    ]);
  });

  it("refuses a range that would sweep more than the search can hold", () => {
    expect(parseSearchRanges("450-460 / 1.25")).toEqual([]);
  });

  it("refuses a step finer than the narrowest channel", () => {
    expect(parseSearchRanges("451.0-451.1 / 0.5")).toEqual([]);
  });

  it("refuses a range that ends before it starts", () => {
    expect(parseSearchRanges("451.5-451.0 / 12.5")).toEqual([]);
  });

  it("counts every frequency the range covers", () => {
    expect(searchCandidates(parseSearchRanges("451.0-451.05 / 12.5"))).toBe(5);
  });

  it("round-trips through the text the user typed", () => {
    const text = "451-451.5 / 12.5";
    expect(formatSearchRanges(parseSearchRanges(text))).toBe(text);
  });

  it("says what the search is doing right now", () => {
    expect(searchSummary(parseSearchRanges("451.0-451.05 / 12.5"), 0, 0, 0)).toContain(
      "Covering the band you named: 5 frequencies",
    );
    expect(searchSummary(parseSearchRanges("451.0-451.05 / 12.5"), 0, 1, 4)).toContain(
      "Hunting 1 logical channel across 5 frequencies with 4 receivers",
    );
  });
});

describe("a site that runs more than one control channel", () => {
  it("lists the frequencies to fall back on", () => {
    expect(otherControlLabel([460_275_000, 461_275_000])).toBe("460.275 MHz, 461.275 MHz");
  });
});

describe("a search nobody narrowed", () => {
  it("says it is covering the whole band rather than saying nothing at all", () => {
    expect(searchSummary([], 192, 0, 0)).toBe(
      "Covering everything the radio can hear: 192 frequencies.",
    );
  });

  it("owns up to not knowing the reach until the site identifies itself", () => {
    expect(searchSummary([], 0, 0, 0)).toContain("once the site identifies itself");
  });

  it("counts the band it settled on while it is hunting", () => {
    expect(searchSummary([], 192, 2, 4)).toContain(
      "Hunting 2 logical channels across 192 frequencies with 4 receivers",
    );
  });
});

const channel = (
  logical_channel: number,
  freq_hz: number,
  source: TrunkChannel["source"],
): TrunkChannel => ({ logical_channel, freq_hz, source, confidence: 100 });

describe("keeping what the search found", () => {
  it("offers only the channels the search worked out for itself", () => {
    const map = [
      channel(17, 451_012_500, "learned"),
      channel(18, 451_025_000, "announced"),
      channel(19, 451_037_500, "manual"),
    ];

    expect(adoptable(map, [])).toEqual([{ lcn: 17, freq_hz: 451_012_500 }]);
  });

  it("offers nothing that was already written down", () => {
    const map = [channel(17, 451_012_500, "learned")];

    expect(adoptable(map, [{ lcn: 17, freq_hz: 451_012_500 }])).toEqual([]);
  });

  it("never offers a guess", () => {
    const map = [channel(20, 451_050_000, "predicted")];

    expect(adoptable(map, [])).toEqual([]);
  });
});

describe("the channel plan table", () => {
  it("shows entered channels the server has not reported back yet", () => {
    const rows = channelPlanRows([], [{ lcn: 17, freq_hz: 451_012_500 }]);

    expect(rows).toEqual([channel(17, 451_012_500, "manual")]);
  });

  it("lets what the server knows win over what was typed", () => {
    const rows = channelPlanRows(
      [channel(17, 451_025_000, "announced")],
      [{ lcn: 17, freq_hz: 451_012_500 }],
    );

    expect(rows).toEqual([channel(17, 451_025_000, "announced")]);
  });

  it("orders the plan by logical channel", () => {
    const rows = channelPlanRows(
      [channel(30, 451_050_000, "learned"), channel(2, 451_000_000, "learned")],
      [{ lcn: 17, freq_hz: 451_012_500 }],
    );

    expect(rows.map((row) => row.logical_channel)).toEqual([2, 17, 30]);
  });

  it("counts where every frequency came from", () => {
    const rows = [
      channel(1, 451_000_000, "announced"),
      channel(2, 451_012_500, "manual"),
      channel(3, 451_025_000, "learned"),
      channel(4, 451_037_500, "predicted"),
    ];

    expect(planSummary(rows)).toBe(
      "4 logical channels: 1 announced, 1 entered, 1 found, 1 guessed.",
    );
    expect(planSummary([])).toBeNull();
  });

  it("marks a guess as something the system will not tune", () => {
    expect(usable("predicted")).toBe(false);
    expect(usable("learned")).toBe(true);
    expect(usable("manual")).toBe(true);
    expect(usable("announced")).toBe(true);
  });

  it("drops only the channel it was asked to forget", () => {
    const entries = [
      { lcn: 17, freq_hz: 451_012_500 },
      { lcn: 18, freq_hz: 451_025_000 },
    ];

    expect(withoutChannel(entries, 17)).toEqual([{ lcn: 18, freq_hz: 451_025_000 }]);
  });
});

describe("the control channel field", () => {
  it("reads a frequency in MHz", () => {
    expect(megahertzHz(451.0125)).toBe(451_012_500);
    expect(megahertzHz(451)).toBe(451_000_000);
  });

  it("clears itself rather than guessing at nonsense", () => {
    expect(megahertzHz(null)).toBeNull();
    expect(megahertzHz(Number.NaN)).toBeNull();
    expect(megahertzHz(-451)).toBeNull();
  });

  it("says a radio waits for it instead of failing quietly", () => {
    expect(awaitingControlChannel(true, null)).toBe(true);
    expect(awaitingControlChannel(true, undefined)).toBe(true);
    expect(awaitingControlChannel(true, 451_012_500)).toBe(false);
    expect(awaitingControlChannel(false, null)).toBe(false);
  });

  it("says a named control channel the server never opened is not running", () => {
    expect(controlChannelStalled(true, 451_012_500, 0)).toBe(true);
    expect(controlChannelStalled(true, 451_012_500, 1)).toBe(false);
    expect(controlChannelStalled(true, null, 0)).toBe(false);
    expect(controlChannelStalled(false, 451_012_500, 0)).toBe(false);
    expect(controlChannelStalled(true, 451_012_500, undefined)).toBe(false);
  });
});

const system = (over: Partial<TrunkSystemStatus> = {}): TrunkSystemStatus => ({
  node: "trunk",
  carriers: 1,
  followers: [],
  problems: [],
  ...over,
});

describe("the receivers a trunk system owns", () => {
  it("names the control channel, the calls it follows and the frequencies it is searching", () => {
    const roles = trunkChannelRoles(
      [
        system({
          control: { device_set: 1, channel: 9, freq_hz: 460_137_500 },
          followers: [
            { device_set: 1, channel: 10, logical_channel: 22, slot: 2, freq_hz: 460_262_500 },
          ],
          probes: [{ device_set: 1, channel: 11, freq_hz: 460_512_500 }],
        }),
      ],
      1,
    );

    expect([...roles]).toEqual([
      [9, { node: "trunk", role: "control" }],
      [10, { node: "trunk", role: "call" }],
      [11, { node: "trunk", role: "search" }],
    ]);
  });

  it("leaves the receivers another radio carries to that radio", () => {
    const roles = trunkChannelRoles(
      [
        system({
          control: { device_set: 1, channel: 9, freq_hz: 460_137_500 },
          followers: [
            { device_set: 2, channel: 3, logical_channel: 42, slot: 1, freq_hz: 460_513_000 },
          ],
        }),
      ],
      2,
    );

    expect([...roles]).toEqual([[3, { node: "trunk", role: "call" }]]);
  });

  it("claims nothing while the system has no receivers open", () => {
    expect(trunkChannelRoles([system()], 1).size).toBe(0);
  });
});

describe("channel plan list", () => {
  const BAND = { base_hz: 423_000_000, spacing_hz: 12_500 };

  it("lists each channel, then the band", () => {
    expect(channelPlanEntries([{ lcn: 17, freq_hz: 451_012_500 }], BAND)).toEqual([
      { kind: "channel", lcn: 17, freq_hz: 451_012_500 },
      { kind: "band", ...BAND },
    ]);
  });

  it("reads rows back, keeping one band and skipping rows still being typed", () => {
    const plan = channelPlanFrom(
      [
        { kind: "channel", lcn: 18, freq_hz: 451_025_000 },
        { kind: "channel", lcn: 17 },
        { kind: "channel", lcn: 4096, freq_hz: 451_000_000 },
        { kind: "band", ...BAND },
        { kind: "band", base_hz: 424_000_000, spacing_hz: 25_000 },
      ],
      4095,
    );
    expect(plan).toEqual({ channel_map: [{ lcn: 18, freq_hz: 451_025_000 }], band: BAND });
  });

  it("keeps a row's frequency when its kind is switched", () => {
    const [channelRow, bandRow] = channelPlanEntries([{ lcn: 17, freq_hz: 451_012_500 }], BAND);
    expect(channelPlanFrom([{ ...channelRow, kind: "band" }], 4095)).toEqual({
      channel_map: [],
      band: { base_hz: 451_012_500, spacing_hz: 12_500 },
    });
    expect(channelPlanFrom([{ ...bandRow, kind: "channel" }], 4095)).toEqual({
      channel_map: [{ lcn: 0, freq_hz: 423_000_000 }],
      band: null,
    });
  });

  it("drops a band whose spacing is out of range", () => {
    expect(
      channelPlanFrom([{ kind: "band", base_hz: 423_000_000, spacing_hz: 0 }], 4095).band,
    ).toBeNull();
  });
});

describe("heard talkgroups", () => {
  const HEARD = [
    { id: 91, calls: 4, last_heard: "2026-11-25T10:00:00Z" },
    { id: 92, calls: 1, last_heard: "2026-11-25T10:05:00Z" },
    { id: 93, calls: 2, last_heard: "2026-11-25T09:00:00Z" },
  ];

  it("lists a heard talkgroup after the listed ones until it is named or ruled", () => {
    const listed = talkgroupEntries({
      priority: [],
      lockout: [92],
      listed_only: false,
      names: [{ id: 91, name: "Fire" }],
    });
    const rows = withHeard(listed, HEARD);
    expect(rows.map((row) => row.id)).toEqual([91, 92, 93]);
    expect(rows[2]).toEqual({ id: 93, name: "", follow: "normal" });
    expect(talkgroupsFrom(rows)).toEqual({
      names: [{ id: 91, name: "Fire" }],
      priority: [],
      lockout: [92],
    });
    expect(
      talkgroupsFrom(rows.with(2, { id: 93, name: "Police", follow: "normal" })).names,
    ).toEqual([
      { id: 91, name: "Fire" },
      { id: 93, name: "Police" },
    ]);
  });

  it("names the latest heard first, with their calls", () => {
    expect(heardLatest(HEARD, [{ id: 91, name: "Fire" }])).toBe("TG 92 ×1, Fire ×4, TG 93 ×2");
    expect(heardLatest(undefined, undefined)).toBe("");
  });
});
