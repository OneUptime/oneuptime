import { DASHBOARD_GO_TO_LEADER_KEY } from "../../Utils/KeyboardShortcuts";
import {
  EMPTY_KEYBOARD_SEQUENCE_STATE,
  hasOpenModalDialog,
  KEYBOARD_SEQUENCE_TIMEOUT_IN_MS,
  KeyboardEventLike,
  KeyboardSequenceOutcome,
  KeyboardSequenceResult,
  KeyboardSequenceState,
  reduceKeyboardSequence,
  shouldIgnoreGlobalKeyPress,
} from "Common/UI/Utils/GlobalKeyboardShortcut";
import { MutableRefObject, useEffect, useRef } from "react";

export enum EventTriageKeyAction {
  None = "None",
  Acknowledge = "Acknowledge",
  Resolve = "Resolve",
  PostUpdate = "PostUpdate",
}

export interface EventTriageKeyEventLike extends KeyboardEventLike {
  repeat?: boolean | undefined;
}

export interface EventTriageKeyResolution {
  action: EventTriageKeyAction;
  sequenceState: KeyboardSequenceState;
}

export interface UseEventTriageShortcutsOptions {
  isEnabled?: boolean | undefined;
  onAcknowledge?: (() => void) | undefined;
  onResolve?: (() => void) | undefined;
  onPostUpdate?: (() => void) | undefined;
}

interface ClosestCapableElement {
  closest?: ((selector: string) => Element | null) | undefined;
}

/*
 * Check ancestors as well as the focused node itself: rich-text editors
 * (contenteditable wrappers) often focus an inner paragraph element whose own
 * tagName is "P" and whose jsdom `isContentEditable` is undefined.
 */
export function isInsideTextEntryElement(
  target: EventTarget | null | undefined,
): boolean {
  if (!target) {
    return false;
  }

  const element: ClosestCapableElement = target as ClosestCapableElement;

  if (typeof element.closest !== "function") {
    return false;
  }

  return (
    element.closest(
      '[contenteditable]:not([contenteditable="false"]), input, textarea, select, [role="textbox"]',
    ) !== null
  );
}

/*
 * True when a dropdown menu, listbox, or LayeredPopover is open on the page.
 * Single-key triage shortcuts stand down while a menu or picker is open so
 * typing or navigating inside it never triggers Acknowledge / Resolve / Post Update.
 */
export function hasOpenOverlayControl(
  root: ParentNode | null | undefined,
): boolean {
  if (!root) {
    return false;
  }

  return (
    root.querySelector('[role="menu"], [role="listbox"], .layered-popover') !==
    null
  );
}

/*
 * Pure decision function for 3 AM single-key triage shortcuts on Incident,
 * Alert, and Episode detail views:
 *   - A: Acknowledge
 *   - R: Resolve
 *   - U: Post Update / Add Note
 *
 * Respects text-entry focus, modifier keys, open modals/popovers, repeated
 * keydown events, and the dashboard's "g then <key>" navigation leader so
 * "g then a" still navigates to Alerts instead of acknowledging.
 */
export function resolveEventTriageKeyPress(input: {
  event: EventTriageKeyEventLike;
  isDialogOpen: boolean;
  isOverlayOpen: boolean;
  sequenceState: KeyboardSequenceState;
  now: number;
}): EventTriageKeyResolution {
  if (input.isDialogOpen || input.isOverlayOpen) {
    return {
      action: EventTriageKeyAction.None,
      sequenceState: EMPTY_KEYBOARD_SEQUENCE_STATE,
    };
  }

  if (
    input.event.repeat === true ||
    shouldIgnoreGlobalKeyPress(input.event) ||
    isInsideTextEntryElement(input.event.target)
  ) {
    return {
      action: EventTriageKeyAction.None,
      sequenceState: EMPTY_KEYBOARD_SEQUENCE_STATE,
    };
  }

  if (input.event.shiftKey === true) {
    return {
      action: EventTriageKeyAction.None,
      sequenceState: EMPTY_KEYBOARD_SEQUENCE_STATE,
    };
  }

  const sequence: KeyboardSequenceResult = reduceKeyboardSequence({
    state: input.sequenceState,
    key: input.event.key,
    now: input.now,
    leaderKey: DASHBOARD_GO_TO_LEADER_KEY,
    timeoutInMs: KEYBOARD_SEQUENCE_TIMEOUT_IN_MS,
  });

  if (
    sequence.outcome === KeyboardSequenceOutcome.Armed ||
    sequence.outcome === KeyboardSequenceOutcome.Completed
  ) {
    return {
      action: EventTriageKeyAction.None,
      sequenceState: sequence.state,
    };
  }

  const key: string = input.event.key.toLowerCase();

  if (key === "a") {
    return {
      action: EventTriageKeyAction.Acknowledge,
      sequenceState: sequence.state,
    };
  }

  if (key === "r") {
    return {
      action: EventTriageKeyAction.Resolve,
      sequenceState: sequence.state,
    };
  }

  if (key === "u") {
    return {
      action: EventTriageKeyAction.PostUpdate,
      sequenceState: sequence.state,
    };
  }

  return {
    action: EventTriageKeyAction.None,
    sequenceState: sequence.state,
  };
}

export default function useEventTriageShortcuts(
  options: UseEventTriageShortcutsOptions,
): void {
  const optionsRef: MutableRefObject<UseEventTriageShortcutsOptions> =
    useRef<UseEventTriageShortcutsOptions>(options);
  optionsRef.current = options;

  const sequenceStateRef: MutableRefObject<KeyboardSequenceState> =
    useRef<KeyboardSequenceState>(EMPTY_KEYBOARD_SEQUENCE_STATE);

  const isEnabled: boolean =
    options.isEnabled !== false &&
    Boolean(options.onAcknowledge || options.onResolve || options.onPostUpdate);

  useEffect(() => {
    if (!isEnabled || typeof document === "undefined") {
      return undefined;
    }

    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      const resolution: EventTriageKeyResolution = resolveEventTriageKeyPress({
        event: event,
        isDialogOpen: hasOpenModalDialog(document),
        isOverlayOpen: hasOpenOverlayControl(document),
        sequenceState: sequenceStateRef.current,
        now: Date.now(),
      });

      sequenceStateRef.current = resolution.sequenceState;

      const latest: UseEventTriageShortcutsOptions = optionsRef.current;

      if (
        resolution.action === EventTriageKeyAction.Acknowledge &&
        latest.onAcknowledge
      ) {
        event.preventDefault();
        latest.onAcknowledge();
        return;
      }

      if (
        resolution.action === EventTriageKeyAction.Resolve &&
        latest.onResolve
      ) {
        event.preventDefault();
        latest.onResolve();
        return;
      }

      if (
        resolution.action === EventTriageKeyAction.PostUpdate &&
        latest.onPostUpdate
      ) {
        event.preventDefault();
        latest.onPostUpdate();
      }
    };

    document.addEventListener("keydown", onKeyDown);

    return () => {
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [isEnabled]);
}
