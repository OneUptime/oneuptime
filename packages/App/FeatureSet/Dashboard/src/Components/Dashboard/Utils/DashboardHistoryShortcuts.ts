import PlatformUtil from "Common/UI/Utils/Platform";
import {
  hasOpenModalDialog,
  isTextEntryTarget,
  shouldIgnoreGlobalKeyPress,
} from "Common/UI/Utils/GlobalKeyboardShortcut";

export type DashboardHistoryShortcutAction =
  | "undo"
  | "redo"
  | "save"
  | "duplicate"
  | "delete";

function isEditableElement(target: EventTarget | null): boolean {
  if (!target) {
    return false;
  }

  if (isTextEntryTarget(target)) {
    return true;
  }

  if (target instanceof HTMLElement) {
    return Boolean(
      target.closest('[contenteditable="true"], [contenteditable=""]'),
    );
  }

  return false;
}

function isInsideOpenModal(target: EventTarget | null): boolean {
  if (typeof document !== "undefined" && hasOpenModalDialog(document)) {
    return true;
  }

  if (target instanceof HTMLElement) {
    if (target.closest('[role="dialog"], [aria-modal="true"]')) {
      return true;
    }
  }

  return false;
}

/*
 * Matches edit-mode canvas keyboard shortcuts:
 * - Cmd/Ctrl+Z for Undo
 * - Cmd/Ctrl+Shift+Z or Ctrl+Y for Redo
 * - Cmd/Ctrl+S for Save Changes
 * - Cmd/Ctrl+D for Duplicate selected widget
 * - Delete / Backspace for Delete selected widget
 *
 * Ignores text inputs, contenteditable regions, and open modals so native text
 * editing inside widget settings, inline pickers, or dialogs keeps working.
 */
export function getDashboardHistoryShortcutAction(
  event: KeyboardEvent,
): DashboardHistoryShortcutAction | null {
  if (event.isComposing || event.defaultPrevented) {
    return null;
  }

  if (isInsideOpenModal(event.target)) {
    return null;
  }

  const hasPrimaryModifier: boolean = event.metaKey || event.ctrlKey;

  if (!hasPrimaryModifier) {
    if (event.altKey) {
      return null;
    }

    if (shouldIgnoreGlobalKeyPress(event) || isEditableElement(event.target)) {
      return null;
    }

    if (event.key === "Delete" || event.key === "Backspace") {
      return "delete";
    }

    return null;
  }

  if (event.altKey) {
    return null;
  }

  if (isEditableElement(event.target)) {
    return null;
  }

  const key: string = (event.key || "").toLowerCase();

  if (key === "z") {
    return event.shiftKey ? "redo" : "undo";
  }

  if (key === "y" && event.ctrlKey && !event.metaKey && !event.shiftKey) {
    return "redo";
  }

  if (key === "s" && !event.shiftKey) {
    return "save";
  }

  if (key === "d" && !event.shiftKey) {
    return "duplicate";
  }

  return null;
}

export function getDashboardHistoryShortcutLabels(): {
  undo: string;
  redo: string;
  save: string;
  duplicate: string;
  saveAriaKeyShortcut: string;
} {
  const isApple: boolean = PlatformUtil.isApplePlatform();

  return {
    undo: isApple ? "⌘Z" : "Ctrl+Z",
    redo: isApple ? "⇧⌘Z" : "Ctrl+Shift+Z",
    save: isApple ? "⌘S" : "Ctrl+S",
    duplicate: isApple ? "⌘D" : "Ctrl+D",
    saveAriaKeyShortcut: isApple ? "Meta+S" : "Control+S",
  };
}
