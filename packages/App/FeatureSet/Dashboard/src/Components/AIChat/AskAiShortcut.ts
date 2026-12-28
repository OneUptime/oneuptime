/*
 * Ask AI's keyboard shortcut, Cmd/Ctrl + I, and what the panel is found by on
 * the page: shared by the panel (AskAiPanel) and by what stands in for it
 * until it is loaded (LazyAskAiPanel, #12412), so the keys mean the same with
 * the panel there or not.
 */

// The panel, open, as it is found on the page.
export const ASK_AI_PANEL_SELECTOR: string = '[data-testid="ask-ai-panel"]';

export function findOpenAskAiPanel(): HTMLElement | null {
  return document.querySelector<HTMLElement>(ASK_AI_PANEL_SELECTOR);
}

// Whether a modal dialog is up, Ask AI's own sheet aside.
export function hasOpenDialogOtherThan(panel: HTMLElement | null): boolean {
  return Array.from(
    document.querySelectorAll('[role="dialog"][aria-modal="true"]'),
  ).some((dialog: Element): boolean => {
    return dialog !== panel;
  });
}

/*
 * Whether a key press is Cmd/Ctrl + I for Ask AI: no other modifier, and no
 * handler has claimed it (defaultPrevented).
 *
 * Cmd/Ctrl+I is also the universal italics shortcut: while the person is
 * typing in any input, textarea, or rich-text editor, the event is left
 * alone so note and postmortem editors keep their formatting shortcut. Ask
 * AI's own composer has no italics: there, the keys close it.
 */
export function isAskAiShortcut(event: KeyboardEvent): boolean {
  if (
    !(event.metaKey || event.ctrlKey) ||
    event.shiftKey ||
    event.altKey ||
    event.key.toLowerCase() !== "i" ||
    event.defaultPrevented
  ) {
    return false;
  }

  const target: HTMLElement | null = event.target as HTMLElement | null;
  const isInAskAi: boolean = Boolean(target?.closest?.(ASK_AI_PANEL_SELECTOR));

  return !(
    target &&
    !isInAskAi &&
    (target.tagName === "INPUT" ||
      target.tagName === "TEXTAREA" ||
      target.isContentEditable)
  );
}
