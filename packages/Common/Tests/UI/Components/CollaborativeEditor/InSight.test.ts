import { afterEach, describe, expect, test } from "@jest/globals";
import {
  getHeaderHeightOver,
  isCaretInSight,
  isInSight,
  WordsBox,
} from "../../../../UI/Components/CollaborativeEditor/InSight";

/*
 * Whether words of the editor can be seen (#13602): the "/" and "@" lists
 * and the menu over selected words are drawn only while the words they hang
 * from can be. jsdom draws nothing, so each box is placed where a browser
 * would draw it; its window is 1024 by 768.
 */

interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

function placeAt(element: HTMLElement, box: Box): void {
  element.getBoundingClientRect = (): DOMRect => {
    return {
      x: box.left,
      y: box.top,
      left: box.left,
      top: box.top,
      width: box.width,
      height: box.height,
      right: box.left + box.width,
      bottom: box.top + box.height,
      toJSON: (): string => {
        return "";
      },
    } as DOMRect;
  };
}

// An editor's own element, in `parent` (the page's body by default).
function editorIn(parent: HTMLElement = document.body): HTMLElement {
  const editor: HTMLElement = document.createElement("div");
  editor.setAttribute("contenteditable", "true");
  parent.appendChild(editor);
  return editor;
}

function boxIn(
  parent: HTMLElement,
  style: Partial<CSSStyleDeclaration>,
): HTMLElement {
  const box: HTMLElement = document.createElement("div");
  Object.assign(box.style, style);
  parent.appendChild(box);
  return box;
}

// A line of words, 80 wide and 18 high, its top at `top`.
function line(top: number, left: number = 100): WordsBox {
  return { left: left, top: top, width: 80, height: 18 };
}

afterEach(() => {
  document.body.innerHTML = "";
  document.documentElement.style.removeProperty("--app-header-height");
  Reflect.deleteProperty(document, "fullscreenElement");
});

describe("words in the window", () => {
  test("inside it: in sight", () => {
    expect(isInSight(line(200), editorIn())).toBe(true);
  });

  test("past its top, its foot, or either side: out of sight", () => {
    const editor: HTMLElement = editorIn();

    expect(isInSight(line(-40), editor)).toBe(false);
    expect(isInSight(line(768), editor)).toBe(false);
    expect(isInSight(line(200, -90), editor)).toBe(false);
    expect(isInSight(line(200, 1024), editor)).toBe(false);
  });

  test("partly over an edge: what can still be seen of them counts", () => {
    const editor: HTMLElement = editorIn();

    expect(isInSight(line(-10), editor)).toBe(true);
    expect(isInSight(line(760), editor)).toBe(true);
  });

  test("a '/' with its list's caret: a line high and no wider, gone once its foot passes the window's top", () => {
    const editor: HTMLElement = editorIn();

    expect(isCaretInSight({ left: 100, top: -18, height: 18 }, editor)).toBe(
      false,
    );
    expect(isCaretInSight({ left: 100, top: -17, height: 18 }, editor)).toBe(
      true,
    );
    expect(isCaretInSight({ left: 100, top: 300, height: 18 }, editor)).toBe(
      true,
    );
  });

  test("a caret measured as nothing - no width, no height - still has its place", () => {
    expect(isCaretInSight({ left: 0, top: 0, height: 0 }, editorIn())).toBe(
      true,
    );
  });
});

describe("words in a box that cuts off what overflows it", () => {
  test("the full-screen view's scrolling box: words scrolled up under its bar, above the box, are out of sight", () => {
    // The bar is the top 64px of the window; the box scrolls under it.
    const scroller: HTMLElement = boxIn(document.body, { overflowY: "auto" });
    placeAt(scroller, { left: 0, top: 64, width: 1024, height: 704 });
    const editor: HTMLElement = editorIn(scroller);

    expect(isInSight(line(30), editor)).toBe(false);
    expect(isInSight(line(46), editor)).toBe(false);
    // Its foot below the box's top: some of it shows.
    expect(isInSight(line(50), editor)).toBe(true);
    expect(isInSight(line(400), editor)).toBe(true);
  });

  test("one that cuts off only sideways leaves what is above or below it in sight", () => {
    const sideways: HTMLElement = boxIn(document.body, { overflowX: "hidden" });
    placeAt(sideways, { left: 0, top: 300, width: 500, height: 100 });
    const editor: HTMLElement = editorIn(sideways);

    expect(isInSight(line(100), editor)).toBe(true);
    expect(isInSight(line(320, 600), editor)).toBe(false);
  });

  test("the editor's own box, when it scrolls what it holds", () => {
    const editor: HTMLElement = editorIn();
    editor.style.overflowY = "auto";
    placeAt(editor, { left: 0, top: 300, width: 800, height: 100 });

    expect(isInSight(line(200), editor)).toBe(false);
    expect(isInSight(line(320), editor)).toBe(true);
  });

  test("a box fixed to the window escapes one around it that is no containing block of it", () => {
    const clipping: HTMLElement = boxIn(document.body, { overflow: "hidden" });
    placeAt(clipping, { left: 0, top: 300, width: 500, height: 100 });
    const overlay: HTMLElement = boxIn(clipping, { position: "fixed" });
    const editor: HTMLElement = editorIn(overlay);

    expect(isInSight(line(100), editor)).toBe(true);

    // A transform makes it the overlay's containing block: it cuts it off.
    clipping.style.transform = "translateZ(0)";

    expect(isInSight(line(100), editor)).toBe(false);
  });
});

describe("words under the page's sticky header", () => {
  test("its height is the one MasterPage publishes, and 0 where there is none", () => {
    const editor: HTMLElement = editorIn();

    expect(getHeaderHeightOver(editor)).toBe(0);

    document.documentElement.style.setProperty("--app-header-height", "64px");

    expect(getHeaderHeightOver(editor)).toBe(64);
  });

  test("under it: out of sight; their foot below it: in sight", () => {
    document.documentElement.style.setProperty("--app-header-height", "64px");
    const editor: HTMLElement = editorIn();

    expect(isInSight(line(30), editor)).toBe(false);
    expect(isInSight(line(46), editor)).toBe(false);
    expect(isInSight(line(50), editor)).toBe(true);
    expect(isInSight(line(200), editor)).toBe(true);
  });

  test("it covers no editor in a box fixed to the window - the postmortem full screen, a dialog - which is drawn over it", () => {
    document.documentElement.style.setProperty("--app-header-height", "64px");
    const overlay: HTMLElement = boxIn(document.body, { position: "fixed" });
    const editor: HTMLElement = editorIn(boxIn(overlay, {}));

    expect(getHeaderHeightOver(editor)).toBe(0);
    expect(isInSight(line(30), editor)).toBe(true);
  });

  test("nor one in the element shown full screen, which is the window then", () => {
    document.documentElement.style.setProperty("--app-header-height", "64px");
    const shown: HTMLElement = boxIn(document.body, {});
    placeAt(shown, { left: 0, top: 0, width: 1024, height: 500 });
    const editor: HTMLElement = editorIn(shown);

    Object.defineProperty(document, "fullscreenElement", {
      configurable: true,
      get: (): Element => {
        return shown;
      },
    });

    expect(getHeaderHeightOver(editor)).toBe(0);
    expect(isInSight(line(30), editor)).toBe(true);
    // Past the element's foot, though still in the window: out of sight.
    expect(isInSight(line(600), editor)).toBe(false);
  });
});
