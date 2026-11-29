import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { DENOISE_MODELS_KEY } from "../lib/api";
import type { AudioProcessing, DenoiseModelsResponse } from "../lib/types";
import { AudioControls, NotchFields } from "./AudioControls";
import { ChipRows } from "./face/Chips";

function render(audio: AudioProcessing, models?: DenoiseModelsResponse): string {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  if (models !== undefined) {
    client.setQueryData(DENOISE_MODELS_KEY, models);
  }
  return renderToStaticMarkup(
    <QueryClientProvider client={client}>
      <AudioControls audio={audio} onAudio={() => undefined} />
    </QueryClientProvider>,
  );
}

const NEURAL: AudioProcessing = {
  denoise: { enabled: true, mode: "neural", model: "dpdfnet8_8khz", strength: 0.5 },
};

describe("AudioControls", () => {
  it("renders every audio stage as a chip", () => {
    const html = render({});
    for (const label of [
      "Audio AGC speed",
      "Click removal",
      "Noise reduction",
      "Audio filter",
      "Peak filter",
    ]) {
      expect(html).toContain(`aria-label="${label}"`);
    }
  });

  it("shows one chip per notch", () => {
    const html = render({ notches: [{ freq_hz: 1_000, width_hz: 100 }, { freq_hz: 2_000 }] });
    expect(html).toContain('aria-label="Notch 1"');
    expect(html).toContain('aria-label="Notch 2"');
    expect(html).toContain("2 kHz");
  });

  it("shows the passband when the filter is on", () => {
    const html = render({ filter: { enabled: true } });
    expect(html).toContain("300 Hz – 3 kHz");
  });

  it("shows the peak tone when the peak filter is on", () => {
    expect(render({ peak: { enabled: true } })).toContain("700 Hz");
  });

  it("names each peak setting above its own control", () => {
    const client = new QueryClient();
    const html = renderToStaticMarkup(
      <QueryClientProvider client={client}>
        <ChipRows>
          <AudioControls audio={{ peak: { enabled: true } }} onAudio={() => undefined} />
        </ChipRows>
      </QueryClientProvider>,
    );
    for (const label of ["Frequency", "Width", "Gain"]) {
      expect(html).toContain(`>${label}</span>`);
    }
  });

  it("keeps sub-controls labelled and disabled while their stage is off", () => {
    const client = new QueryClient();
    const off = renderToStaticMarkup(
      <QueryClientProvider client={client}>
        <ChipRows>
          <AudioControls audio={{}} onAudio={() => undefined} />
        </ChipRows>
      </QueryClientProvider>,
    );
    for (const label of ["Threshold", "Strength", "Range", "Frequency", "Width", "Gain"]) {
      expect(off).toContain(`>${label}</span>`);
    }
    expect(off).not.toContain('role="checkbox"');
  });

  it("flags a DPDFNet model that is not downloaded", () => {
    const html = render(NEURAL, {
      models: [{ model: "dpdfnet8_8khz", bytes: 7_282_645, state: "missing" }],
    });
    expect(html).toContain("no model");
  });

  it("shows the strength once the model is here", () => {
    const html = render(NEURAL, {
      models: [{ model: "dpdfnet8_8khz", bytes: 7_282_645, state: "ready" }],
    });
    expect(html).not.toContain("no model");
    expect(html).toContain("50%");
  });
});

describe("NotchFields", () => {
  it("clamps the notch width in hertz and says so in the field", () => {
    const html = renderToStaticMarkup(
      <NotchFields
        name="Notch 1"
        notch={{ freq_hz: 1_000, width_hz: 100 }}
        onEdit={() => undefined}
        onRemove={() => undefined}
      />,
    );

    expect(html).toContain('aria-label="Notch 1 width"');
    expect(html).not.toContain("wide");
    expect(html.match(/Hz/g)).toHaveLength(2);
  });
});
