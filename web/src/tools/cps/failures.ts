import { failuresShownTogether } from "../../lib/mutations";

export const CPS_ACTIONS = ["cps-action"] as const;

/** Every radio and codeplug action reports here; the panel shows the newest one's failure. */
export const failures = failuresShownTogether(CPS_ACTIONS);
