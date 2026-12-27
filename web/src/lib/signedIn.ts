import { useQuery } from "@tanstack/react-query";
import { ApiRequestError, authQuery, meQuery } from "./api";

/**
 * Whether this browser may change the workspace, for hooks above the `AccessGate` that provides the
 * role. It only watches the queries the gate runs, and is false until they say who this is.
 */
export function useSignedInCanEdit(): boolean {
  const auth = useQuery({ ...authQuery(), enabled: false }).data;
  const me = useQuery({ ...meQuery(), enabled: false });
  if (auth === undefined || me.status === "pending") {
    return false;
  }
  if (auth.token_required || auth.sign_in) {
    const denied = me.error instanceof ApiRequestError && me.error.status === 401;
    return me.data !== undefined && !denied && me.data.role !== "viewer";
  }
  return me.data?.role !== "viewer";
}
