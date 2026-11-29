import PlatformUtil from "Common/UI/Utils/Platform";

export type DashboardHistoryShortcutAction = "undo" | "redo";

function isEditableElement(target: EventTarget | null): boolean {
  if (!target || !(target instanceof HTMLElement)) {
    return false;
  }

  const tagName: string = target.tagName.toLowerCase();

  if (
    tagName === "input" ||
    tagName === "textarea" ||
    tagName === "select" ||
    target.isContentEditable
  ) {
    return true;
  }

  return Boolean(target.closest('[contenteditable="true"]'));
}

function isInsideOpenModal(target: EventTarget | null): boolean {
  if (target instanceof HTMLElement) {
    if (target.closest('[role="dialog"], [aria-modal="true"]')) {
      return true;
    }
  }

  if (typeof document !== "undefined") {
    return Boolean(
      document.querySelector('[role="dialog"], [aria-modal="true"]'),
    );
  }

  return false;
}

/*
 * Matches Cmd/Ctrl+Z for Undo and Cmd/Ctrl+Shift+Z or Ctrl+Y for Redo while
 * editing the dashboard canvas. Ignores text inputs and open modals so
 * native text undo inside widget settings or variables dialogs keeps working.
 */
export function getDashboardHistoryShortcutAction(
  event: KeyboardEvent,
): DashboardHistoryShortcutAction | null {
  if (event.altKey) {
    return null;
  }

  const hasPrimaryModifier: boolean = event.metaKey || event.ctrlKey;

  if (!hasPrimaryModifier) {
    return null;
  }

  if (isEditableElement(event.target) || isInsideOpenModal(event.target)) {
    return null;
  }

  const key: string = (event.key || "").toLowerCase();

  if (key === "z") {
    return event.shiftKey ? "redo" : "undo";
  }

  if (key === "y" && event.ctrlKey && !event.metaKey && !event.shiftKey) {
    return "redo";
  }

  return null;
}

export function getDashboardHistoryShortcutLabels(): {
  undo: string;
  redo: string;
} {
  const isApple: boolean = PlatformUtil.isApplePlatform();

  return {
    undo: isApple ? "⌘Z" : "Ctrl+Z",
    redo: isApple ? "⇧⌘Z" : "Ctrl+Shift+Z",
  };
}
