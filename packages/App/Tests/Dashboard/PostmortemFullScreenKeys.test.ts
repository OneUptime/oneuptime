import { describe, expect, test } from "@jest/globals";
import {
  getPostmortemFullScreenKeyAction,
  INPUT_METHOD_KEY_CODE,
  PostmortemFullScreenKeyAction,
  PostmortemFullScreenKeyInput,
} from "../../FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemFullScreenKeys";

/*
 * The keys of a postmortem written full screen as a pure table (issue
 * #12705): Escape leaves it, even from inside the postmortem being written -
 * every word, the caret and the focus stay where they are. One Escape never
 * does two things, so it is the full screen's only when nothing else had it
 * first: no chord, no other handler that took it (a menu, the "/" list, the
 * menu over selected words), no dialog or menu in front, no key held down,
 * no word being composed - and not while the browser is full screen, whose
 * own Escape leaves that first.
 */

interface FakeElement {
  tagName: string;
  isContentEditable?: boolean;
  getAttribute: (name: string) => string | null;
}

function element(
  tagName: string,
  attributes: Record<string, string> = {},
): FakeElement {
  return {
    tagName: tagName.toUpperCase(),
    getAttribute: (name: string): string | null => {
      return attributes[name] ?? null;
    },
  };
}

function press(
  key: string,
  overrides: Partial<PostmortemFullScreenKeyInput> = {},
  options: { hasOpenLayer?: boolean; isBrowserFullScreen?: boolean } = {},
): PostmortemFullScreenKeyAction | null {
  return getPostmortemFullScreenKeyAction({
    event: {
      key: key,
      target: element("div") as unknown as EventTarget,
      ...overrides,
    },
    hasOpenLayer: Boolean(options.hasOpenLayer),
    isBrowserFullScreen: Boolean(options.isBrowserFullScreen),
  });
}

describe("what leaves a postmortem written full screen", () => {
  test("Escape, by either of its names", () => {
    expect(press("Escape")).toBe(PostmortemFullScreenKeyAction.Exit);
    expect(press("Esc")).toBe(PostmortemFullScreenKeyAction.Exit);
  });

  test("Escape on its bar's buttons, a link or the view itself", () => {
    for (const target of [
      element("button"),
      element("a"),
      element("div", { role: "region" }),
      element("main"),
    ]) {
      expect(
        press("Escape", { target: target as unknown as EventTarget }),
      ).toBe(PostmortemFullScreenKeyAction.Exit);
    }
  });

  test("Escape while writing the postmortem, or a comment on it: the words stay as they are", () => {
    for (const target of [
      {
        ...element("div", { contenteditable: "true" }),
        isContentEditable: true,
      },
      element("textarea"),
      element("input"),
    ]) {
      expect(
        press("Escape", { target: target as unknown as EventTarget }),
      ).toBe(PostmortemFullScreenKeyAction.Exit);
    }
  });

  test("Escape with no target (the window's own key)", () => {
    expect(press("Escape", { target: null })).toBe(
      PostmortemFullScreenKeyAction.Exit,
    );
  });

  test("an Escape whose flags are present and false", () => {
    expect(
      press("Escape", {
        metaKey: false,
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
        defaultPrevented: false,
        repeat: false,
        isComposing: false,
        keyCode: 27,
      }),
    ).toBe(PostmortemFullScreenKeyAction.Exit);
  });
});

describe("what is not the full screen's", () => {
  test("every other key", () => {
    for (const key of [
      "f",
      "F",
      "Enter",
      " ",
      "Backspace",
      "ArrowLeft",
      "q",
      "?",
      "/",
      "@",
      "Tab",
      "F11",
      "escape",
      "",
    ]) {
      expect({ key, action: press(key) }).toEqual({ key, action: null });
    }
  });

  test("Escape in a chord: the browser's, or another shortcut's", () => {
    expect(press("Escape", { metaKey: true })).toBeNull();
    expect(press("Escape", { ctrlKey: true })).toBeNull();
    expect(press("Escape", { altKey: true })).toBeNull();
    // Shift+Escape opens the browser's task manager in Chrome.
    expect(press("Escape", { shiftKey: true })).toBeNull();
  });

  test("an Escape another handler took: the '/' list, the '@' list, the menu over selected words, a menu", () => {
    expect(press("Escape", { defaultPrevented: true })).toBeNull();
  });

  test("an Escape held down, repeating: one press leaves, the rest are not another", () => {
    expect(press("Escape", { repeat: true })).toBeNull();
  });

  test("an Escape that ends the composing of a word: the input method's", () => {
    expect(press("Escape", { isComposing: true })).toBeNull();
    expect(INPUT_METHOD_KEY_CODE).toBe(229);
    expect(press("Escape", { keyCode: INPUT_METHOD_KEY_CODE })).toBeNull();
  });

  test("an Escape while a dialog or a menu is in front: theirs", () => {
    expect(press("Escape", {}, { hasOpenLayer: true })).toBeNull();
  });

  test("an Escape while the browser is full screen: the browser leaves its own first", () => {
    expect(press("Escape", {}, { isBrowserFullScreen: true })).toBeNull();
  });

  test("each reason alone is enough", () => {
    const reasons: Array<{
      overrides: Partial<PostmortemFullScreenKeyInput>;
      options: { hasOpenLayer?: boolean; isBrowserFullScreen?: boolean };
    }> = [
      { overrides: { metaKey: true }, options: {} },
      { overrides: { defaultPrevented: true }, options: {} },
      { overrides: { repeat: true }, options: {} },
      { overrides: { isComposing: true }, options: {} },
      { overrides: {}, options: { hasOpenLayer: true } },
      { overrides: {}, options: { isBrowserFullScreen: true } },
    ];

    for (const reason of reasons) {
      expect({
        reason: reason,
        action: press("Escape", reason.overrides, reason.options),
      }).toEqual({ reason: reason, action: null });
    }
  });
});
