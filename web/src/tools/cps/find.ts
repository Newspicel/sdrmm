/** The indexes of the entries whose text has every word of the search. */
export function found<T>(
  entries: readonly T[],
  search: string,
  text: (entry: T) => string,
): number[] {
  const words = search.toLowerCase().split(/\s+/).filter(Boolean);
  return entries.flatMap((entry, index) => {
    const held = words.length === 0 ? "" : text(entry).toLowerCase();
    return words.every((word) => held.includes(word)) ? [index] : [];
  });
}

const STEPS: Record<string, number> = { ArrowDown: 1, ArrowUp: -1 };

/** Where an arrow key goes from `picked` within what is shown, if it goes anywhere. */
export function nextEntry(
  shown: readonly number[],
  picked: number,
  key: string,
): number | undefined {
  const step = STEPS[key];
  if (step === undefined) {
    return undefined;
  }
  const at = shown.indexOf(picked);
  return at === -1 ? shown[0] : shown[at + step];
}
