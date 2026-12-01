/** The name a two-step button carries once armed, so a second press is read as the yes. */
export function confirmLabel(label: string): string {
  return `Confirm ${label.charAt(0).toLowerCase()}${label.slice(1)}`;
}
