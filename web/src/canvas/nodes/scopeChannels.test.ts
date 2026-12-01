import { describe, expect, it } from "vitest";
import type { ChannelInfo } from "../../lib/types";
import { markerName } from "./scopeChannels";

const NFM: ChannelInfo = {
  id: 2,
  node: "nfm",
  stream: 0,
  settings: { frequency_hz: 446_006_250, params: { type: "nfm", settings: {} } },
};

describe("markerName", () => {
  it("shows the decoder's name", () => {
    expect(markerName(NFM, undefined, "PMR 1")).toBe("PMR 1");
  });

  it("falls back to the mode", () => {
    expect(markerName(NFM, undefined, undefined)).toBe("NFM");
  });

  it("shows the trunk role over the name", () => {
    expect(markerName(NFM, { node: "trunk", role: "control" }, "PMR 1")).toBe("CONTROL");
  });
});
