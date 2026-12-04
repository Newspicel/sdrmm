/** `setTimeout` with a numeric id everywhere: Node hands back an object where the browser hands back a number. */
export function later(run: () => void, ms: number): number {
  const id: unknown = setTimeout(run, ms);
  return Number(id);
}
