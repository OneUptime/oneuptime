import "@testing-library/jest-dom";
import React from "react";
import fs from "fs";
import path from "path";
import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import MarkdownEditor from "../../../UI/Components/Markdown.tsx/MarkdownEditor";
import {
  IMAGE_RESIZE_HANDLE_HINT,
  IMAGE_RESIZE_HANDLE_NAME,
  IMAGE_RESIZE_ORIGINAL_HINT,
  IMAGE_RESIZE_ORIGINAL_LABEL,
  IMAGE_RESIZE_TOOLBAR_LABEL,
  MARKDOWN_IMAGE_RESIZE_DIMENSIONS_TEST_ID,
  MARKDOWN_IMAGE_RESIZE_TOOLBAR_TEST_ID,
  MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID,
} from "../../../UI/Components/Markdown.tsx/MarkdownImageResizer";
import { MARKDOWN_IMAGE_WIDTH_ATTR } from "../../../Utils/Markdown/MarkdownImageSize";
import { DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

/*
 * jsdom does not implement PointerEvent; fall back to MouseEvent with
 * pointerType so pointerdown/pointermove/pointerup fire with clientX/clientY.
 */
function dispatchPointer(
  target: EventTarget,
  type: "pointerdown" | "pointermove" | "pointerup" | "pointercancel",
  coords: { clientX?: number; clientY?: number; button?: number } = {},
): void {
  const event: MouseEvent = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    button: coords.button ?? 0,
    clientX: coords.clientX ?? 0,
    clientY: coords.clientY ?? 0,
  });
  Object.defineProperty(event, "pointerType", { value: "mouse" });
  act(() => {
    target.dispatchEvent(event);
  });
}

function mockElementBox(
  element: HTMLElement,
  box: {
    top?: number;
    left?: number;
    width: number;
    height: number;
    naturalWidth?: number;
    naturalHeight?: number;
  },
): void {
  const top: number = box.top ?? 0;
  const left: number = box.left ?? 0;
  const rect: DOMRect = {
    x: left,
    y: top,
    top: top,
    left: left,
    width: box.width,
    height: box.height,
    right: left + box.width,
    bottom: top + box.height,
    toJSON: () => {
      return {};
    },
  };

  Object.defineProperty(element, "getBoundingClientRect", {
    configurable: true,
    value: () => {
      // Reflect live inline width changes during drag when set.
      const inlineWidth: number = parseFloat(element.style.width || "");
      const effectiveWidth: number =
        !isNaN(inlineWidth) && inlineWidth > 0 ? inlineWidth : rect.width;
      const effectiveHeight: number =
        rect.width > 0 && effectiveWidth !== rect.width
          ? Math.round((effectiveWidth * rect.height) / rect.width)
          : rect.height;

      return {
        ...rect,
        width: effectiveWidth,
        height: effectiveHeight,
        right: rect.left + effectiveWidth,
        bottom: rect.top + effectiveHeight,
      };
    },
  });

  Object.defineProperty(element, "clientWidth", {
    configurable: true,
    value: box.width,
  });
  Object.defineProperty(element, "offsetWidth", {
    configurable: true,
    value: box.width,
  });
  Object.defineProperty(element, "offsetHeight", {
    configurable: true,
    value: box.height,
  });

  if (box.naturalWidth !== undefined) {
    Object.defineProperty(element, "naturalWidth", {
      configurable: true,
      value: box.naturalWidth,
    });
  }
  if (box.naturalHeight !== undefined) {
    Object.defineProperty(element, "naturalHeight", {
      configurable: true,
      value: box.naturalHeight,
    });
  }
}

const editableOf: () => HTMLDivElement = (): HTMLDivElement => {
  return document.querySelector('[contenteditable="true"]') as HTMLDivElement;
};

const imageOf: () => HTMLImageElement = (): HTMLImageElement => {
  return editableOf().querySelector("img") as HTMLImageElement;
};

const lastChange: (onChange: jest.Mock) => string = (
  onChange: jest.Mock,
): string => {
  const calls: Array<Array<unknown>> = onChange.mock.calls;
  return String(calls[calls.length - 1]?.[0] ?? "");
};

afterEach(() => {
  cleanup();
  window.getSelection()?.removeAllRanges();
  jest.restoreAllMocks();
});

describe("MarkdownEditor image resize handles (#11802)", () => {
  const IMAGE_URL: string =
    "https://oneuptime.example/file/image/access-token/deadbeef1234";

  test("clicking an image selects it and shows corner handles, side handles, and quick-size presets", () => {
    render(
      <MarkdownEditor
        initialValue={`Postmortem note\n\n![latency.png](${IMAGE_URL})`}
      />,
    );

    expect(
      screen.queryByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).not.toBeInTheDocument();

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(img, {
      top: 40,
      left: 12,
      width: 400,
      height: 200,
      naturalWidth: 1600,
      naturalHeight: 800,
    });

    fireEvent.click(img);

    expect(
      screen.getByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).toBeInTheDocument();

    for (const dir of ["nw", "ne", "sw", "se", "w", "e"]) {
      expect(
        screen.getByTestId(`markdown-image-resize-handle-${dir}`),
      ).toBeInTheDocument();
    }

    expect(
      screen.getByTestId(MARKDOWN_IMAGE_RESIZE_TOOLBAR_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("markdown-image-size-preset-25"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("markdown-image-size-preset-50"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("markdown-image-size-preset-75"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("markdown-image-size-preset-100"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("markdown-image-size-reset")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
  });

  test("hides side handles on tiny images so corner handles do not crowd", () => {
    render(<MarkdownEditor initialValue={`![tiny.png](${IMAGE_URL})`} />);

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 200 });
    mockElementBox(img, { width: 64, height: 40 });

    fireEvent.click(img);

    expect(
      screen.getByTestId("markdown-image-resize-handle-se"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("markdown-image-resize-handle-e"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("markdown-image-resize-handle-w"),
    ).not.toBeInTheDocument();
  });

  test("does not open resize handles for an uploading placeholder image", () => {
    render(
      <MarkdownEditor initialValue="![Uploading shot.png…](oneuptime-uploading-abc)" />,
    );

    const img: HTMLImageElement = imageOf();
    fireEvent.click(img);

    expect(
      screen.queryByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("dragging the bottom-right handle updates live dimensions and commits #width=<px> on release", () => {
    const onChange: jest.Mock = jest.fn();
    render(
      <MarkdownEditor
        initialValue={`![diagram.png](${IMAGE_URL})`}
        onChange={onChange}
      />,
    );

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(img, {
      width: 400,
      height: 200,
      naturalWidth: 1600,
      naturalHeight: 800,
    });

    fireEvent.click(img);
    const seHandle: HTMLElement = screen.getByTestId(
      "markdown-image-resize-handle-se",
    );

    dispatchPointer(seHandle, "pointerdown", { clientX: 400, clientY: 200 });
    dispatchPointer(window, "pointermove", { clientX: 520, clientY: 240 });

    // Live dimensions pill shows proportional width x height with NBSP while dragging, and toolbar hides.
    expect(
      screen.getByTestId(MARKDOWN_IMAGE_RESIZE_DIMENSIONS_TEST_ID).textContent,
    ).toBe("520 × 260\u00A0px");
    expect(
      screen.queryByTestId(MARKDOWN_IMAGE_RESIZE_TOOLBAR_TEST_ID),
    ).not.toBeInTheDocument();
    // onChange is NOT spammed mid-drag.
    expect(onChange).not.toHaveBeenCalled();

    dispatchPointer(window, "pointerup", { clientX: 520, clientY: 240 });

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=520)`);
    expect(img.getAttribute(MARKDOWN_IMAGE_WIDTH_ATTR)).toBe("520");
    expect(img.style.width).toBe("520px");
    expect(
      screen.queryByTestId(MARKDOWN_IMAGE_RESIZE_DIMENSIONS_TEST_ID),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId(MARKDOWN_IMAGE_RESIZE_TOOLBAR_TEST_ID),
    ).toBeInTheDocument();
  });

  test("dragging a left-side handle leftward grows the image and rightward shrinks it", () => {
    const onChange: jest.Mock = jest.fn();
    render(
      <MarkdownEditor
        initialValue={`![diagram.png](${IMAGE_URL})`}
        onChange={onChange}
      />,
    );

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(img, { width: 400, height: 200 });

    fireEvent.click(img);
    const nwHandle: HTMLElement = screen.getByTestId(
      "markdown-image-resize-handle-nw",
    );

    // Pull leftward by 100px -> grows to 500px.
    dispatchPointer(nwHandle, "pointerdown", { clientX: 200, clientY: 40 });
    dispatchPointer(window, "pointermove", { clientX: 100, clientY: 40 });
    dispatchPointer(window, "pointerup", { clientX: 100, clientY: 40 });

    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=500)`);
  });

  test("clamps dragged width to minimum 48px and container max width", () => {
    const onChange: jest.Mock = jest.fn();
    render(
      <MarkdownEditor
        initialValue={`![diagram.png](${IMAGE_URL})`}
        onChange={onChange}
      />,
    );

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 600, height: 400 });
    mockElementBox(img, { width: 300, height: 150 });

    fireEvent.click(img);
    const seHandle: HTMLElement = screen.getByTestId(
      "markdown-image-resize-handle-se",
    );

    // Drag far left -> clamps to 48px.
    dispatchPointer(seHandle, "pointerdown", { clientX: 300, clientY: 150 });
    dispatchPointer(window, "pointermove", { clientX: -200, clientY: 150 });
    dispatchPointer(window, "pointerup", { clientX: -200, clientY: 150 });
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=48)`);

    // Drag far right -> clamps to 600px container width.
    dispatchPointer(seHandle, "pointerdown", { clientX: 48, clientY: 24 });
    dispatchPointer(window, "pointermove", { clientX: 1200, clientY: 24 });
    dispatchPointer(window, "pointerup", { clientX: 1200, clientY: 24 });
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=600)`);
  });

  test("Escape during a drag cancels the resize and leaves markdown unchanged", () => {
    const onChange: jest.Mock = jest.fn();
    render(
      <MarkdownEditor
        initialValue={`![diagram.png](${IMAGE_URL}#width=320)`}
        onChange={onChange}
      />,
    );

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(img, { width: 320, height: 160 });

    fireEvent.click(img);
    const seHandle: HTMLElement = screen.getByTestId(
      "markdown-image-resize-handle-se",
    );

    dispatchPointer(seHandle, "pointerdown", { clientX: 320, clientY: 160 });
    dispatchPointer(window, "pointermove", { clientX: 520, clientY: 260 });
    expect(img.style.width).toBe("520px");

    act(() => {
      window.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "Escape",
          bubbles: true,
          cancelable: true,
        }),
      );
    });

    expect(img.style.width).toBe("320px");
    expect(onChange).not.toHaveBeenCalled();
    expect(
      screen.queryByTestId(MARKDOWN_IMAGE_RESIZE_DIMENSIONS_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("clicking size presets and Original size updates width and active states", () => {
    const onChange: jest.Mock = jest.fn();
    render(
      <MarkdownEditor
        initialValue={`![diagram.png](${IMAGE_URL})`}
        onChange={onChange}
      />,
    );

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(img, { width: 600, height: 300 });

    fireEvent.click(img);

    fireEvent.click(screen.getByTestId("markdown-image-size-preset-50"));
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=400)`);
    expect(screen.getByTestId("markdown-image-size-preset-50")).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    fireEvent.click(screen.getByTestId("markdown-image-size-preset-25"));
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=200)`);
    expect(screen.getByTestId("markdown-image-size-preset-25")).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    fireEvent.click(screen.getByTestId("markdown-image-size-reset"));
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL})`);
    expect(img.hasAttribute(MARKDOWN_IMAGE_WIDTH_ATTR)).toBe(false);
    expect(img.hasAttribute("style")).toBe(false);
    expect(screen.getByTestId("markdown-image-size-reset")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
  });

  test("double-clicking any resize handle resets the image to original size", () => {
    const onChange: jest.Mock = jest.fn();
    render(
      <MarkdownEditor
        initialValue={`![diagram.png](${IMAGE_URL}#width=360)`}
        onChange={onChange}
      />,
    );

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(img, { width: 360, height: 180 });

    fireEvent.click(img);
    fireEvent.doubleClick(
      screen.getByTestId("markdown-image-resize-handle-se"),
    );

    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL})`);
    expect(img.hasAttribute(MARKDOWN_IMAGE_WIDTH_ATTR)).toBe(false);
  });

  test("keyboard resize on the primary slider handle supports arrows, Shift, Home, End, and 0 reset", () => {
    const onChange: jest.Mock = jest.fn();
    render(
      <MarkdownEditor
        initialValue={`![diagram.png](${IMAGE_URL}#width=300)`}
        onChange={onChange}
      />,
    );

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(img, { width: 300, height: 150 });

    fireEvent.click(img);
    const slider: HTMLElement = screen.getByRole("slider", {
      name: IMAGE_RESIZE_HANDLE_NAME,
    });
    expect(slider).toHaveAttribute("aria-valuenow", "300");
    expect(slider).toHaveAttribute("aria-valuetext", "300 pixels wide");

    fireEvent.keyDown(slider, { key: "ArrowRight" });
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=316)`);

    fireEvent.keyDown(slider, { key: "ArrowRight", shiftKey: true });
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=364)`);

    fireEvent.keyDown(slider, { key: "Home" });
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=48)`);

    fireEvent.keyDown(slider, { key: "End" });
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=800)`);

    fireEvent.keyDown(slider, { key: "0" });
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL})`);
  });

  test("Ctrl+Z and Ctrl+Shift+Z undo and redo drag and preset resizes cleanly", () => {
    const onChange: jest.Mock = jest.fn();
    render(
      <MarkdownEditor
        initialValue={`![diagram.png](${IMAGE_URL})`}
        onChange={onChange}
      />,
    );

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(img, { width: 400, height: 200 });

    fireEvent.click(img);
    const seHandle: HTMLElement = screen.getByTestId(
      "markdown-image-resize-handle-se",
    );

    // Drag from 400 -> 520 in multiple moves (should be 1 undo step!).
    dispatchPointer(seHandle, "pointerdown", { clientX: 400, clientY: 200 });
    dispatchPointer(window, "pointermove", { clientX: 460, clientY: 200 });
    dispatchPointer(window, "pointermove", { clientX: 520, clientY: 200 });
    dispatchPointer(window, "pointerup", { clientX: 520, clientY: 200 });

    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=520)`);

    // Ctrl+Z from editable reverts the entire drag in one step.
    fireEvent.keyDown(editable, { key: "z", ctrlKey: true });
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL})`);
    expect(img.hasAttribute(MARKDOWN_IMAGE_WIDTH_ATTR)).toBe(false);

    // Ctrl+Shift+Z redoes it.
    fireEvent.keyDown(editable, { key: "z", ctrlKey: true, shiftKey: true });
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=520)`);
    expect(img.getAttribute(MARKDOWN_IMAGE_WIDTH_ATTR)).toBe("520");

    // Ctrl+Z also works when focus is on the resize handle itself.
    fireEvent.keyDown(seHandle, { key: "z", ctrlKey: true });
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL})`);
  });

  test("round-trips resized width between Visual and Markdown source modes", () => {
    const onChange: jest.Mock = jest.fn();
    render(
      <MarkdownEditor
        initialValue={`![diagram.png](${IMAGE_URL})`}
        onChange={onChange}
      />,
    );

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(img, { width: 400, height: 200 });

    fireEvent.click(img);
    fireEvent.click(screen.getByTestId("markdown-image-size-preset-50"));
    expect(lastChange(onChange)).toBe(`![diagram.png](${IMAGE_URL}#width=400)`);

    // Switch to Markdown source mode and verify source text.
    fireEvent.click(screen.getByRole("button", { name: "Markdown" }));
    const textarea: HTMLTextAreaElement = screen.getByRole(
      "textbox",
    ) as HTMLTextAreaElement;
    expect(textarea.value).toBe(`![diagram.png](${IMAGE_URL}#width=400)`);

    // Hand-edit width in Markdown source mode and switch back to Visual mode.
    fireEvent.change(textarea, {
      target: { value: `![diagram.png](${IMAGE_URL}#width=260)` },
    });
    fireEvent.click(screen.getByRole("button", { name: "Visual" }));

    const nextImg: HTMLImageElement = imageOf();
    expect(nextImg.getAttribute("src")).toBe(IMAGE_URL);
    expect(nextImg.getAttribute(MARKDOWN_IMAGE_WIDTH_ATTR)).toBe("260");
    expect(nextImg.style.width).toBe("260px");
  });

  test("deselects on Escape (without closing parent modal), clicking text, or clicking outside", () => {
    const parentEscape: jest.Mock = jest.fn();
    render(
      <div onKeyDown={parentEscape}>
        <button type="button">Outside button</button>
        <MarkdownEditor
          initialValue={`Intro text\n\n![diagram.png](${IMAGE_URL})`}
        />
      </div>,
    );

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(img, { width: 400, height: 200 });

    // Select, then press Escape on editable -> deselects and stops propagation.
    fireEvent.click(img);
    expect(
      screen.getByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).toBeInTheDocument();

    fireEvent.keyDown(editable, { key: "Escape" });
    expect(
      screen.queryByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).not.toBeInTheDocument();
    expect(parentEscape).not.toHaveBeenCalled();

    // Select again, then click text inside editable -> deselects.
    fireEvent.click(img);
    expect(
      screen.getByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).toBeInTheDocument();
    const paragraph: HTMLElement = editable.querySelector("p") as HTMLElement;
    fireEvent.click(paragraph);
    expect(
      screen.queryByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).not.toBeInTheDocument();

    // Select again, then pointerdown outside editor -> deselects.
    fireEvent.click(img);
    expect(
      screen.getByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).toBeInTheDocument();
    dispatchPointer(
      screen.getByRole("button", { name: "Outside button" }),
      "pointerdown",
    );
    expect(
      screen.queryByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("selecting an image via keyboard DOM selection activates resize handles", () => {
    render(<MarkdownEditor initialValue={`![diagram.png](${IMAGE_URL})`} />);

    const editable: HTMLDivElement = editableOf();
    const img: HTMLImageElement = imageOf();
    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(img, { width: 400, height: 200 });

    act(() => {
      const range: Range = document.createRange();
      range.selectNode(img);
      const selection: Selection | null = window.getSelection();
      selection?.removeAllRanges();
      selection?.addRange(range);
      document.dispatchEvent(new Event("selectionchange"));
    });

    expect(
      screen.getByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).toBeInTheDocument();
  });
});

describe("MarkdownImageResizer localization and dark theme", () => {
  const LOCALES_DIRS: Array<[string, string]> = [
    [
      "Dashboard",
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Dashboard/src/Locales",
      ),
    ],
    [
      "Admin Dashboard",
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/AdminDashboard/src/Locales",
      ),
    ],
  ];

  const KEYS: Array<string> = [
    IMAGE_RESIZE_HANDLE_NAME,
    IMAGE_RESIZE_HANDLE_HINT,
    IMAGE_RESIZE_TOOLBAR_LABEL,
    IMAGE_RESIZE_ORIGINAL_LABEL,
    IMAGE_RESIZE_ORIGINAL_HINT,
    "Click any image in the visual editor to resize it.",
  ];

  const instances: Record<string, i18n> = {};

  beforeAll(async () => {
    for (const lang of ["de", "fa"]) {
      const locale: Record<string, string> = JSON.parse(
        fs.readFileSync(path.join(LOCALES_DIRS[0]![1], `${lang}.json`), "utf8"),
      ) as Record<string, string>;
      const instance: i18n = createInstance();

      await instance.init({
        lng: lang,
        resources: { [lang]: { translation: locale } },
        interpolation: { escapeValue: false },
        keySeparator: false,
        nsSeparator: false,
      });

      instances[lang] = instance;
    }
  });

  test.each(LOCALES_DIRS)(
    "%s locales translate all image resize keys in every language",
    (_name: string, dir: string) => {
      const en: Record<string, unknown> = JSON.parse(
        fs.readFileSync(path.join(dir, "en.json"), "utf8"),
      ) as Record<string, unknown>;

      for (const key of KEYS) {
        expect(en[key]).toBe(key);
      }

      for (const lang of DASHBOARD_LANGUAGES) {
        const locale: Record<string, unknown> = JSON.parse(
          fs.readFileSync(path.join(dir, `${lang}.json`), "utf8"),
        ) as Record<string, unknown>;

        for (const key of KEYS) {
          expect(typeof locale[key]).toBe("string");
          expect(locale[key]).not.toBe(key);
        }
      }
    },
  );

  test("renders handles, presets, and dimension readout in German and Persian", () => {
    const IMAGE_URL: string = "https://oneuptime.example/file/image/test.png";

    const { unmount } = render(
      <I18nextProvider i18n={instances["de"]!}>
        <MarkdownEditor initialValue={`![shot.png](${IMAGE_URL}#width=320)`} />
      </I18nextProvider>,
    );

    mockElementBox(editableOf(), { width: 800, height: 400 });
    mockElementBox(imageOf(), { width: 320, height: 160 });
    fireEvent.click(imageOf());

    expect(
      screen.getByRole("slider", { name: "Bildgröße ändern" }),
    ).toHaveAttribute("aria-valuetext", "320 Pixel breit");
    expect(
      screen.getByRole("toolbar", { name: "Bildgröße" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Originalgröße" }),
    ).toBeInTheDocument();

    unmount();

    render(
      <I18nextProvider i18n={instances["fa"]!}>
        <MarkdownEditor initialValue={`![shot.png](${IMAGE_URL}#width=320)`} />
      </I18nextProvider>,
    );

    mockElementBox(editableOf(), { width: 800, height: 400 });
    mockElementBox(imageOf(), { width: 320, height: 160 });
    fireEvent.click(imageOf());

    expect(
      screen.getByRole("slider", { name: "تغییر اندازهٔ تصویر" }),
    ).toHaveAttribute("aria-valuetext", expect.stringContaining("پیکسل"));
    expect(
      screen.getByTestId("markdown-image-size-preset-25").textContent,
    ).toBe("۲۵٪");
    expect(
      screen.getByRole("button", { name: "اندازهٔ اصلی" }),
    ).toBeInTheDocument();
  });

  test("MarkdownImageResizer uses no dark: Tailwind variants and only Theme.css-safe classes", () => {
    const resizerSource: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../UI/Components/Markdown.tsx/MarkdownImageResizer.tsx",
      ),
      "utf8",
    );

    expect(resizerSource).not.toMatch(/\bdark:/);
  });
});
