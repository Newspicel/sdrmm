import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { DEVICES_KEY } from "../lib/api";
import type { DeviceInfo, DevicesResponse } from "../lib/types";
import { BACKENDS } from "./devices.fixture";
import { DeviceChoices } from "./OpenRadio";

function render(response: DevicesResponse): string {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  client.setQueryData(DEVICES_KEY, response);
  return renderToStaticMarkup(
    <QueryClientProvider client={client}>
      <DeviceChoices onChoose={() => undefined} onAddNetwork={() => undefined} />
    </QueryClientProvider>,
  );
}

const VIRTUAL: DeviceInfo = { driver: "virtual", key: "band", label: "Test band (virtual)" };

describe("DeviceChoices", () => {
  it("offers the virtual radios the server says it serves", () => {
    expect(render({ devices: [VIRTUAL], backends: [...BACKENDS], synthetic: true })).toContain(
      "Virtual (1)",
    );
  });

  it("shows an attached radio its driver cannot reach, and what it needs", () => {
    const html = render({
      devices: [],
      backends: [...BACKENDS],
      synthetic: false,
      unreached: [
        {
          backend: "sdrplay",
          name: "SDRplay RSP",
          check: {
            id: "sdrplay.api",
            name: "SDRplay API",
            status: "fail",
            detail: "not installed",
            hint: "install it",
          },
        },
      ],
    });
    expect(html).toContain("SDRplay RSP");
    expect(html).toContain("needs SDRplay API");
    expect(html).toContain('title="install it"');
    expect(html).not.toContain("No radios found.");
  });

  it("counts none when the server does not serve them", () => {
    const html = render({ devices: [VIRTUAL], backends: [...BACKENDS], synthetic: false });
    expect(html).toContain("Virtual");
    expect(html).not.toContain("Virtual (1)");
  });
});
