import {
  MAX_MARKDOWN_IMAGE_WIDTH_PX,
  MIN_INTERACTIVE_IMAGE_WIDTH_PX,
  clampMarkdownImageWidth,
} from "../../../Utils/Markdown/MarkdownImageSize";
import {
  MARKDOWN_UPLOADING_URL_PREFIX,
  MARKDOWN_VIDEO_ATTR,
  MARKDOWN_VIDEO_SRC_ATTR,
  MARKDOWN_VIDEO_UPLOADING_ATTR,
} from "../../../Utils/Markdown/MarkdownVideo";

/*
 * Pure geometry and interaction math for resizing images in the visual
 * Markdown editor (#11802). Kept free of React so every calculation — drag
 * deltas, aspect-ratio height preview, size presets, keyboard steps, and
 * single-image DOM selection detection — is covered directly by unit tests.
 */

export type ImageResizeHandleDirection = "nw" | "ne" | "sw" | "se" | "w" | "e";

export const IMAGE_SIZE_PRESETS: ReadonlyArray<number> = [0.25, 0.5, 0.75, 1];

export const IMAGE_RESIZE_KEY_STEP_PX: number = 16;
export const IMAGE_RESIZE_KEY_LARGE_STEP_PX: number = 48;

// Matching tolerance so a rounded preset width highlights its active button.
const PRESET_MATCH_TOLERANCE_PX: number = 2;

// Minimum rendered dimensions before the left/right side handles also show.
export const SIDE_HANDLES_MIN_WIDTH_PX: number = 88;
export const SIDE_HANDLES_MIN_HEIGHT_PX: number = 56;

// Horizontal drag direction: right-side handles grow rightward (+1), left-side handles grow leftward (-1).
export const getHandleHorizontalSign: (
  direction: ImageResizeHandleDirection,
) => -1 | 1 = (direction: ImageResizeHandleDirection): -1 | 1 => {
  if (direction === "nw" || direction === "sw" || direction === "w") {
    return -1;
  }

  return 1;
};

export const getHandleCursorClass: (
  direction: ImageResizeHandleDirection,
) => string = (direction: ImageResizeHandleDirection): string => {
  if (direction === "nw" || direction === "se") {
    return "cursor-nwse-resize";
  }

  if (direction === "ne" || direction === "sw") {
    return "cursor-nesw-resize";
  }

  return "cursor-ew-resize";
};

export const getHandleCursorStyle: (
  direction: ImageResizeHandleDirection,
) => string = (direction: ImageResizeHandleDirection): string => {
  if (direction === "nw" || direction === "se") {
    return "nwse-resize";
  }

  if (direction === "ne" || direction === "sw") {
    return "nesw-resize";
  }

  return "ew-resize";
};

export const computePointerResizedWidth: (data: {
  startWidth: number;
  deltaX: number;
  direction: ImageResizeHandleDirection;
  minWidth?: number | undefined;
  maxWidth: number;
}) => number = (data: {
  startWidth: number;
  deltaX: number;
  direction: ImageResizeHandleDirection;
  minWidth?: number | undefined;
  maxWidth: number;
}): number => {
  const minWidth: number = data.minWidth ?? MIN_INTERACTIVE_IMAGE_WIDTH_PX;
  const maxWidth: number = Math.max(
    minWidth,
    Math.min(MAX_MARKDOWN_IMAGE_WIDTH_PX, Math.round(data.maxWidth)),
  );
  const rawWidth: number =
    data.startWidth + data.deltaX * getHandleHorizontalSign(data.direction);

  return clampMarkdownImageWidth(rawWidth, { min: minWidth, max: maxWidth });
};

export const computePresetWidth: (data: {
  containerWidth: number;
  fraction: number;
  minWidth?: number | undefined;
}) => number = (data: {
  containerWidth: number;
  fraction: number;
  minWidth?: number | undefined;
}): number => {
  const minWidth: number = data.minWidth ?? MIN_INTERACTIVE_IMAGE_WIDTH_PX;
  const maxWidth: number = Math.max(
    minWidth,
    Math.min(MAX_MARKDOWN_IMAGE_WIDTH_PX, Math.floor(data.containerWidth)),
  );

  return clampMarkdownImageWidth(maxWidth * data.fraction, {
    min: minWidth,
    max: maxWidth,
  });
};

export type ActiveImageSizePreset = number | "original" | null;

export const getActiveSizePreset: (data: {
  explicitWidth: number | null;
  containerWidth: number;
  minWidth?: number | undefined;
}) => ActiveImageSizePreset = (data: {
  explicitWidth: number | null;
  containerWidth: number;
  minWidth?: number | undefined;
}): ActiveImageSizePreset => {
  if (data.explicitWidth === null) {
    return "original";
  }

  if (!Number.isFinite(data.containerWidth) || data.containerWidth <= 0) {
    return null;
  }

  for (const fraction of IMAGE_SIZE_PRESETS) {
    const presetWidth: number = computePresetWidth({
      containerWidth: data.containerWidth,
      fraction: fraction,
      minWidth: data.minWidth,
    });

    if (
      Math.abs(data.explicitWidth - presetWidth) <= PRESET_MATCH_TOLERANCE_PX
    ) {
      return fraction;
    }
  }

  return null;
};

export type KeyboardImageResizeResult =
  | { kind: "resize"; width: number }
  | { kind: "reset" }
  | null;

export const computeKeyboardResizedWidth: (data: {
  currentWidth: number;
  key: string;
  shiftKey: boolean;
  isRightToLeft?: boolean | undefined;
  minWidth?: number | undefined;
  maxWidth: number;
}) => KeyboardImageResizeResult = (data: {
  currentWidth: number;
  key: string;
  shiftKey: boolean;
  isRightToLeft?: boolean | undefined;
  minWidth?: number | undefined;
  maxWidth: number;
}): KeyboardImageResizeResult => {
  const minWidth: number = data.minWidth ?? MIN_INTERACTIVE_IMAGE_WIDTH_PX;
  const maxWidth: number = Math.max(
    minWidth,
    Math.min(MAX_MARKDOWN_IMAGE_WIDTH_PX, Math.round(data.maxWidth)),
  );
  const step: number = data.shiftKey
    ? IMAGE_RESIZE_KEY_LARGE_STEP_PX
    : IMAGE_RESIZE_KEY_STEP_PX;
  const rtl: boolean = data.isRightToLeft === true;

  if (data.key === "0") {
    return { kind: "reset" };
  }

  if (data.key === "Home") {
    return { kind: "resize", width: minWidth };
  }

  if (data.key === "End") {
    return { kind: "resize", width: maxWidth };
  }

  const isIncrease: boolean =
    data.key === "ArrowUp" ||
    data.key === "+" ||
    data.key === "=" ||
    (rtl ? data.key === "ArrowLeft" : data.key === "ArrowRight");

  if (isIncrease) {
    return {
      kind: "resize",
      width: clampMarkdownImageWidth(data.currentWidth + step, {
        min: minWidth,
        max: maxWidth,
      }),
    };
  }

  const isDecrease: boolean =
    data.key === "ArrowDown" ||
    data.key === "-" ||
    (rtl ? data.key === "ArrowRight" : data.key === "ArrowLeft");

  if (isDecrease) {
    return {
      kind: "resize",
      width: clampMarkdownImageWidth(data.currentWidth - step, {
        min: minWidth,
        max: maxWidth,
      }),
    };
  }

  return null;
};

/**
 * Estimates the rendered height for a candidate width using natural aspect
 * ratio (falling back to the pre-drag rendered aspect ratio).
 */
export const computeLiveHeight: (data: {
  width: number;
  naturalWidth: number;
  naturalHeight: number;
  fallbackWidth?: number | undefined;
  fallbackHeight?: number | undefined;
}) => number | null = (data: {
  width: number;
  naturalWidth: number;
  naturalHeight: number;
  fallbackWidth?: number | undefined;
  fallbackHeight?: number | undefined;
}): number | null => {
  if (data.naturalWidth > 0 && data.naturalHeight > 0) {
    return Math.max(
      1,
      Math.round((data.width * data.naturalHeight) / data.naturalWidth),
    );
  }

  if (
    data.fallbackWidth &&
    data.fallbackWidth > 0 &&
    data.fallbackHeight &&
    data.fallbackHeight > 0
  ) {
    return Math.max(
      1,
      Math.round((data.width * data.fallbackHeight) / data.fallbackWidth),
    );
  }

  return null;
};

// Placeholder images or videos waiting on an upload cannot be resized until replaced.
export const isUploadingImagePlaceholder: (
  element: HTMLElement | null | undefined,
) => boolean = (element: HTMLElement | null | undefined): boolean => {
  if (!element) {
    return false;
  }

  if (element.getAttribute(MARKDOWN_VIDEO_UPLOADING_ATTR) === "true") {
    return true;
  }

  const src: string =
    element.getAttribute("src") ||
    element.getAttribute(MARKDOWN_VIDEO_SRC_ATTR) ||
    "";

  return src.startsWith(MARKDOWN_UPLOADING_URL_PREFIX);
};

export const isResizableVideoElement: (
  element: Element | null | undefined,
) => element is HTMLElement = (
  element: Element | null | undefined,
): element is HTMLElement => {
  if (!element || element.getAttribute(MARKDOWN_VIDEO_ATTR) !== "true") {
    return false;
  }

  return !isUploadingImagePlaceholder(element as HTMLElement);
};

/**
 * Returns the single resizable `<img>` or video card covered by `selection`
 * inside `editable` (for example, when a keyboard user selects media with
 * Shift+Arrow), or null otherwise.
 */
export const getSingleSelectedMedia: (
  editable: HTMLElement,
  selection: Selection | null,
) => HTMLElement | null = (
  editable: HTMLElement,
  selection: Selection | null,
): HTMLElement | null => {
  if (!selection || selection.rangeCount === 0 || selection.isCollapsed) {
    return null;
  }

  const range: Range = selection.getRangeAt(0);

  if (
    !editable.contains(range.startContainer) ||
    !editable.contains(range.endContainer)
  ) {
    return null;
  }

  if (
    range.startContainer === range.endContainer &&
    range.startContainer.nodeType === Node.ELEMENT_NODE &&
    range.endOffset - range.startOffset === 1
  ) {
    const candidate: ChildNode | undefined =
      range.startContainer.childNodes[range.startOffset];

    if (candidate && candidate.nodeType === Node.ELEMENT_NODE) {
      const element: Element = candidate as Element;

      if (element.tagName.toLowerCase() === "img") {
        const img: HTMLImageElement = element as HTMLImageElement;

        return isUploadingImagePlaceholder(img) ? null : img;
      }

      if (isResizableVideoElement(element)) {
        return element;
      }
    }
  }

  return null;
};

/**
 * Returns the single resizable `<img>` covered by `selection` inside
 * `editable` (for example, when a keyboard user selects an image with
 * Shift+Arrow), or null otherwise.
 */
export const getSingleSelectedImage: (
  editable: HTMLElement,
  selection: Selection | null,
) => HTMLImageElement | null = (
  editable: HTMLElement,
  selection: Selection | null,
): HTMLImageElement | null => {
  const media: HTMLElement | null = getSingleSelectedMedia(editable, selection);

  if (media && media.tagName.toLowerCase() === "img") {
    return media as HTMLImageElement;
  }

  return null;
};
