import { KeyboardEventLike } from "Common/UI/Utils/GlobalKeyboardShortcut";

/*
 * The keys of a postmortem written full screen (issue #12705), as a pure
 * table: a keydown becomes a PostmortemFullScreenKeyAction here and nowhere
 * else, so the window listener (usePostmortemFullScreen) and the tests read
 * one rule. React-free and DOM-free, so App's tests run it in node.
 *
 *   Escape   leave full screen, back to the incident's page
 *
 * Escape is heard while the person writes, unlike a dashboard's (whose
 * Escape in a text field is the field's): the postmortem is the text the
 * person writes in, and leaving full screen keeps every word, the caret and
 * the focus where they are. As code editors and Markdown editors leave their
 * own full screen.
 *
 * One Escape never does two things. It is the full screen's only when
 * nothing else had it first: not with a chord (Ctrl, Cmd, Alt or Shift: the
 * browser's), not one another handler took - a menu, a tooltip, the "/" and
 * "@" lists or the menu over selected words close on it and mark it
 * (preventDefault) - not while a dialog or a menu is in front, not when it
 * repeats from being held down, not while it ends the composing of a word
 * (an input method's Escape), and not while the browser shows the page full
 * screen, whose own Escape leaves that first.
 */

export enum PostmortemFullScreenKeyAction {
  Exit = "ExitFullScreen",
}

export interface PostmortemFullScreenKeyInput extends KeyboardEventLike {
  repeat?: boolean | undefined;
  // An input method composing a word: its Escape cancels the word.
  isComposing?: boolean | undefined;
  // 229: a key an input method is handling, as some browsers report it.
  keyCode?: number | undefined;
}

// What browsers report for a key an input method is handling.
export const INPUT_METHOD_KEY_CODE: number = 229;

export function getPostmortemFullScreenKeyAction(data: {
  event: PostmortemFullScreenKeyInput;
  // Whether a dialog or a menu is in front of the postmortem.
  hasOpenLayer: boolean;
  // Whether the browser shows the page full screen: its Escape is the browser's.
  isBrowserFullScreen: boolean;
}): PostmortemFullScreenKeyAction | null {
  const event: PostmortemFullScreenKeyInput = data.event;

  if (event.key !== "Escape" && event.key !== "Esc") {
    return null;
  }

  if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) {
    return null;
  }

  if (
    event.defaultPrevented ||
    event.repeat ||
    event.isComposing ||
    event.keyCode === INPUT_METHOD_KEY_CODE
  ) {
    return null;
  }

  if (data.hasOpenLayer || data.isBrowserFullScreen) {
    return null;
  }

  return PostmortemFullScreenKeyAction.Exit;
}
