import { keepPreviousData, queryOptions } from "@tanstack/react-query";
import createClient from "openapi-fetch";
import type { paths } from "../generated/schema";
import { getToken, rejectToken, signalUnauthorized, withToken } from "./auth";
import { authorKey } from "./presence";
import type {
  AboutResponse,
  Account,
  ApiError,
  ArrayRecordingStarted,
  ArrayTuneRequest,
  AudioRecordingInfo,
  AudioRecordingsResponse,
  AuthInfo,
  BandPlan,
  BandRegionsResponse,
  Bookmark,
  ChannelSettings,
  ChannelTypesResponse,
  CpsCodeplugDetail,
  CpsCodeplugRequest,
  CpsConvertRequest,
  CpsConvertResponse,
  CpsDeviceRequest,
  CpsGroupRadioRequest,
  CpsGroupRequest,
  CpsGroupWriteRequest,
  CpsJob,
  CpsJobsResponse,
  CpsLibraryResponse,
  CpsMergeRequest,
  CpsPortsResponse,
  CpsReadRequest,
  CpsUserRequest,
  CpsWriteRequest,
  CreateBookmarkRequest,
  DecoderLogFilter,
  DecoderLogGroupsResponse,
  DecoderLogResponse,
  DenoiseModel,
  DenoiseModelsResponse,
  DeviceInfo,
  DeviceSettings,
  DevicesResponse,
  DfFusionView,
  DiagnosticsReport,
  DoctorReport,
  EncoderTypesResponse,
  ErrorCode,
  ExamplesResponse,
  ExportFormat,
  IonosondeReport,
  LessonsResponse,
  LicenseTextResponse,
  LogGroupKey,
  MatrixSignInPrompt,
  MatrixSignInState,
  Me,
  NanoVnaAntenna,
  NanoVnaAntennaRequest,
  NanoVnaLibraryResponse,
  NanoVnaMeasurement,
  NanoVnaMeasurementInfo,
  NodeActed,
  NodeAction,
  PairingOffer,
  PatchApplyReport,
  PatchCatalog,
  PatchGraph,
  Phone,
  PhoneAccess,
  PhoneAccessStatus,
  PhonesResponse,
  PortRef,
  PresetInfo,
  RadioIdent,
  RadioModelsResponse,
  RecordingAnnotation,
  RecordingFormat,
  RecordingInfo,
  RecordingsResponse,
  SatelliteCatalogResponse,
  SavedRadio,
  SaveNanoVnaMeasurementRequest,
  SaveRadioRequest,
  SerialDevicesResponse,
  ServerOutputsResponse,
  SkyScanStatus,
  SpectrumTake,
  SpeechModel,
  SpeechModelsResponse,
  StateSnapshot,
  SurveyAction,
  SurveyGrid,
  TemplatesResponse,
  ToolRequest,
  ToolResponse,
  ToolsResponse,
  TransmittersResponse,
  UpdateNanoVnaMeasurementRequest,
  WireVerdict,
  WorkspaceDetail,
  WorkspaceExport,
  WorkspaceSnapshot,
  WorkspacesResponse,
} from "./types";
import type { TransportOffer } from "./ws";

/** Resolves `fetch` per call, so a shim installed after this module loads (the site demo) still applies. */
function currentFetch(request: Request): Promise<Response> {
  return globalThis.fetch(request);
}

export const client = createClient<paths>({ baseUrl: "/", fetch: currentFetch });

export const AUTHOR_HEADER = "x-sdrmm-author";

client.use({
  onRequest({ request }) {
    const token = getToken();
    if (token !== null) {
      request.headers.set("Authorization", `Bearer ${token}`);
    }
    request.headers.set(AUTHOR_HEADER, authorKey());
    return request;
  },
  onResponse({ response }) {
    if (response.status === 401) {
      rejectToken();
      signalUnauthorized();
    }
    return response;
  },
});

export const STATE_KEY = ["get", "/api/state"] as const;
export const DEVICES_KEY = ["get", "/api/devices"] as const;
export const NMEA_DEVICES_KEY = ["get", "/api/position/nmea-devices"] as const;
export const SERIAL_PORTS_KEY = ["get", "/api/serial/ports"] as const;
export const SERVER_OUTPUTS_KEY = ["get", "/api/audio/outputs"] as const;
export const CHANNEL_TYPES_KEY = ["get", "/api/channeltypes"] as const;
export const ENCODER_TYPES_KEY = ["get", "/api/encodertypes"] as const;
export const PRESETS_KEY = ["get", "/api/presets"] as const;
export const BOOKMARKS_KEY = ["get", "/api/bookmarks"] as const;
export const ACCOUNTS_KEY = ["get", "/api/accounts"] as const;
export const SAVED_RADIOS_KEY = ["get", "/api/saved-radios"] as const;
export const RECORDINGS_KEY = ["get", "/api/recordings"] as const;
export const AUDIO_RECORDINGS_KEY = ["get", "/api/audiorecordings"] as const;
export const DECODER_LOG_KEY = ["get", "/api/decoderlog"] as const;
export const DECODER_LOG_GROUPS = "groups";
export const TEMPLATES_KEY = ["get", "/api/templates"] as const;
export const EXAMPLES_KEY = ["get", "/api/examples"] as const;
export const LESSONS_KEY = ["get", "/api/lessons"] as const;
export const AUTH_KEY = ["get", "/api/auth"] as const;
export const DOCTOR_KEY = ["get", "/api/doctor"] as const;
export const DIAGNOSTICS_KEY = ["get", "/api/diagnostics"] as const;
export const IONOSONDE_KEY = ["get", "/api/ionosonde"] as const;
export const ABOUT_KEY = ["get", "/api/about"] as const;
export const WORKSPACES_KEY = ["get", "/api/workspaces"] as const;
export const PATCH_CATALOG_KEY = ["get", "/api/patch/catalog"] as const;
export const RESOLVED_KEY = ["get", "/api/workspaces/active/resolved"] as const;
export const BAND_REGIONS_KEY = ["get", "/api/bandplan/regions"] as const;
export const TOOLS_KEY = ["get", "/api/tools"] as const;
export const CPS_MODELS_KEY = ["get", "/api/cps/models"] as const;
export const CPS_PORTS_KEY = ["get", "/api/cps/ports"] as const;
export const CPS_LIBRARY_KEY = ["get", "/api/cps/library"] as const;
export const CPS_JOBS_KEY = ["get", "/api/cps/jobs"] as const;
export const NANOVNA_LIBRARY_KEY = ["get", "/api/nanovna/library"] as const;
export const TOOL_RUN_KEY = ["post", "/api/tools/run"] as const;
export const PHONES_KEY = ["get", "/api/phones"] as const;
export const FUSION_KEY = ["get", "/api/fusion/{node}"] as const;
export const SURVEY_KEY = ["get", "/api/survey/{node}"] as const;
export const DENOISE_MODELS_KEY = ["get", "/api/denoise-models"] as const;
export const SPEECH_MODELS_KEY = ["get", "/api/speech-models"] as const;

const MODEL_POLL_MS = 500;

export function stateQuery() {
  return queryOptions({
    queryKey: STATE_KEY,
    queryFn: async (): Promise<StateSnapshot> => unwrap(await client.GET("/api/state")),
  });
}

export function callAudioUrl(url: string): string {
  return withToken(url);
}

export function capturedImageUrl(url: string): string {
  return withToken(url);
}

export function ionosondeQuery(enabled: boolean) {
  return queryOptions({
    queryKey: IONOSONDE_KEY,
    queryFn: async (): Promise<IonosondeReport> => unwrap(await client.GET("/api/ionosonde")),
    enabled,
    staleTime: 10 * 60_000,
    refetchInterval: 15 * 60_000,
  });
}

export function satellitesQuery(search: string) {
  return queryOptions({
    queryKey: ["get", "/api/satellites", search] as const,
    queryFn: async (): Promise<SatelliteCatalogResponse> =>
      unwrap(await client.GET("/api/satellites", { params: { query: { q: search } } })),
    staleTime: 60 * 60_000,
    retry: false,
  });
}

export function transmittersQuery(catalog: string | null) {
  return queryOptions({
    queryKey: ["get", "/api/satellites/{catalog}/transmitters", catalog] as const,
    queryFn: async (): Promise<TransmittersResponse> =>
      unwrap(
        await client.GET("/api/satellites/{catalog}/transmitters", {
          params: { path: { catalog: catalog ?? "" } },
        }),
      ),
    enabled: catalog !== null,
    staleTime: 60 * 60_000,
    retry: false,
  });
}

export function devicesQuery() {
  return queryOptions({
    queryKey: DEVICES_KEY,
    queryFn: async (): Promise<DevicesResponse> => unwrap(await client.GET("/api/devices")),
  });
}

export function nmeaDevicesQuery() {
  return queryOptions({
    queryKey: NMEA_DEVICES_KEY,
    queryFn: async (): Promise<SerialDevicesResponse> =>
      unwrap(await client.GET("/api/position/nmea-devices")),
    staleTime: 5_000,
  });
}

export function serialPortsQuery() {
  return queryOptions({
    queryKey: SERIAL_PORTS_KEY,
    queryFn: async (): Promise<SerialDevicesResponse> =>
      unwrap(await client.GET("/api/serial/ports")),
    staleTime: 5_000,
  });
}

export function serverOutputsQuery() {
  return queryOptions({
    queryKey: SERVER_OUTPUTS_KEY,
    queryFn: async (): Promise<ServerOutputsResponse> =>
      unwrap(await client.GET("/api/audio/outputs")),
    staleTime: 5_000,
  });
}

export async function writeSerial(deviceId: string, serial: string): Promise<string> {
  const body = serial === "" ? { device_id: deviceId } : { device_id: deviceId, serial };
  return unwrap(await client.POST("/api/devices/serial", { body })).serial;
}

export async function addNetworkRadio(address: string): Promise<DeviceInfo> {
  return unwrap(await client.POST("/api/devices/network", { body: { address } }));
}

export async function removeNetworkRadio(address: string): Promise<void> {
  unwrap(await client.DELETE("/api/devices/network", { body: { address } }));
}

export async function patchNodeDevice(node: string, settings: DeviceSettings): Promise<void> {
  unwrap(
    await client.PATCH("/api/workspaces/active/nodes/{node}/device", {
      params: { path: { node } },
      body: settings,
    }),
  );
}

export function channelTypesQuery() {
  return queryOptions({
    queryKey: CHANNEL_TYPES_KEY,
    queryFn: async (): Promise<ChannelTypesResponse> =>
      unwrap(await client.GET("/api/channeltypes")),
  });
}

export function encoderTypesQuery() {
  return queryOptions({
    queryKey: ENCODER_TYPES_KEY,
    queryFn: async (): Promise<EncoderTypesResponse> =>
      unwrap(await client.GET("/api/encodertypes")),
  });
}

export async function patchNodeChannel(
  node: string,
  settings: ChannelSettings,
  base?: ChannelSettings,
): Promise<void> {
  unwrap(
    await client.PATCH("/api/workspaces/active/nodes/{node}/channel", {
      params: { path: { node } },
      body: base === undefined ? { settings } : { settings, base },
    }),
  );
}

export function presetsQuery() {
  return queryOptions({
    queryKey: PRESETS_KEY,
    queryFn: async (): Promise<PresetInfo[]> => unwrap(await client.GET("/api/presets")),
  });
}

export async function createPreset(name: string): Promise<number> {
  return unwrap(await client.POST("/api/presets", { body: { name } })).id;
}

export async function applyPreset(id: number): Promise<void> {
  unwrap(await client.POST("/api/presets/{id}/apply", { params: { path: { id } } }));
}

export async function deletePreset(id: number): Promise<void> {
  unwrap(
    await client.DELETE("/api/presets/{id}", {
      params: { path: { id } },
    }),
  );
}

export function bookmarksQuery() {
  return queryOptions({
    queryKey: BOOKMARKS_KEY,
    queryFn: async (): Promise<Bookmark[]> => unwrap(await client.GET("/api/bookmarks")),
  });
}

export async function createBookmark(bookmark: CreateBookmarkRequest): Promise<number> {
  return unwrap(
    await client.POST("/api/bookmarks", {
      body: bookmark,
    }),
  ).id;
}

export async function deleteBookmark(id: number): Promise<void> {
  unwrap(
    await client.DELETE("/api/bookmarks/{id}", {
      params: { path: { id } },
    }),
  );
}

export function accountsQuery() {
  return queryOptions({
    queryKey: ACCOUNTS_KEY,
    queryFn: async (): Promise<Account[]> => unwrap(await client.GET("/api/accounts")).accounts,
  });
}

export async function createAccount(account: Account): Promise<Account> {
  return unwrap(await client.POST("/api/accounts", { body: account }));
}

export async function updateAccount(account: Account): Promise<Account> {
  return unwrap(
    await client.PUT("/api/accounts/{id}", {
      params: { path: { id: account.id } },
      body: account,
    }),
  );
}

export async function deleteAccount(id: string): Promise<void> {
  unwrap(await client.DELETE("/api/accounts/{id}", { params: { path: { id } } }));
}

export const SIGN_IN_POLL_MS = 2_000;

export function signInKey(id: string) {
  return ["get", "/api/accounts/{id}/sign-in", id] as const;
}

export function signInQuery(id: string, enabled: boolean) {
  return queryOptions({
    queryKey: signInKey(id),
    queryFn: async (): Promise<MatrixSignInState> =>
      unwrap(await client.GET("/api/accounts/{id}/sign-in", { params: { path: { id } } })),
    enabled,
    refetchInterval: (query) => (query.state.data?.state === "pending" ? SIGN_IN_POLL_MS : false),
  });
}

export async function startSignIn(id: string): Promise<MatrixSignInPrompt> {
  return unwrap(await client.POST("/api/accounts/{id}/sign-in", { params: { path: { id } } }));
}

export function denoiseModelsQuery(enabled: boolean) {
  return queryOptions({
    queryKey: DENOISE_MODELS_KEY,
    queryFn: async (): Promise<DenoiseModelsResponse> =>
      unwrap(await client.GET("/api/denoise-models")),
    enabled,
    refetchInterval: (query) =>
      query.state.data?.models.some((model) => model.state === "downloading")
        ? MODEL_POLL_MS
        : false,
  });
}

export async function downloadDenoiseModel(model: DenoiseModel): Promise<void> {
  unwrap(await client.POST("/api/denoise-models/{model}", { params: { path: { model } } }));
}

export async function deleteDenoiseModel(model: DenoiseModel): Promise<void> {
  unwrap(await client.DELETE("/api/denoise-models/{model}", { params: { path: { model } } }));
}

export function speechModelsQuery() {
  return queryOptions({
    queryKey: SPEECH_MODELS_KEY,
    queryFn: async (): Promise<SpeechModelsResponse> =>
      unwrap(await client.GET("/api/speech-models")),
    refetchInterval: (query) =>
      query.state.data?.models.some((model) => model.state === "downloading")
        ? MODEL_POLL_MS
        : false,
  });
}

export async function downloadSpeechModel(model: SpeechModel): Promise<void> {
  unwrap(await client.POST("/api/speech-models/{model}", { params: { path: { model } } }));
}

export async function deleteSpeechModel(model: SpeechModel): Promise<void> {
  unwrap(await client.DELETE("/api/speech-models/{model}", { params: { path: { model } } }));
}

export function savedRadiosQuery() {
  return queryOptions({
    queryKey: SAVED_RADIOS_KEY,
    queryFn: async (): Promise<SavedRadio[]> => unwrap(await client.GET("/api/saved-radios")),
  });
}

export async function saveRadio(radio: SaveRadioRequest): Promise<number> {
  return unwrap(await client.POST("/api/saved-radios", { body: radio })).id;
}

export async function deleteSavedRadio(id: number): Promise<void> {
  unwrap(
    await client.DELETE("/api/saved-radios/{id}", {
      params: { path: { id } },
    }),
  );
}

export function recordingsQuery() {
  return queryOptions({
    queryKey: RECORDINGS_KEY,
    queryFn: async (): Promise<RecordingsResponse> => unwrap(await client.GET("/api/recordings")),
  });
}

export function audioRecordingsQuery() {
  return queryOptions({
    queryKey: AUDIO_RECORDINGS_KEY,
    queryFn: async (): Promise<AudioRecordingsResponse> =>
      unwrap(await client.GET("/api/audiorecordings")),
  });
}

export async function uploadAudioRecording(file: File): Promise<AudioRecordingInfo> {
  const body = new FormData();
  body.append("file", file, file.name);
  return unwrap(await client.POST("/api/audiorecordings", { body: body as unknown as never }));
}

export function audioRecordingDownloadUrl(file: string): string {
  return withToken(`/api/audiorecordings/${encodeURIComponent(file)}/download`);
}

export function audioRecordingUrl(file: string): string {
  return withToken(`/api/audiorecordings/${encodeURIComponent(file)}`);
}

export async function revealAudioRecording(file: string): Promise<void> {
  unwrap(
    await client.POST("/api/audiorecordings/{file}/reveal", {
      params: { path: { file } },
    }),
  );
}

export async function deleteAudioRecording(file: string): Promise<void> {
  unwrap(
    await client.DELETE("/api/audiorecordings/{file}", {
      params: { path: { file } },
    }),
  );
}

export function recordingDownloadUrl(id: number, format: RecordingFormat): string {
  const path = `/api/recordings/${id}/download`;
  return withToken(format === "sigmf" ? path : `${path}?format=${format}`);
}

export async function annotateRecording(
  id: number,
  annotation: RecordingAnnotation,
): Promise<RecordingInfo> {
  return unwrap(
    await client.PUT("/api/recordings/{id}/annotation", {
      params: { path: { id } },
      body: annotation,
    }),
  );
}

export async function uploadRecording(files: readonly File[]): Promise<RecordingInfo> {
  const body = new FormData();
  for (const file of files) {
    body.append(uploadField(file.name), file, file.name);
  }
  return unwrap(
    await client.POST("/api/recordings", {
      body: body as unknown as never,
    }),
  );
}

function uploadField(name: string): "archive" | "meta" | "data" {
  if (name.endsWith(".sigmf-meta")) {
    return "meta";
  }
  return name.endsWith(".sigmf-data") ? "data" : "archive";
}

export async function deleteRecording(id: number): Promise<void> {
  unwrap(
    await client.DELETE("/api/recordings/{id}", {
      params: { path: { id } },
    }),
  );
}

export async function revealRecording(id: number): Promise<void> {
  unwrap(await client.POST("/api/recordings/{id}/reveal", { params: { path: { id } } }));
}

export async function revealRecordingsDir(): Promise<void> {
  unwrap(await client.POST("/api/recordings/reveal", {}));
}

export function templatesQuery() {
  return queryOptions({
    queryKey: TEMPLATES_KEY,
    queryFn: async (): Promise<TemplatesResponse> => unwrap(await client.GET("/api/templates")),
    staleTime: 30_000,
  });
}

export async function applyTemplate(id: string, node: string): Promise<void> {
  unwrap(
    await client.POST("/api/templates/{id}/apply", {
      params: { path: { id } },
      body: { node },
    }),
  );
}

export function examplesQuery() {
  return queryOptions({
    queryKey: EXAMPLES_KEY,
    queryFn: async (): Promise<ExamplesResponse> => unwrap(await client.GET("/api/examples")),
    staleTime: 30_000,
  });
}

export async function importExample(id: string): Promise<number> {
  return unwrap(await client.POST("/api/examples/{id}/import", { params: { path: { id } } })).id;
}

export function lessonsQuery() {
  return queryOptions({
    queryKey: LESSONS_KEY,
    queryFn: async (): Promise<LessonsResponse> => unwrap(await client.GET("/api/lessons")),
    staleTime: 30_000,
  });
}

export async function startLesson(id: string): Promise<number> {
  return unwrap(await client.POST("/api/lessons/{id}/start", { params: { path: { id } } })).id;
}

export function authQuery() {
  return queryOptions({
    queryKey: AUTH_KEY,
    queryFn: async (): Promise<AuthInfo> => unwrap(await client.GET("/api/auth")),
    staleTime: Number.POSITIVE_INFINITY,
  });
}

export const ME_KEY = ["get", "/api/me"] as const;

export function meQuery() {
  return queryOptions({
    queryKey: ME_KEY,
    queryFn: async (): Promise<Me> => unwrap(await client.GET("/api/me")),
    staleTime: Number.POSITIVE_INFINITY,
    retry: false,
  });
}

export function signInUrl(location: Location): string {
  return `/api/auth/login?next=${encodeURIComponent(location.pathname + location.search)}`;
}

export async function signOut(): Promise<void> {
  const out = unwrap(await client.POST("/api/auth/logout"));
  window.location.assign(out.redirect ?? "/");
}

export async function webTransportOffer(): Promise<TransportOffer | null> {
  const transport = unwrap(await client.GET("/api/transport"));
  if (transport.webtransport === undefined || transport.webtransport === null) {
    return null;
  }
  return { info: transport.webtransport, ticket: transport.ticket ?? null };
}

export async function serverReachable(): Promise<boolean> {
  try {
    return (await client.GET("/api/auth")).response.ok;
  } catch {
    return false;
  }
}

export function workspacesQuery() {
  return queryOptions({
    queryKey: WORKSPACES_KEY,
    queryFn: async (): Promise<WorkspacesResponse> => unwrap(await client.GET("/api/workspaces")),
  });
}

export function workspaceQuery(id: number | null) {
  return queryOptions({
    queryKey: [...WORKSPACES_KEY, id] as const,
    queryFn: async (): Promise<WorkspaceDetail> => {
      return unwrap(
        await client.GET("/api/workspaces/{id}", {
          params: { path: { id: id ?? 0 } },
        }),
      );
    },
    enabled: id !== null,
  });
}

export async function createWorkspace(name: string, snapshot?: WorkspaceSnapshot): Promise<number> {
  return unwrap(
    await client.POST("/api/workspaces", {
      body: { name, ...(snapshot ? { snapshot } : {}) },
    }),
  ).id;
}

export async function createTestWorkspaces(scale: number): Promise<number> {
  return unwrap(await client.POST("/api/workspaces/test", { body: { scale } })).id;
}

export async function updateWorkspace(
  id: number,
  update: { revision: number; name?: string; snapshot?: WorkspaceSnapshot },
): Promise<WorkspaceDetail> {
  return unwrap(
    await client.PUT("/api/workspaces/{id}", {
      params: { path: { id } },
      body: update,
    }),
  );
}

export function workspaceExportUrl(id: number): string {
  return withToken(`/api/workspaces/${id}/export`);
}

export async function importWorkspace(document: WorkspaceExport): Promise<number> {
  return unwrap(await client.POST("/api/workspaces/import", { body: document })).id;
}

export async function cloneWorkspace(id: number): Promise<number> {
  const document = unwrap(
    await client.GET("/api/workspaces/{id}/export", { params: { path: { id } } }),
  );
  return importWorkspace(document);
}

export async function dismissNotice(workspace: number, notice: number): Promise<void> {
  unwrap(
    await client.DELETE("/api/workspaces/{id}/notices/{notice}", {
      params: { path: { id: workspace, notice } },
    }),
  );
}

export async function deleteWorkspace(id: number): Promise<void> {
  unwrap(await client.DELETE("/api/workspaces/{id}", { params: { path: { id } } }));
}

export async function activateWorkspace(id: number): Promise<PatchApplyReport> {
  return unwrap(await client.POST("/api/workspaces/{id}/activate", { params: { path: { id } } }));
}

/** Brings the workspace up. Null when another one became the active workspace meanwhile. */
export async function applyWorkspace(id: number): Promise<PatchApplyReport | null> {
  const result = await client.POST("/api/workspaces/{id}/apply", { params: { path: { id } } });
  return result.response.status === 409 ? null : unwrap(result);
}

export async function stepWorkspace(id: number, step: "undo" | "redo"): Promise<WorkspaceDetail> {
  return unwrap(
    step === "undo"
      ? await client.POST("/api/workspaces/{id}/undo", { params: { path: { id } } })
      : await client.POST("/api/workspaces/{id}/redo", { params: { path: { id } } }),
  );
}

export async function wiringVerdicts(graph: PatchGraph, from: PortRef): Promise<WireVerdict[]> {
  return unwrap(await client.POST("/api/patch/wiring", { body: { graph, from } }));
}

export function patchCatalogQuery() {
  return queryOptions({
    queryKey: PATCH_CATALOG_KEY,
    queryFn: async (): Promise<PatchCatalog> => unwrap(await client.GET("/api/patch/catalog")),
    staleTime: Number.POSITIVE_INFINITY,
  });
}

export function bandRegionsQuery() {
  return queryOptions({
    queryKey: BAND_REGIONS_KEY,
    queryFn: async (): Promise<BandRegionsResponse> =>
      unwrap(await client.GET("/api/bandplan/regions")),
    staleTime: Number.POSITIVE_INFINITY,
  });
}

export function bandPlanQuery(region: string | null) {
  return queryOptions({
    queryKey: ["get", "/api/bandplan/regions/{region}", region] as const,
    queryFn: async (): Promise<BandPlan> =>
      unwrap(
        await client.GET("/api/bandplan/regions/{region}", {
          params: { path: { region: region ?? "" } },
        }),
      ),
    enabled: region !== null,
    staleTime: Number.POSITIVE_INFINITY,
  });
}

export function toolsQuery() {
  return queryOptions({
    queryKey: TOOLS_KEY,
    queryFn: async (): Promise<ToolsResponse> => unwrap(await client.GET("/api/tools")),
    staleTime: Number.POSITIVE_INFINITY,
  });
}

export function toolRunQuery(request: ToolRequest | null) {
  return queryOptions({
    queryKey: [...TOOL_RUN_KEY, request] as const,
    queryFn: async (): Promise<ToolResponse> =>
      unwrap(await client.POST("/api/tools/run", { body: request as ToolRequest })),
    enabled: request !== null,
    staleTime: Number.POSITIVE_INFINITY,
    placeholderData: keepPreviousData,
  });
}

export function fusionQuery(node: string) {
  return queryOptions({
    queryKey: [...FUSION_KEY, node] as const,
    queryFn: async (): Promise<DfFusionView> =>
      unwrap(await client.GET("/api/fusion/{node}", { params: { path: { node } } })),
    staleTime: Number.POSITIVE_INFINITY,
    refetchOnWindowFocus: false,
  });
}

export async function resetFusion(node: string): Promise<void> {
  unwrap(
    await client.DELETE("/api/fusion/{node}", {
      params: { path: { node } },
    }),
  );
}

export async function calibrateArray(node: string): Promise<void> {
  unwrap(await client.POST("/api/arrays/{node}/calibrate", { params: { path: { node } } }));
}

export async function tuneArray(node: string, tune: ArrayTuneRequest): Promise<void> {
  unwrap(await client.PATCH("/api/arrays/{node}/tune", { params: { path: { node } }, body: tune }));
}

export async function startArrayRecording(
  node: string,
  name?: string,
): Promise<ArrayRecordingStarted> {
  return unwrap(
    await client.POST("/api/arrays/{node}/recording", {
      params: { path: { node } },
      body: name === undefined ? {} : { name },
    }),
  );
}

export async function stopArrayRecording(node: string): Promise<void> {
  unwrap(await client.DELETE("/api/arrays/{node}/recording", { params: { path: { node } } }));
}

export function phonesQuery() {
  return queryOptions({
    queryKey: PHONES_KEY,
    queryFn: async (): Promise<PhonesResponse> => unwrap(await client.GET("/api/phones")),
  });
}

export async function setPhoneAccess(access: PhoneAccess): Promise<PhoneAccessStatus> {
  return unwrap(await client.PUT("/api/phones/access", { body: access }));
}

export async function createPairingOffer(name?: string): Promise<PairingOffer> {
  return unwrap(
    await client.POST("/api/phones/offers", { body: name === undefined ? {} : { name } }),
  );
}

export async function cancelPairingOffer(): Promise<void> {
  unwrap(await client.DELETE("/api/phones/offers", {}));
}

export async function renamePhone(id: string, name: string): Promise<Phone> {
  return unwrap(
    await client.PATCH("/api/phones/{id}", { params: { path: { id } }, body: { name } }),
  );
}

export async function revokePhone(id: string): Promise<void> {
  unwrap(await client.DELETE("/api/phones/{id}", { params: { path: { id } } }));
}

export function surveyQuery(node: string) {
  return queryOptions({
    queryKey: [...SURVEY_KEY, node] as const,
    queryFn: async (): Promise<SurveyGrid> =>
      unwrap(await client.GET("/api/survey/{node}", { params: { path: { node } } })),
    refetchOnWindowFocus: false,
  });
}

export async function controlSurvey(node: string, action: SurveyAction): Promise<SurveyGrid> {
  return unwrap(
    await client.POST("/api/survey/{node}", { params: { path: { node } }, body: { action } }),
  );
}

export async function controlSkyScan(node: string, action: SurveyAction): Promise<SkyScanStatus> {
  return unwrap(
    await client.POST("/api/sky-scan/{node}", { params: { path: { node } }, body: { action } }),
  );
}

export async function runTool(request: ToolRequest): Promise<ToolResponse> {
  return unwrap(await client.POST("/api/tools/run", { body: request }));
}

export function aboutQuery(enabled: boolean) {
  return queryOptions({
    queryKey: ABOUT_KEY,
    queryFn: async (): Promise<AboutResponse> => unwrap(await client.GET("/api/about")),
    enabled,
    staleTime: Number.POSITIVE_INFINITY,
    refetchOnWindowFocus: false,
  });
}

export function licenseTextQuery(id: string | null) {
  return queryOptions({
    queryKey: ["get", "/api/about/licenses", id] as const,
    queryFn: async (): Promise<LicenseTextResponse> =>
      unwrap(await client.GET("/api/about/licenses/{id}", { params: { path: { id: id ?? "" } } })),
    enabled: id !== null,
    staleTime: Number.POSITIVE_INFINITY,
    refetchOnWindowFocus: false,
  });
}

export function doctorQuery(enabled: boolean) {
  return queryOptions({
    queryKey: DOCTOR_KEY,
    queryFn: async (): Promise<DoctorReport> => unwrap(await client.GET("/api/doctor")),
    enabled,
    staleTime: Number.POSITIVE_INFINITY,
    refetchOnWindowFocus: false,
  });
}

export function diagnosticsQuery(enabled: boolean) {
  return queryOptions({
    queryKey: DIAGNOSTICS_KEY,
    queryFn: async (): Promise<DiagnosticsReport> => unwrap(await client.GET("/api/diagnostics")),
    enabled,
    staleTime: 0,
    gcTime: 0,
    refetchOnWindowFocus: false,
  });
}

export function spectrumFitsUrl(node: string, take: SpectrumTake): string {
  return withToken(`/api/spectrometer/${encodeURIComponent(node)}/spectrum.fits?take=${take}`);
}

export function skyMapFitsUrl(node: string): string {
  return withToken(`/api/sky-map/${encodeURIComponent(node)}/map.fits`);
}

export function atlasCsvUrl(node: string): string {
  return withToken(`/api/atlas/${encodeURIComponent(node)}/emitters.csv`);
}

export async function nodeAction(node: string, action: NodeAction): Promise<NodeActed> {
  const acted = unwrap(
    await client.POST("/api/workspaces/active/nodes/{node}/actions", {
      params: { path: { node } },
      body: action,
    }),
  );
  const failed = acted.result === "controlled" ? acted.with.find((ack) => ack.error != null) : null;
  if (failed?.error != null) {
    throw new Error(failed.error);
  }
  return acted;
}

export function decoderLogQuery(filter: DecoderLogFilter) {
  const query = normalizeFilter(filter);
  return queryOptions({
    queryKey: [...DECODER_LOG_KEY, query] as const,
    queryFn: async (): Promise<DecoderLogResponse> =>
      unwrap(await client.GET("/api/decoderlog", { params: { query } })),
  });
}

export function decoderLogGroupsQuery(filter: DecoderLogFilter, by: LogGroupKey) {
  const query = normalizeFilter(filter);
  return queryOptions({
    queryKey: [...DECODER_LOG_KEY, DECODER_LOG_GROUPS, by, query] as const,
    queryFn: async (): Promise<DecoderLogGroupsResponse> =>
      unwrap(await client.GET("/api/decoderlog/groups/{by}", { params: { path: { by }, query } })),
  });
}

export async function clearDecoderLog(filter: DecoderLogFilter): Promise<number> {
  return unwrap(
    await client.DELETE("/api/decoderlog", {
      params: { query: normalizeFilter(filter) },
    }),
  ).deleted;
}

export async function clearSink(node: string): Promise<void> {
  unwrap(
    await client.DELETE("/api/sinks/{node}", {
      params: { path: { node } },
    }),
  );
}

export function decoderLogExportUrl(format: ExportFormat, filter: DecoderLogFilter): string {
  const { limit: _limit, ...rest } = normalizeFilter(filter);
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(rest)) {
    params.set(key, String(value));
  }
  const query = params.toString();
  return withToken(
    query.length > 0
      ? `/api/decoderlog/export/${format}?${query}`
      : `/api/decoderlog/export/${format}`,
  );
}

function normalizeFilter(filter: DecoderLogFilter): DecoderLogFilter {
  const normalized: DecoderLogFilter = {};
  for (const [key, value] of Object.entries(filter)) {
    if (value != null && value !== "") {
      (normalized as Record<string, string | number>)[key] = value;
    }
  }
  return normalized;
}

export class ApiRequestError extends Error {
  readonly status: number;
  readonly code: ErrorCode | undefined;
  readonly detail: string | undefined;

  constructor(
    message: string,
    status: number,
    code: ErrorCode | undefined,
    detail: string | undefined,
  ) {
    super(message);
    this.name = "ApiRequestError";
    this.status = status;
    this.code = code;
    this.detail = detail;
  }
}

export function unwrap<T>(result: { data?: T; error?: unknown; response: Response }): T {
  const { data, error, response } = result;
  if (response.ok) {
    return data as T;
  }
  if (isApiError(error)) {
    throw new ApiRequestError(
      error.detail ? `${error.error}: ${error.detail}` : error.error,
      response.status,
      error.code ?? undefined,
      error.detail ?? undefined,
    );
  }
  const body = typeof error === "string" ? error.trim().slice(0, 200) : "";
  throw new ApiRequestError(
    body.length > 0
      ? `HTTP ${response.status}: ${body}`
      : `HTTP ${response.status}: no response from the server`,
    response.status,
    undefined,
    undefined,
  );
}

function isApiError(error: unknown): error is ApiError {
  return (
    typeof error === "object" &&
    error !== null &&
    typeof (error as { error?: unknown }).error === "string"
  );
}

export function radioModelsQuery() {
  return queryOptions({
    queryKey: CPS_MODELS_KEY,
    queryFn: async (): Promise<RadioModelsResponse> => unwrap(await client.GET("/api/cps/models")),
    staleTime: Number.POSITIVE_INFINITY,
  });
}

export function cpsPortsQuery() {
  return queryOptions({
    queryKey: CPS_PORTS_KEY,
    queryFn: async (): Promise<CpsPortsResponse> => unwrap(await client.GET("/api/cps/ports")),
  });
}

export function cpsLibraryQuery() {
  return queryOptions({
    queryKey: CPS_LIBRARY_KEY,
    queryFn: async (): Promise<CpsLibraryResponse> => unwrap(await client.GET("/api/cps/library")),
  });
}

export function cpsJobsQuery(active: boolean) {
  return queryOptions({
    queryKey: CPS_JOBS_KEY,
    queryFn: async (): Promise<CpsJobsResponse> => unwrap(await client.GET("/api/cps/jobs")),
    refetchInterval: active ? 400 : false,
  });
}

export function cpsCodeplugQuery(id: number | null) {
  return queryOptions({
    queryKey: ["get", "/api/cps/codeplugs", id] as const,
    enabled: id !== null,
    queryFn: async (): Promise<CpsCodeplugDetail> =>
      unwrap(await client.GET("/api/cps/codeplugs/{id}", { params: { path: { id: id ?? 0 } } })),
  });
}

export async function identifyRadio(model_id: string, port: string): Promise<RadioIdent> {
  return unwrap(await client.POST("/api/cps/identify", { body: { model_id, port } }));
}

export async function readRadio(request: CpsReadRequest): Promise<CpsJob> {
  return unwrap(await client.POST("/api/cps/read", { body: request }));
}

export async function writeRadio(request: CpsWriteRequest): Promise<CpsJob> {
  return unwrap(await client.POST("/api/cps/write", { body: request }));
}

export async function cancelCpsJob(id: number): Promise<CpsJob> {
  return unwrap(await client.DELETE("/api/cps/jobs/{id}", { params: { path: { id } } }));
}

export async function createCpsUser(request: CpsUserRequest): Promise<number> {
  return unwrap(await client.POST("/api/cps/users", { body: request })).id;
}

export async function saveCpsUser(id: number, request: CpsUserRequest): Promise<void> {
  unwrap(await client.PATCH("/api/cps/users/{id}", { params: { path: { id } }, body: request }));
}

export async function createCpsGroup(request: CpsGroupRequest): Promise<number> {
  return unwrap(await client.POST("/api/cps/groups", { body: request })).id;
}

export async function saveCpsGroup(id: number, request: CpsGroupRequest): Promise<void> {
  unwrap(await client.PATCH("/api/cps/groups/{id}", { params: { path: { id } }, body: request }));
}

export async function deleteCpsGroup(id: number): Promise<void> {
  unwrap(await client.DELETE("/api/cps/groups/{id}", { params: { path: { id } } }));
}

export async function addCpsGroupRadio(id: number, request: CpsGroupRadioRequest): Promise<number> {
  return unwrap(
    await client.POST("/api/cps/groups/{id}/radios", { params: { path: { id } }, body: request }),
  ).id;
}

export async function writeCpsGroupRadio(
  id: number,
  request: CpsGroupWriteRequest,
): Promise<CpsJob> {
  return unwrap(
    await client.POST("/api/cps/groups/{id}/write", { params: { path: { id } }, body: request }),
  );
}

export async function deleteCpsUser(id: number): Promise<void> {
  unwrap(await client.DELETE("/api/cps/users/{id}", { params: { path: { id } } }));
}

export async function createCpsDevice(request: CpsDeviceRequest): Promise<number> {
  return unwrap(await client.POST("/api/cps/devices", { body: request })).id;
}

export async function deleteCpsDevice(id: number): Promise<void> {
  unwrap(await client.DELETE("/api/cps/devices/{id}", { params: { path: { id } } }));
}

export async function saveCpsCodeplug(
  id: number,
  request: CpsCodeplugRequest,
): Promise<CpsCodeplugDetail> {
  return unwrap(
    await client.PATCH("/api/cps/codeplugs/{id}", { params: { path: { id } }, body: request }),
  );
}

export async function deleteCpsCodeplug(id: number): Promise<void> {
  unwrap(await client.DELETE("/api/cps/codeplugs/{id}", { params: { path: { id } } }));
}

export async function convertCpsCodeplug(
  id: number,
  request: CpsConvertRequest,
): Promise<CpsConvertResponse> {
  return unwrap(
    await client.POST("/api/cps/codeplugs/{id}/convert", {
      params: { path: { id } },
      body: request,
    }),
  );
}

export async function mergeCpsCodeplug(
  id: number,
  request: CpsMergeRequest,
): Promise<CpsConvertResponse> {
  return unwrap(
    await client.POST("/api/cps/codeplugs/{id}/merge", {
      params: { path: { id } },
      body: request,
    }),
  );
}

export function nanoVnaLibraryQuery() {
  return queryOptions({
    queryKey: NANOVNA_LIBRARY_KEY,
    queryFn: async (): Promise<NanoVnaLibraryResponse> =>
      unwrap(await client.GET("/api/nanovna/library")),
  });
}

export function nanoVnaMeasurementQuery(id: number | null) {
  return queryOptions({
    queryKey: ["get", "/api/nanovna/measurements", id] as const,
    enabled: id !== null,
    staleTime: Number.POSITIVE_INFINITY,
    queryFn: async (): Promise<NanoVnaMeasurement> =>
      unwrap(
        await client.GET("/api/nanovna/measurements/{id}", {
          params: { path: { id: id ?? 0 } },
        }),
      ),
  });
}

export async function createNanoVnaAntenna(
  request: NanoVnaAntennaRequest,
): Promise<NanoVnaAntenna> {
  return unwrap(await client.POST("/api/nanovna/antennas", { body: request }));
}

export async function updateNanoVnaAntenna(
  id: number,
  request: NanoVnaAntennaRequest,
): Promise<NanoVnaAntenna> {
  return unwrap(
    await client.PATCH("/api/nanovna/antennas/{id}", { params: { path: { id } }, body: request }),
  );
}

export async function deleteNanoVnaAntenna(id: number): Promise<void> {
  unwrap(await client.DELETE("/api/nanovna/antennas/{id}", { params: { path: { id } } }));
}

export async function saveNanoVnaMeasurement(
  antennaId: number,
  request: SaveNanoVnaMeasurementRequest,
): Promise<NanoVnaMeasurementInfo> {
  return unwrap(
    await client.POST("/api/nanovna/antennas/{id}/measurements", {
      params: { path: { id: antennaId } },
      body: request,
    }),
  );
}

export async function updateNanoVnaMeasurement(
  id: number,
  request: UpdateNanoVnaMeasurementRequest,
): Promise<NanoVnaMeasurementInfo> {
  return unwrap(
    await client.PATCH("/api/nanovna/measurements/{id}", {
      params: { path: { id } },
      body: request,
    }),
  );
}

export async function deleteNanoVnaMeasurement(id: number): Promise<void> {
  unwrap(await client.DELETE("/api/nanovna/measurements/{id}", { params: { path: { id } } }));
}
