import { statusStore } from "./liveStore";
import type { TranscriberStatus } from "./types";

export const useTranscriberStore = statusStore<TranscriberStatus>("transcriber", (event) =>
  event.type === "TranscriberUpdate" ? event.data.status : null,
);
