import { describe, expect, test } from "@jest/globals";
import {
  IMAGE_RESIZE_KEY_LARGE_STEP_PX,
  IMAGE_RESIZE_KEY_STEP_PX,
  ImageResizeHandleDirection,
  computeKeyboardResizedWidth,
  computeLiveHeight,
  computePointerResizedWidth,
  computePresetWidth,
  getActiveSizePreset,
  getHandleCursorClass,
  getHandleCursorStyle,
  getHandleHorizontalSign,
  getSingleSelectedImage,
  isUploadingImagePlaceholder,
} from "../../../UI/Components/Markdown.tsx/MarkdownImageResizeMath";
import { MIN_INTERACTIVE_IMAGE_WIDTH_PX } from "../../../Utils/Markdown/MarkdownImageSize";

describe("MarkdownImageResizeMath", () => {
  test("maps handle directions to horizontal sign and cursor classes/styles", () => {
    const cases: Array<[ImageResizeHandleDirection, -1 | 1, string, string]> = [
      ["nw", -1, "cursor-nwse-resize", "nwse-resize"],
      ["se", 1, "cursor-nwse-resize", "nwse-resize"],
      ["ne", 1, "cursor-nesw-resize", "nesw-resize"],
      ["sw", -1, "cursor-nesw-resize", "nesw-resize"],
      ["w", -1, "cursor-ew-resize", "ew-resize"],
      ["e", 1, "cursor-ew-resize", "ew-resize"],
    ];

    for (const [dir, sign, cls, style] of cases) {
      expect(getHandleHorizontalSign(dir)).toBe(sign);
      expect(getHandleCursorClass(dir)).toBe(cls);
      expect(getHandleCursorStyle(dir)).toBe(style);
    }
  });

  describe("computePointerResizedWidth", () => {
    test("grows right-side handles rightward and shrinks leftward", () => {
      for (const dir of [
        "ne",
        "se",
        "e",
      ] as Array<ImageResizeHandleDirection>) {
        expect(
          computePointerResizedWidth({
            startWidth: 300,
            deltaX: 80,
            direction: dir,
            maxWidth: 700,
          }),
        ).toBe(380);
        expect(
          computePointerResizedWidth({
            startWidth: 300,
            deltaX: -60,
            direction: dir,
            maxWidth: 700,
          }),
        ).toBe(240);
      }
    });

    test("grows left-side handles leftward and shrinks rightward", () => {
      for (const dir of [
        "nw",
        "sw",
        "w",
      ] as Array<ImageResizeHandleDirection>) {
        expect(
          computePointerResizedWidth({
            startWidth: 300,
            deltaX: -80,
            direction: dir,
            maxWidth: 700,
          }),
        ).toBe(380);
        expect(
          computePointerResizedWidth({
            startWidth: 300,
            deltaX: 60,
            direction: dir,
            maxWidth: 700,
          }),
        ).toBe(240);
      }
    });

    test("clamps dragged width to minWidth and maxWidth", () => {
      expect(
        computePointerResizedWidth({
          startWidth: 100,
          deltaX: -500,
          direction: "se",
          maxWidth: 700,
        }),
      ).toBe(MIN_INTERACTIVE_IMAGE_WIDTH_PX);

      expect(
        computePointerResizedWidth({
          startWidth: 500,
          deltaX: 500,
          direction: "se",
          maxWidth: 700,
        }),
      ).toBe(700);
    });
  });

  describe("computePresetWidth and getActiveSizePreset", () => {
    test("computes rounded preset widths relative to container width", () => {
      expect(computePresetWidth({ containerWidth: 800, fraction: 0.25 })).toBe(
        200,
      );
      expect(computePresetWidth({ containerWidth: 800, fraction: 0.5 })).toBe(
        400,
      );
      expect(computePresetWidth({ containerWidth: 800, fraction: 0.75 })).toBe(
        600,
      );
      expect(computePresetWidth({ containerWidth: 800, fraction: 1 })).toBe(
        800,
      );
    });

    test("clamps small container presets to the interactive minimum width", () => {
      expect(computePresetWidth({ containerWidth: 100, fraction: 0.25 })).toBe(
        MIN_INTERACTIVE_IMAGE_WIDTH_PX,
      );
    });

    test("identifies the active preset within tolerance or original/custom", () => {
      expect(
        getActiveSizePreset({ explicitWidth: null, containerWidth: 800 }),
      ).toBe("original");
      expect(
        getActiveSizePreset({ explicitWidth: 400, containerWidth: 800 }),
      ).toBe(0.5);
      // Within 2px rounding tolerance:
      expect(
        getActiveSizePreset({ explicitWidth: 401, containerWidth: 800 }),
      ).toBe(0.5);
      // Custom width outside preset tolerance:
      expect(
        getActiveSizePreset({ explicitWidth: 333, containerWidth: 800 }),
      ).toBeNull();
      expect(
        getActiveSizePreset({ explicitWidth: 400, containerWidth: 0 }),
      ).toBeNull();
    });
  });

  describe("computeKeyboardResizedWidth", () => {
    test("steps width by 16px and 48px with Shift in LTR", () => {
      expect(
        computeKeyboardResizedWidth({
          currentWidth: 300,
          key: "ArrowRight",
          shiftKey: false,
          maxWidth: 600,
        }),
      ).toEqual({ kind: "resize", width: 300 + IMAGE_RESIZE_KEY_STEP_PX });

      expect(
        computeKeyboardResizedWidth({
          currentWidth: 300,
          key: "ArrowRight",
          shiftKey: true,
          maxWidth: 600,
        }),
      ).toEqual({
        kind: "resize",
        width: 300 + IMAGE_RESIZE_KEY_LARGE_STEP_PX,
      });

      expect(
        computeKeyboardResizedWidth({
          currentWidth: 300,
          key: "ArrowLeft",
          shiftKey: false,
          maxWidth: 600,
        }),
      ).toEqual({ kind: "resize", width: 300 - IMAGE_RESIZE_KEY_STEP_PX });

      expect(
        computeKeyboardResizedWidth({
          currentWidth: 300,
          key: "+",
          shiftKey: false,
          maxWidth: 600,
        }),
      ).toEqual({ kind: "resize", width: 316 });

      expect(
        computeKeyboardResizedWidth({
          currentWidth: 300,
          key: "-",
          shiftKey: false,
          maxWidth: 600,
        }),
      ).toEqual({ kind: "resize", width: 284 });
    });

    test("reverses left/right arrows in right-to-left layout", () => {
      expect(
        computeKeyboardResizedWidth({
          currentWidth: 300,
          key: "ArrowLeft",
          shiftKey: false,
          isRightToLeft: true,
          maxWidth: 600,
        }),
      ).toEqual({ kind: "resize", width: 316 });

      expect(
        computeKeyboardResizedWidth({
          currentWidth: 300,
          key: "ArrowRight",
          shiftKey: false,
          isRightToLeft: true,
          maxWidth: 600,
        }),
      ).toEqual({ kind: "resize", width: 284 });
    });

    test("handles Home, End, 0 reset, and ignores unrelated keys", () => {
      expect(
        computeKeyboardResizedWidth({
          currentWidth: 300,
          key: "Home",
          shiftKey: false,
          maxWidth: 600,
        }),
      ).toEqual({ kind: "resize", width: MIN_INTERACTIVE_IMAGE_WIDTH_PX });

      expect(
        computeKeyboardResizedWidth({
          currentWidth: 300,
          key: "End",
          shiftKey: false,
          maxWidth: 600,
        }),
      ).toEqual({ kind: "resize", width: 600 });

      expect(
        computeKeyboardResizedWidth({
          currentWidth: 300,
          key: "0",
          shiftKey: false,
          maxWidth: 600,
        }),
      ).toEqual({ kind: "reset" });

      expect(
        computeKeyboardResizedWidth({
          currentWidth: 300,
          key: "a",
          shiftKey: false,
          maxWidth: 600,
        }),
      ).toBeNull();
    });
  });

  describe("computeLiveHeight", () => {
    test("prefers natural aspect ratio and falls back to rendered ratio", () => {
      expect(
        computeLiveHeight({
          width: 400,
          naturalWidth: 1600,
          naturalHeight: 900,
        }),
      ).toBe(225);

      expect(
        computeLiveHeight({
          width: 300,
          naturalWidth: 0,
          naturalHeight: 0,
          fallbackWidth: 600,
          fallbackHeight: 400,
        }),
      ).toBe(200);

      expect(
        computeLiveHeight({
          width: 300,
          naturalWidth: 0,
          naturalHeight: 0,
        }),
      ).toBeNull();
    });
  });

  describe("DOM image helpers", () => {
    test("recognizes uploading placeholders", () => {
      const placeholder: HTMLImageElement = document.createElement("img");
      placeholder.setAttribute("src", "oneuptime-uploading-abc");
      expect(isUploadingImagePlaceholder(placeholder)).toBe(true);

      const realImg: HTMLImageElement = document.createElement("img");
      realImg.setAttribute("src", "https://example.com/a.png");
      expect(isUploadingImagePlaceholder(realImg)).toBe(false);
      expect(isUploadingImagePlaceholder(null)).toBe(false);
    });

    test("detects a single selected image inside editable and ignores others", () => {
      const editable: HTMLDivElement = document.createElement("div");
      const p: HTMLParagraphElement = document.createElement("p");
      const img: HTMLImageElement = document.createElement("img");
      img.setAttribute("src", "https://example.com/a.png");
      p.appendChild(img);
      editable.appendChild(p);
      document.body.appendChild(editable);

      try {
        const range: Range = document.createRange();
        range.selectNode(img);
        const selection: Selection | null = window.getSelection();
        selection?.removeAllRanges();
        selection?.addRange(range);

        expect(getSingleSelectedImage(editable, selection)).toBe(img);

        // Collapsed selection returns null.
        range.collapse(true);
        selection?.removeAllRanges();
        selection?.addRange(range);
        expect(getSingleSelectedImage(editable, selection)).toBeNull();

        // Uploading placeholder is not selectable for resizing.
        img.setAttribute("src", "oneuptime-uploading-123");
        range.selectNode(img);
        selection?.removeAllRanges();
        selection?.addRange(range);
        expect(getSingleSelectedImage(editable, selection)).toBeNull();
      } finally {
        window.getSelection()?.removeAllRanges();
        editable.remove();
      }
    });
  });
});
