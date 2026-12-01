import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { NMEA_DEVICES_KEY } from "../../lib/api";
import type { SerialDevicesResponse } from "../../lib/types";
import { GpsChoices } from "./GpsChoices";

const NONE: SerialDevicesResponse = { devices: [] };
const EMPTY_LINE = "No serial receiver found.";

function render(queries: QueryClient): string {
  return renderToStaticMarkup(
    <QueryClientProvider client={queries}>
      <GpsChoices onChoose={() => {}} />
    </QueryClientProvider>,
  );
}

function client(): QueryClient {
  return new QueryClient({ defaultOptions: { queries: { retry: false, retryOnMount: false } } });
}

describe("GpsChoices", () => {
  it("says no receiver was found once the list came back empty", () => {
    const listed = client();
    listed.setQueryData(NMEA_DEVICES_KEY, NONE);
    expect(render(listed)).toContain(EMPTY_LINE);
  });

  it("shows only the fault when discovery failed", () => {
    const failed = client();
    const query = failed.getQueryCache().build(failed, { queryKey: NMEA_DEVICES_KEY });
    query.setState({
      ...query.state,
      status: "error",
      error: new Error("serial enumeration failed"),
      errorUpdatedAt: 1,
    });
    const html = render(failed);
    expect(html).toContain("Serial device discovery failed");
    expect(html).not.toContain(EMPTY_LINE);
  });
});
