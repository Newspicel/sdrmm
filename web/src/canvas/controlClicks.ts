const CONTROLS =
  'button, a[href], input, select, textarea, [contenteditable="true"], [role="button"], ' +
  '[role="checkbox"], [role="combobox"], [role="menuitem"], [role="option"], [role="slider"], ' +
  '[role="switch"], [role="tab"]';

/** Whether `target` sits in something the operator presses or types into. */
export function isControl(target: EventTarget | null): boolean {
  return target instanceof Element && target.closest(CONTROLS) !== null;
}

/** A press on a face's own control acts on that control alone. It opens no inspector, so the
 * canvas never narrows under a control in use and pushes its face out of view. */
export function keepControlClicks(event: {
  target: EventTarget | null;
  stopPropagation: () => void;
}): void {
  if (isControl(event.target)) {
    event.stopPropagation();
  }
}
