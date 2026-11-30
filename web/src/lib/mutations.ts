import { type MutationKey, useMutationState } from "@tanstack/react-query";

/** Options for mutations whose failures one view draws together; read them with `useLatestFailure`. */
export function failuresShownTogether(mutationKey: MutationKey) {
  return { mutationKey, meta: { errors: "inline" as const } };
}

/** The error of the newest mutation under `mutationKey`; null while a newer one runs or once it lands. */
export function useLatestFailure(mutationKey: MutationKey): Error | null {
  const errors = useMutationState({
    filters: { mutationKey },
    select: (mutation) => mutation.state.error,
  });
  return errors.at(-1) ?? null;
}
