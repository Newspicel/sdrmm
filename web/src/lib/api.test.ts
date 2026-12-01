import { keepPreviousData } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  applyWorkspace,
  client,
  decoderLogExportUrl,
  NMEA_DEVICES_KEY,
  nanoVnaMeasurementQuery,
  nmeaDevicesQuery,
  recordingDownloadUrl,
  SERIAL_PORTS_KEY,
  saveNanoVnaMeasurement,
  serialPortsQuery,
  TOOL_RUN_KEY,
  toolRunQuery,
  unwrap,
  uploadRecording,
} from "./api";
import { setToken } from "./auth";

describe("client", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("uses the fetch in place at call time", async () => {
    const shim = vi.fn(async () => Response.json({ ok: true }));
    vi.stubGlobal("fetch", shim);
    await client.GET("/api/auth", { baseUrl: "http://sdrmm.test" });
    expect(shim).toHaveBeenCalledOnce();
  });
});

describe("unwrap", () => {
  it("returns the data of an ok response", () => {
    const result = { data: { id: 3 }, response: new Response(null, { status: 200 }) };
    expect(unwrap(result)).toEqual({ id: 3 });
  });

  it("passes a bodyless 204 through for void endpoints", () => {
    const result = { data: undefined, response: new Response(null, { status: 204 }) };
    expect(unwrap(result)).toBeUndefined();
  });

  it("formats an ApiError body with and without detail", () => {
    const response = new Response(null, { status: 400 });
    expect(() => unwrap({ error: { error: "invalid", detail: "offset" }, response })).toThrow(
      "invalid: offset",
    );
    expect(() => unwrap({ error: { error: "invalid" }, response })).toThrow(/^invalid$/);
  });

  it("throws on an error response with an empty body instead of faking success", () => {
    const result = { error: undefined, response: new Response(null, { status: 502 }) };
    expect(() => unwrap(result)).toThrow("HTTP 502: no response from the server");
  });

  it("surfaces a non-JSON error body as text", () => {
    const result = { error: "Bad Gateway", response: new Response(null, { status: 502 }) };
    expect(() => unwrap(result)).toThrow("HTTP 502: Bad Gateway");
  });
});

describe("nmeaDevicesQuery", () => {
  afterEach(() => vi.restoreAllMocks());

  it("fetches and unwraps the briefly cached serial-device list", async () => {
    const response = { devices: [{ path: "/dev/ttyUSB0" }] };
    const get = vi.spyOn(client, "GET").mockResolvedValue({
      data: response,
      response: new Response(null, { status: 200 }),
    });
    const query = nmeaDevicesQuery();

    expect(query.queryKey).toBe(NMEA_DEVICES_KEY);
    expect(query.staleTime).toBe(5_000);
    await expect(query.queryFn?.({} as never)).resolves.toEqual(response);
    expect(get).toHaveBeenCalledOnce();
    expect(get).toHaveBeenCalledWith("/api/position/nmea-devices");
  });

  it("asks for every serial port, not the receivers the GPS picker narrows to", async () => {
    const response = { devices: [{ path: "/dev/cu.usbserial-A901" }] };
    const get = vi.spyOn(client, "GET").mockResolvedValue({
      data: response,
      response: new Response(null, { status: 200 }),
    });
    const query = serialPortsQuery();

    expect(query.queryKey).toBe(SERIAL_PORTS_KEY);
    await expect(query.queryFn?.({} as never)).resolves.toEqual(response);
    expect(get).toHaveBeenCalledWith("/api/serial/ports");
  });
});

describe("nanoVnaMeasurementQuery", () => {
  afterEach(() => vi.restoreAllMocks());

  it("stays idle without a measurement and keeps a saved one forever", async () => {
    expect(nanoVnaMeasurementQuery(null).enabled).toBe(false);
    const get = vi.spyOn(client, "GET").mockResolvedValue({
      data: { id: 4, points: [] },
      response: new Response(null, { status: 200 }),
    });
    const query = nanoVnaMeasurementQuery(4);

    expect(query.enabled).toBe(true);
    expect(query.staleTime).toBe(Number.POSITIVE_INFINITY);
    await expect(query.queryFn?.({} as never)).resolves.toEqual({ id: 4, points: [] });
    expect(get).toHaveBeenCalledWith("/api/nanovna/measurements/{id}", {
      params: { path: { id: 4 } },
    });
  });
});

describe("applyWorkspace", () => {
  afterEach(() => vi.restoreAllMocks());

  it("has no report for a workspace that is no longer the active one", async () => {
    vi.spyOn(client, "POST").mockResolvedValue({
      error: { error: "workspace 2 is not the active one", code: "conflict" },
      response: new Response(null, { status: 409 }),
    });
    await expect(applyWorkspace(2)).resolves.toBeNull();
  });

  it("still fails on any other refusal", async () => {
    vi.spyOn(client, "POST").mockResolvedValue({
      error: { error: "workspace not found", code: "not_found" },
      response: new Response(null, { status: 404 }),
    });
    await expect(applyWorkspace(2)).rejects.toThrow("workspace not found");
  });
});

describe("saveNanoVnaMeasurement", () => {
  afterEach(() => vi.restoreAllMocks());

  it("posts the sweep under the antenna it belongs to", async () => {
    const post = vi.spyOn(client, "POST").mockResolvedValue({
      data: { id: 9 },
      response: new Response(null, { status: 200 }),
    });
    const request = { label: "After trim", points: [] };

    await expect(saveNanoVnaMeasurement(3, request)).resolves.toEqual({ id: 9 });
    expect(post).toHaveBeenCalledWith("/api/nanovna/antennas/{id}/measurements", {
      params: { path: { id: 3 } },
      body: request,
    });
  });
});

describe("recordingDownloadUrl", () => {
  afterEach(() => setToken(null));

  it("leaves the server's default format out of the URL", () => {
    expect(recordingDownloadUrl(7, "sigmf")).toBe("/api/recordings/7/download");
  });

  it("names any other container", () => {
    expect(recordingDownloadUrl(7, "wav")).toBe("/api/recordings/7/download?format=wav");
  });

  it("carries the token, joining an existing query correctly", () => {
    setToken("s3cret/token");
    expect(recordingDownloadUrl(7, "sigmf")).toBe(
      "/api/recordings/7/download?token=s3cret%2Ftoken",
    );
    expect(recordingDownloadUrl(7, "wav")).toBe(
      "/api/recordings/7/download?format=wav&token=s3cret%2Ftoken",
    );
  });
});

describe("decoderLogExportUrl", () => {
  afterEach(() => setToken(null));

  it("drops blank fields and carries the sink it exports for", () => {
    expect(decoderLogExportUrl("csv", { q: "", kind: "plane" })).toBe(
      "/api/decoderlog/export/csv?kind=plane",
    );
    expect(decoderLogExportUrl("json", { sink: "export:a1", q: "wx" })).toBe(
      "/api/decoderlog/export/json?sink=export%3Aa1&q=wx",
    );
  });

  it("drops the row limit the export endpoint ignores", () => {
    expect(decoderLogExportUrl("csv", { limit: 500, sources: "0:1" })).toBe(
      "/api/decoderlog/export/csv?sources=0%3A1",
    );
  });
});

describe("toolRunQuery", () => {
  it("keeps the previous answer on screen while the next arguments are worked out", () => {
    const query = toolRunQuery({ tool: "antenna", request: { frequency_hz: 1e6 } } as never);

    expect(query.placeholderData).toBe(keepPreviousData);
    expect(query.enabled).toBe(true);
    expect(query.queryKey).toEqual([
      ...TOOL_RUN_KEY,
      { tool: "antenna", request: { frequency_hz: 1e6 } },
    ]);
  });

  it("stays idle without a request", () => {
    expect(toolRunQuery(null).enabled).toBe(false);
  });
});

function bodyOf(call: unknown): unknown {
  return (call as [string, { body?: unknown }] | undefined)?.[1]?.body;
}

function fields(body: unknown): [string, string][] {
  expect(body).toBeInstanceOf(FormData);
  return [...(body as FormData).entries()].map(([field, value]) => [
    field,
    value instanceof File ? value.name : "text",
  ]);
}

describe("uploadRecording", () => {
  afterEach(() => vi.restoreAllMocks());

  it("posts a pair as the meta and data parts the server names", async () => {
    const post = vi.spyOn(client, "POST").mockResolvedValue({
      data: { id: 1, file: "take" },
      response: new Response(null, { status: 201 }),
    });
    await uploadRecording([
      new File([new Uint8Array(8)], "take.sigmf-data"),
      new File(["{}"], "take.sigmf-meta"),
    ]);

    expect(post).toHaveBeenCalledWith("/api/recordings", expect.anything());
    expect(fields(bodyOf(post.mock.calls[0]))).toEqual([
      ["data", "take.sigmf-data"],
      ["meta", "take.sigmf-meta"],
    ]);
  });

  it("posts anything else as the archive part", async () => {
    const post = vi.spyOn(client, "POST").mockResolvedValue({
      data: { id: 2, file: "take" },
      response: new Response(null, { status: 201 }),
    });
    await uploadRecording([new File([new Uint8Array(8)], "take.sigmf")]);
    expect(fields(bodyOf(post.mock.calls[0]))).toEqual([["archive", "take.sigmf"]]);
  });

  it("sets no Content-Type of its own, so the boundary the browser picks survives", async () => {
    const post = vi.spyOn(client, "POST").mockResolvedValue({
      data: { id: 3, file: "take" },
      response: new Response(null, { status: 201 }),
    });
    await uploadRecording([new File(["x"], "take.sigmf")]);
    const call = post.mock.calls[0] as [string, { headers?: unknown }] | undefined;
    expect(call?.[1]?.headers).toBeUndefined();
  });
});
