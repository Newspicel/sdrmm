import { statusStore } from "./liveStore";
import type { ScheduleStatus } from "./types";

export const useScheduleStore = statusStore<ScheduleStatus>("schedule", (event) =>
  event.type === "ScheduleUpdate" ? event.data.status : null,
);
