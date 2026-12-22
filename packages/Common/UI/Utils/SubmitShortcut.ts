import { ButtonStyleType } from "../Components/Button/Button";
import PlatformUtil from "./Platform";

/*
 * Shared rules for universal Cmd/Ctrl+Enter submission across BasicForm,
 * Modal, SideOver and TextArea.
 *
 * Keeping the chord detection, destructive-style exclusion and platform keycap
 * labels in one pure module guarantees that every surface agrees on when the
 * shortcut may fire and what keycap hint to display.
 */

export interface SubmitShortcutKeyboardEvent {
  key: string;
  metaKey?: boolean | undefined;
  ctrlKey?: boolean | undefined;
  altKey?: boolean | undefined;
  shiftKey?: boolean | undefined;
  defaultPrevented?: boolean | undefined;
  isComposing?: boolean | undefined;
  nativeEvent?: { isComposing?: boolean | undefined } | undefined;
}

/**
 * True when the event is an unmodified Cmd+Enter (macOS/iOS) or Ctrl+Enter
 * (Windows/Linux) that has not already been claimed and is not part of an IME
 * composition.
 */
export function isSubmitShortcutEvent(
  event: SubmitShortcutKeyboardEvent,
): boolean {
  if (event.key !== "Enter") {
    return false;
  }

  if (event.metaKey !== true && event.ctrlKey !== true) {
    return false;
  }

  if (event.altKey === true || event.shiftKey === true) {
    return false;
  }

  if (event.defaultPrevented === true) {
    return false;
  }

  if (event.isComposing === true || event.nativeEvent?.isComposing === true) {
    return false;
  }

  return true;
}

/**
 * Destructive confirmations never answer Cmd/Ctrl+Enter so a stray chord can
 * never delete or destroy something irreversible.
 */
export function isDestructiveButtonStyle(
  style: ButtonStyleType | undefined,
): boolean {
  return (
    style === ButtonStyleType.DANGER || style === ButtonStyleType.DANGER_OUTLINE
  );
}

/**
 * Short visual keycap hint shown on primary submit buttons (hidden on phones
 * via Button's max-sm:hidden styling).
 */
export function getSubmitShortcutHint(
  isApplePlatform: boolean = PlatformUtil.isApplePlatform(),
): string {
  return isApplePlatform ? "⌘↵" : "Ctrl↵";
}

/**
 * WAI-ARIA aria-keyshortcuts value matching the active platform modifier.
 */
export function getSubmitShortcutAriaKeyShortcuts(
  isApplePlatform: boolean = PlatformUtil.isApplePlatform(),
): string {
  return isApplePlatform ? "Meta+Enter" : "Control+Enter";
}
