import Icon from "../Icon/Icon";
import LayeredPopover from "../Tooltip/LayeredPopover";
import IconProp from "../../../Types/Icon/IconProp";
import {
  MARKDOWN_IMAGE_WIDTH_ATTR,
  MIN_INTERACTIVE_IMAGE_WIDTH_PX,
  parseMarkdownImageWidth,
} from "../../../Utils/Markdown/MarkdownImageSize";
import { MARKDOWN_VIDEO_ATTR } from "../../../Utils/Markdown/MarkdownVideo";
import { formatReaderFigure } from "../../../Types/DateLanguage";
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import {
  ActiveImageSizePreset,
  IMAGE_SIZE_PRESETS,
  ImageResizeHandleDirection,
  KeyboardImageResizeResult,
  SIDE_HANDLES_MIN_HEIGHT_PX,
  SIDE_HANDLES_MIN_WIDTH_PX,
  computeKeyboardResizedWidth,
  computeLiveHeight,
  computePointerResizedWidth,
  computePresetWidth,
  getActiveSizePreset,
  getHandleCursorClass,
  getHandleCursorStyle,
} from "./MarkdownImageResizeMath";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";

/*
 * Interactive drag handles and a quick-size bar drawn over a selected image
 * in the visual Markdown editor (#11802).
 *
 * Rendered outside the contentEditable DOM so the editor's markup stays pure
 * HTML (`<img ...>`) with no injected chrome, no selection corruption, and
 * clean single-step undo/redo via MarkdownEditorHistory.
 */

export const IMAGE_RESIZE_HANDLE_NAME: string = translationKey("Resize image");
export const VIDEO_RESIZE_HANDLE_NAME: string = translationKey("Resize video");
export const IMAGE_RESIZE_HANDLE_HINT: string = translationKey(
  "Drag to resize. Double-click to reset.",
);
export const IMAGE_RESIZE_TOOLBAR_LABEL: string = translationKey("Image size");
export const VIDEO_RESIZE_TOOLBAR_LABEL: string = translationKey("Video size");
export const IMAGE_RESIZE_ORIGINAL_LABEL: string =
  translationKey("Original size");
export const IMAGE_RESIZE_ORIGINAL_HINT: string = translationKey(
  "Reset to original size",
);
export const IMAGE_REMOVE_LABEL: string = translationKey("Remove image");
export const VIDEO_REMOVE_LABEL: string = translationKey("Remove video");
export const IMAGE_RESIZE_WIDTH_TEMPLATE: PluralTemplate = {
  one: "{{count}} pixel wide",
  other: "{{count}} pixels wide",
};

export const MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID: string =
  "markdown-image-resizer-overlay";
export const MARKDOWN_IMAGE_RESIZE_TOOLBAR_TEST_ID: string =
  "markdown-image-resize-toolbar";
export const MARKDOWN_IMAGE_RESIZE_DIMENSIONS_TEST_ID: string =
  "markdown-image-resize-dimensions";

// Minimum pointer travel before a press becomes a drag rather than a click.
const DRAG_THRESHOLD_PX: number = 2;
// Two taps on a handle within this window and distance reset to original size.
const DOUBLE_TAP_MS: number = 500;
const DOUBLE_TAP_DISTANCE_PX: number = 8;
// Fallback max width when the editor container has not been laid out (e.g. jsdom).
const DEFAULT_CONTAINER_WIDTH_PX: number = 640;

interface MeasuredRect {
  top: number;
  left: number;
  width: number;
  height: number;
}

interface HandleDescriptor {
  direction: ImageResizeHandleDirection;
  kind: "corner" | "side";
  style: React.CSSProperties;
}

const CORNER_HANDLES: ReadonlyArray<HandleDescriptor> = [
  {
    direction: "nw",
    kind: "corner",
    style: { top: "0px", left: "0px", transform: "translate(-50%, -50%)" },
  },
  {
    direction: "ne",
    kind: "corner",
    style: { top: "0px", left: "100%", transform: "translate(-50%, -50%)" },
  },
  {
    direction: "sw",
    kind: "corner",
    style: { top: "100%", left: "0px", transform: "translate(-50%, -50%)" },
  },
  {
    direction: "se",
    kind: "corner",
    style: { top: "100%", left: "100%", transform: "translate(-50%, -50%)" },
  },
];

const SIDE_HANDLES: ReadonlyArray<HandleDescriptor> = [
  {
    direction: "w",
    kind: "side",
    style: { top: "50%", left: "0px", transform: "translate(-50%, -50%)" },
  },
  {
    direction: "e",
    kind: "side",
    style: { top: "50%", left: "100%", transform: "translate(-50%, -50%)" },
  },
];

// Keeps focus inside the editor/resizer when pressing preset buttons.
const keepFocusOnMouseDown: (event: React.MouseEvent<HTMLElement>) => void = (
  event: React.MouseEvent<HTMLElement>,
): void => {
  event.preventDefault();
};

const getInnerContentWidth: (element: HTMLElement | null) => number = (
  element: HTMLElement | null,
): number => {
  if (!element) {
    return DEFAULT_CONTAINER_WIDTH_PX;
  }

  const clientWidth: number = element.clientWidth;

  if (clientWidth <= 0) {
    return DEFAULT_CONTAINER_WIDTH_PX;
  }

  if (typeof window === "undefined" || !window.getComputedStyle) {
    return clientWidth;
  }

  const computed: CSSStyleDeclaration = window.getComputedStyle(element);
  const paddingStart: number = parseFloat(computed.paddingLeft || "0") || 0;
  const paddingEnd: number = parseFloat(computed.paddingRight || "0") || 0;
  const inner: number = clientWidth - paddingStart - paddingEnd;

  return inner > 0 ? inner : clientWidth;
};

const isElementRightToLeft: (element: HTMLElement | null) => boolean = (
  element: HTMLElement | null,
): boolean => {
  if (!element || typeof window === "undefined" || !window.getComputedStyle) {
    return false;
  }

  return window.getComputedStyle(element).direction === "rtl";
};

const getNaturalMediaSize: (element: HTMLElement) => {
  naturalWidth: number;
  naturalHeight: number;
} = (
  element: HTMLElement,
): { naturalWidth: number; naturalHeight: number } => {
  if (element instanceof HTMLImageElement) {
    return {
      naturalWidth: element.naturalWidth || 0,
      naturalHeight: element.naturalHeight || 0,
    };
  }

  const video: HTMLVideoElement | null = element.querySelector("video");

  if (video) {
    return {
      naturalWidth: video.videoWidth || 0,
      naturalHeight: video.videoHeight || 0,
    };
  }

  return { naturalWidth: 0, naturalHeight: 0 };
};

export interface MarkdownImageResizerProps {
  image: HTMLElement;
  editableRef: React.RefObject<HTMLDivElement>;
  containerRef: React.RefObject<HTMLDivElement>;
  // Ref populated with the portaled size-preset toolbar element so outside-click logic recognises it.
  toolbarRef: React.MutableRefObject<HTMLDivElement | null>;
  onCommitWidth: (
    image: HTMLElement,
    previousWidth: number | null,
    nextWidth: number | null,
  ) => void;
  onRemove?: ((image: HTMLElement) => void) | undefined;
  onUndo?: (() => boolean) | undefined;
  onRedo?: (() => boolean) | undefined;
  onDeselect: () => void;
}

const MarkdownImageResizer: FunctionComponent<MarkdownImageResizerProps> = (
  props: MarkdownImageResizerProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const frameRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  const [rect, setRect] = useState<MeasuredRect>({
    top: 0,
    left: 0,
    width: 0,
    height: 0,
  });
  const [containerWidth, setContainerWidth] = useState<number>(
    DEFAULT_CONTAINER_WIDTH_PX,
  );
  const [explicitWidth, setExplicitWidth] = useState<number | null>(() => {
    return parseMarkdownImageWidth(
      props.image.getAttribute(MARKDOWN_IMAGE_WIDTH_ATTR),
    );
  });
  const [isDragging, setIsDragging] = useState<boolean>(false);
  const [liveDimensions, setLiveDimensions] = useState<{
    width: number;
    height: number | null;
  } | null>(null);

  // Track last quick tap on a handle for touch/pointer double-tap reset.
  const lastTapRef: React.MutableRefObject<{
    time: number;
    x: number;
    y: number;
    direction: ImageResizeHandleDirection;
  } | null> = useRef(null);

  // Keep latest callbacks in refs so long-lived window listeners never read stale closures.
  const { onCommitWidth, onRemove, onUndo, onRedo, onDeselect } = props;
  const propsRef: React.MutableRefObject<MarkdownImageResizerProps> = useRef({
    ...props,
    onCommitWidth,
    onRemove,
    onUndo,
    onRedo,
    onDeselect,
  });
  propsRef.current = {
    ...props,
    onCommitWidth,
    onRemove,
    onUndo,
    onRedo,
    onDeselect,
  };

  // Cleanup callback for an active drag if the component unmounts mid-drag.
  const activeDragCleanupRef: React.MutableRefObject<(() => void) | null> =
    useRef(null);

  const measure: () => void = useCallback((): void => {
    const { image, editableRef, containerRef, onDeselect } = propsRef.current;
    const editable: HTMLDivElement | null = editableRef.current;
    const container: HTMLDivElement | null = containerRef.current;

    if (
      !editable ||
      !container ||
      !image.isConnected ||
      !editable.contains(image)
    ) {
      onDeselect();
      return;
    }

    const imageRect: DOMRect = image.getBoundingClientRect();
    const containerRect: DOMRect = container.getBoundingClientRect();
    const attrWidth: number | null = parseMarkdownImageWidth(
      image.getAttribute(MARKDOWN_IMAGE_WIDTH_ATTR),
    );
    const { naturalWidth, naturalHeight } = getNaturalMediaSize(image);
    const width: number =
      imageRect.width > 0
        ? imageRect.width
        : image.offsetWidth > 0
          ? image.offsetWidth
          : attrWidth ?? naturalWidth ?? 0;
    const height: number =
      imageRect.height > 0
        ? imageRect.height
        : image.offsetHeight > 0
          ? image.offsetHeight
          : naturalHeight ?? 0;

    setRect({
      top: imageRect.top - containerRect.top,
      left: imageRect.left - containerRect.left,
      width: width,
      height: height,
    });
    setContainerWidth(getInnerContentWidth(editable));
    setExplicitWidth(attrWidth);
  }, []);

  useLayoutEffect(() => {
    measure();
  }, [props.image, measure]);

  useEffect(() => {
    const image: HTMLElement = props.image;
    const video: HTMLVideoElement | null = image.querySelector("video");
    const editable: HTMLDivElement | null = props.editableRef.current;

    const handleLayoutChange: () => void = (): void => {
      measure();
    };

    image.addEventListener("load", handleLayoutChange);
    video?.addEventListener("loadedmetadata", handleLayoutChange);
    window.addEventListener("resize", handleLayoutChange);
    window.addEventListener("scroll", handleLayoutChange, true);

    let observer: ResizeObserver | null = null;

    if (typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(handleLayoutChange);
      observer.observe(image);

      if (editable) {
        observer.observe(editable);
      }
    }

    let mutationObserver: MutationObserver | null = null;

    if (typeof MutationObserver !== "undefined") {
      mutationObserver = new MutationObserver(handleLayoutChange);
      mutationObserver.observe(image, {
        attributes: true,
        attributeFilter: ["style", MARKDOWN_IMAGE_WIDTH_ATTR],
      });
    }

    return () => {
      image.removeEventListener("load", handleLayoutChange);
      video?.removeEventListener("loadedmetadata", handleLayoutChange);
      window.removeEventListener("resize", handleLayoutChange);
      window.removeEventListener("scroll", handleLayoutChange, true);
      observer?.disconnect();
      mutationObserver?.disconnect();
    };
  }, [props.image, props.editableRef, measure]);

  useEffect(() => {
    return () => {
      activeDragCleanupRef.current?.();
      activeDragCleanupRef.current = null;
    };
  }, []);

  const commitWidth: (nextWidth: number | null) => void = useCallback(
    (nextWidth: number | null): void => {
      const { image, onCommitWidth } = propsRef.current;
      const previousWidth: number | null = parseMarkdownImageWidth(
        image.getAttribute(MARKDOWN_IMAGE_WIDTH_ATTR),
      );

      if (previousWidth === nextWidth) {
        return;
      }

      onCommitWidth(image, previousWidth, nextWidth);
      measure();
    },
    [measure],
  );

  const handlePointerDown: (
    event: React.PointerEvent<HTMLButtonElement>,
    direction: ImageResizeHandleDirection,
  ) => void = (
    event: React.PointerEvent<HTMLButtonElement>,
    direction: ImageResizeHandleDirection,
  ): void => {
    // Only primary mouse button, pen, or touch.
    if (event.button !== 0 && event.pointerType === "mouse") {
      return;
    }

    event.preventDefault();
    event.stopPropagation();

    const { image, editableRef, onCommitWidth } = propsRef.current;
    const editable: HTMLDivElement | null = editableRef.current;
    const startX: number = event.clientX;
    const startY: number = event.clientY;
    const previousWidth: number | null = parseMarkdownImageWidth(
      image.getAttribute(MARKDOWN_IMAGE_WIDTH_ATTR),
    );
    const previousInlineWidth: string = image.style.width;
    const imageRect: DOMRect = image.getBoundingClientRect();
    const { naturalWidth, naturalHeight } = getNaturalMediaSize(image);
    const startWidth: number =
      imageRect.width > 0
        ? imageRect.width
        : image.offsetWidth > 0
          ? image.offsetWidth
          : previousWidth ?? (naturalWidth > 0 ? naturalWidth : 320);
    const startHeight: number =
      imageRect.height > 0 ? imageRect.height : image.offsetHeight;
    const maxWidth: number = Math.max(
      MIN_INTERACTIVE_IMAGE_WIDTH_PX,
      getInnerContentWidth(editable),
    );

    let hasDragged: boolean = false;
    let currentWidth: number = Math.round(startWidth);

    const previousBodyCursor: string = document.body.style.cursor;
    const previousUserSelect: string = document.body.style.userSelect;
    const cursorStyle: string = getHandleCursorStyle(direction);

    const restoreVisualState: () => void = (): void => {
      image.style.width = previousInlineWidth;
      setIsDragging(false);
      setLiveDimensions(null);
      measure();
    };

    const finishListeners: () => void = (): void => {
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("pointerup", onPointerUp);
      window.removeEventListener("pointercancel", onPointerCancel);
      window.removeEventListener("keydown", onDragKeyDown, true);
      document.body.style.cursor = previousBodyCursor;
      document.body.style.userSelect = previousUserSelect;
      activeDragCleanupRef.current = null;
    };

    const cancelDrag: () => void = (): void => {
      finishListeners();
      restoreVisualState();
    };

    const onDragKeyDown: (keyEvent: KeyboardEvent) => void = (
      keyEvent: KeyboardEvent,
    ): void => {
      if (keyEvent.key === "Escape") {
        keyEvent.preventDefault();
        keyEvent.stopPropagation();
        cancelDrag();
      }
    };

    const onPointerMove: (moveEvent: PointerEvent) => void = (
      moveEvent: PointerEvent,
    ): void => {
      const deltaX: number = moveEvent.clientX - startX;
      const deltaY: number = moveEvent.clientY - startY;

      if (
        !hasDragged &&
        Math.abs(deltaX) < DRAG_THRESHOLD_PX &&
        Math.abs(deltaY) < DRAG_THRESHOLD_PX
      ) {
        return;
      }

      if (!hasDragged) {
        hasDragged = true;
        setIsDragging(true);
        document.body.style.cursor = cursorStyle;
        document.body.style.userSelect = "none";
      }

      currentWidth = computePointerResizedWidth({
        startWidth: startWidth,
        deltaX: deltaX,
        direction: direction,
        maxWidth: maxWidth,
      });

      image.style.width = `${currentWidth}px`;

      const liveHeight: number | null = computeLiveHeight({
        width: currentWidth,
        naturalWidth: naturalWidth,
        naturalHeight: naturalHeight,
        fallbackWidth: startWidth,
        fallbackHeight: startHeight,
      });

      setLiveDimensions({ width: currentWidth, height: liveHeight });
      measure();
    };

    const onPointerUp: (upEvent: PointerEvent) => void = (
      upEvent: PointerEvent,
    ): void => {
      finishListeners();
      setIsDragging(false);
      setLiveDimensions(null);

      if (!hasDragged) {
        // Check for a double-tap / double-click on the handle to reset size.
        const now: number = Date.now();
        const last: {
          time: number;
          x: number;
          y: number;
          direction: ImageResizeHandleDirection;
        } | null = lastTapRef.current;

        if (
          last &&
          last.direction === direction &&
          now - last.time <= DOUBLE_TAP_MS &&
          Math.abs(upEvent.clientX - last.x) <= DOUBLE_TAP_DISTANCE_PX &&
          Math.abs(upEvent.clientY - last.y) <= DOUBLE_TAP_DISTANCE_PX
        ) {
          lastTapRef.current = null;

          if (previousWidth !== null) {
            onCommitWidth(image, previousWidth, null);
            measure();
          }
        } else {
          lastTapRef.current = {
            time: now,
            x: upEvent.clientX,
            y: upEvent.clientY,
            direction: direction,
          };
        }

        return;
      }

      lastTapRef.current = null;

      // Put the inline style back before committing so history records one clean mutation.
      image.style.width = previousInlineWidth;

      if (currentWidth !== previousWidth) {
        onCommitWidth(image, previousWidth, currentWidth);
      }

      measure();
    };

    const onPointerCancel: () => void = (): void => {
      cancelDrag();
    };

    activeDragCleanupRef.current = cancelDrag;
    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", onPointerUp);
    window.addEventListener("pointercancel", onPointerCancel);
    window.addEventListener("keydown", onDragKeyDown, true);
  };

  const tryHistoryShortcut: (
    event: React.KeyboardEvent<HTMLElement>,
  ) => boolean = (event: React.KeyboardEvent<HTMLElement>): boolean => {
    if (
      !(event.ctrlKey || event.metaKey) ||
      event.altKey ||
      event.nativeEvent.isComposing
    ) {
      return false;
    }

    const key: string = event.key.toLowerCase();

    if (key === "z") {
      const handled: boolean = event.shiftKey
        ? Boolean(propsRef.current.onRedo?.())
        : Boolean(propsRef.current.onUndo?.());

      if (handled) {
        event.preventDefault();
        event.stopPropagation();
        measure();
      }

      return handled;
    }

    if (key === "y" && !event.shiftKey) {
      const handled: boolean = Boolean(propsRef.current.onRedo?.());

      if (handled) {
        event.preventDefault();
        event.stopPropagation();
        measure();
      }

      return handled;
    }

    return false;
  };

  const handleKeyDown: (
    event: React.KeyboardEvent<HTMLButtonElement>,
  ) => void = (event: React.KeyboardEvent<HTMLButtonElement>): void => {
    if (tryHistoryShortcut(event)) {
      return;
    }

    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      propsRef.current.onDeselect();
      propsRef.current.editableRef.current?.focus();
      return;
    }

    if (
      (event.key === "Delete" || event.key === "Backspace") &&
      propsRef.current.onRemove
    ) {
      event.preventDefault();
      event.stopPropagation();
      propsRef.current.onRemove(propsRef.current.image);
      return;
    }

    const { image, editableRef } = propsRef.current;
    const maxWidth: number = Math.max(
      MIN_INTERACTIVE_IMAGE_WIDTH_PX,
      getInnerContentWidth(editableRef.current),
    );
    const { naturalWidth } = getNaturalMediaSize(image);
    const currentWidth: number =
      rect.width > 0
        ? Math.round(rect.width)
        : explicitWidth ?? (naturalWidth > 0 ? naturalWidth : 320);

    const result: KeyboardImageResizeResult = computeKeyboardResizedWidth({
      currentWidth: currentWidth,
      key: event.key,
      shiftKey: event.shiftKey,
      isRightToLeft: isElementRightToLeft(editableRef.current),
      maxWidth: maxWidth,
    });

    if (!result) {
      return;
    }

    event.preventDefault();
    event.stopPropagation();

    if (result.kind === "reset") {
      commitWidth(null);
      return;
    }

    commitWidth(result.width);
  };

  const handleToolbarKeyDown: (
    event: React.KeyboardEvent<HTMLDivElement>,
  ) => void = (event: React.KeyboardEvent<HTMLDivElement>): void => {
    if (tryHistoryShortcut(event)) {
      return;
    }

    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      propsRef.current.onDeselect();
      propsRef.current.editableRef.current?.focus();
    }
  };

  const activePreset: ActiveImageSizePreset = getActiveSizePreset({
    explicitWidth: explicitWidth,
    containerWidth: containerWidth,
  });

  const shownWidthPx: number = Math.max(
    1,
    Math.round(liveDimensions?.width ?? (rect.width || explicitWidth || 0)),
  );
  const isVideo: boolean =
    props.image.getAttribute(MARKDOWN_VIDEO_ATTR) === "true";
  const handleNameKey: string = isVideo
    ? VIDEO_RESIZE_HANDLE_NAME
    : IMAGE_RESIZE_HANDLE_NAME;
  const toolbarLabelKey: string = isVideo
    ? VIDEO_RESIZE_TOOLBAR_LABEL
    : IMAGE_RESIZE_TOOLBAR_LABEL;
  const removeLabelKey: string = isVideo
    ? VIDEO_REMOVE_LABEL
    : IMAGE_REMOVE_LABEL;

  const handleName: string =
    translator.translateText(handleNameKey) || handleNameKey;
  const handleHint: string =
    translator.translateText(IMAGE_RESIZE_HANDLE_HINT) ||
    IMAGE_RESIZE_HANDLE_HINT;
  const toolbarLabel: string =
    translator.translateText(toolbarLabelKey) || toolbarLabelKey;
  const originalLabel: string =
    translator.translateText(IMAGE_RESIZE_ORIGINAL_LABEL) ||
    IMAGE_RESIZE_ORIGINAL_LABEL;
  const originalHint: string =
    translator.translateText(IMAGE_RESIZE_ORIGINAL_HINT) ||
    IMAGE_RESIZE_ORIGINAL_HINT;
  const removeLabel: string =
    translator.translateText(removeLabelKey) || removeLabelKey;
  const widthAnnouncement: string =
    shownWidthPx > 0
      ? translator.translatePlural(IMAGE_RESIZE_WIDTH_TEMPLATE, shownWidthPx, {
          count: translator.formatNumber(shownWidthPx),
        })
      : "";

  const showSideHandles: boolean =
    rect.width >= SIDE_HANDLES_MIN_WIDTH_PX &&
    rect.height >= SIDE_HANDLES_MIN_HEIGHT_PX;
  const handles: ReadonlyArray<HandleDescriptor> = showSideHandles
    ? [...CORNER_HANDLES, ...SIDE_HANDLES]
    : CORNER_HANDLES;

  const liveReadoutText: string | null = liveDimensions
    ? liveDimensions.height !== null
      ? `${translator.formatNumber(liveDimensions.width)} × ${translator.formatNumber(liveDimensions.height)}\u00A0px`
      : `${translator.formatNumber(liveDimensions.width)}\u00A0px`
    : null;

  return (
    <>
      {/*
       * Geometric overlay aligned to the selected <img> in physical pixels
       * (dir="ltr" so getBoundingClientRect() left/top coordinates match
       * identically in both left-to-right and right-to-left pages).
       */}
      <div
        dir="ltr"
        className="pointer-events-none absolute inset-0 z-10"
        data-testid={MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID}
      >
        <div
          ref={frameRef}
          className={`pointer-events-none absolute rounded-md border-2 border-indigo-500 ${
            isDragging ? "ring-2 ring-indigo-500/20" : ""
          }`}
          style={{
            top: `${rect.top}px`,
            left: `${rect.left}px`,
            width: `${rect.width}px`,
            height: `${rect.height}px`,
          }}
        >
          {handles.map((handle: HandleDescriptor): ReactElement => {
            const isPrimaryKeyboardHandle: boolean = handle.direction === "se";
            const cursorClass: string = getHandleCursorClass(handle.direction);

            return (
              <button
                key={handle.direction}
                type="button"
                role={isPrimaryKeyboardHandle ? "slider" : undefined}
                tabIndex={isPrimaryKeyboardHandle ? 0 : -1}
                aria-label={handleName}
                aria-orientation={
                  isPrimaryKeyboardHandle ? "horizontal" : undefined
                }
                aria-valuemin={
                  isPrimaryKeyboardHandle
                    ? MIN_INTERACTIVE_IMAGE_WIDTH_PX
                    : undefined
                }
                aria-valuemax={
                  isPrimaryKeyboardHandle
                    ? Math.max(
                        MIN_INTERACTIVE_IMAGE_WIDTH_PX,
                        Math.round(containerWidth),
                      )
                    : undefined
                }
                aria-valuenow={
                  isPrimaryKeyboardHandle && shownWidthPx > 0
                    ? shownWidthPx
                    : undefined
                }
                aria-valuetext={
                  isPrimaryKeyboardHandle && widthAnnouncement
                    ? widthAnnouncement
                    : undefined
                }
                title={handleHint}
                data-testid={`markdown-image-resize-handle-${handle.direction}`}
                style={handle.style}
                onPointerDown={(
                  event: React.PointerEvent<HTMLButtonElement>,
                ) => {
                  handlePointerDown(event, handle.direction);
                }}
                onDoubleClick={(event: React.MouseEvent<HTMLButtonElement>) => {
                  event.preventDefault();
                  event.stopPropagation();
                  commitWidth(null);
                }}
                onKeyDown={handleKeyDown}
                className={`group/handle pointer-events-auto absolute flex items-center justify-center touch-none select-none focus:outline-none ${cursorClass} ${
                  handle.kind === "corner"
                    ? "h-6 w-6 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11"
                    : "h-10 w-5 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11"
                }`}
              >
                {handle.kind === "corner" ? (
                  <span
                    aria-hidden="true"
                    className="h-2.5 w-2.5 rounded-full border-2 border-indigo-600 bg-white shadow-sm transition-transform duration-100 group-hover/handle:scale-125 group-hover/handle:bg-indigo-50 group-focus-visible/handle:ring-2 group-focus-visible/handle:ring-indigo-500 group-focus-visible/handle:ring-offset-1"
                  />
                ) : (
                  <span
                    aria-hidden="true"
                    className="h-7 w-1.5 rounded-full border border-indigo-600 bg-white shadow-sm transition-colors duration-100 group-hover/handle:bg-indigo-500 group-focus-visible/handle:ring-2 group-focus-visible/handle:ring-indigo-500 group-focus-visible/handle:ring-offset-1"
                  />
                )}
              </button>
            );
          })}

          {liveReadoutText ? (
            <div
              role="status"
              aria-live="polite"
              data-testid={MARKDOWN_IMAGE_RESIZE_DIMENSIONS_TEST_ID}
              className="pointer-events-none absolute inset-x-0 bottom-2 mx-auto w-fit whitespace-nowrap rounded bg-gray-900 px-2 py-0.5 text-xs font-medium text-white shadow-sm"
            >
              {liveReadoutText}
            </div>
          ) : null}
        </div>
      </div>

      {/*
       * Compact floating size bar drawn on the tooltip layer (LayeredPopover)
       * so it never clips inside modals or scrolling panels, and hidden while
       * actively dragging so it stays out of the way.
       */}
      {!isDragging ? (
        <LayeredPopover
          anchorRef={frameRef}
          ownerRef={props.containerRef}
          isFieldPopup={true}
          side="top"
          align="start"
          gap={8}
          dataTestId={MARKDOWN_IMAGE_RESIZE_TOOLBAR_TEST_ID}
        >
          <div
            ref={(node: HTMLDivElement | null) => {
              props.toolbarRef.current = node;
            }}
            role="toolbar"
            aria-label={toolbarLabel}
            onMouseDown={keepFocusOnMouseDown}
            onKeyDown={handleToolbarKeyDown}
            className="flex items-center gap-0.5 rounded-lg border border-gray-200 bg-white p-1 shadow-md"
          >
            {IMAGE_SIZE_PRESETS.map((fraction: number): ReactElement => {
              const percent: number = Math.round(fraction * 100);
              const label: string = formatReaderFigure(percent, {
                decimals: 0,
                isPercent: true,
                language: translator.language,
              });
              const isActive: boolean = activePreset === fraction;

              return (
                <button
                  key={percent}
                  type="button"
                  aria-pressed={isActive}
                  data-testid={`markdown-image-size-preset-${percent}`}
                  onMouseDown={keepFocusOnMouseDown}
                  onClick={() => {
                    commitWidth(
                      computePresetWidth({
                        containerWidth: containerWidth,
                        fraction: fraction,
                      }),
                    );
                  }}
                  className={`rounded-md px-2 py-1 text-xs font-medium transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:px-3 ${
                    isActive
                      ? "bg-indigo-100 text-indigo-700"
                      : "text-gray-700 hover:bg-gray-100 hover:text-gray-900"
                  }`}
                >
                  {label}
                </button>
              );
            })}
            <div
              aria-hidden="true"
              className="mx-0.5 h-4 w-px shrink-0 bg-gray-200"
            />
            <button
              type="button"
              aria-pressed={activePreset === "original"}
              title={originalHint}
              data-testid="markdown-image-size-reset"
              onMouseDown={keepFocusOnMouseDown}
              onClick={() => {
                commitWidth(null);
              }}
              className={`rounded-md px-2 py-1 text-xs font-medium transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:px-3 ${
                activePreset === "original"
                  ? "bg-indigo-100 text-indigo-700"
                  : "text-gray-700 hover:bg-gray-100 hover:text-gray-900"
              }`}
            >
              {originalLabel}
            </button>
            {onRemove ? (
              <>
                <div
                  aria-hidden="true"
                  className="mx-0.5 h-4 w-px shrink-0 bg-gray-200"
                />
                <button
                  type="button"
                  title={removeLabel}
                  aria-label={removeLabel}
                  data-testid="markdown-image-remove"
                  onMouseDown={keepFocusOnMouseDown}
                  onClick={() => {
                    onRemove(props.image);
                  }}
                  className="inline-flex items-center justify-center rounded-md p-1.5 text-gray-600 transition-colors duration-150 hover:bg-red-50 hover:text-red-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:min-w-11"
                >
                  <Icon icon={IconProp.Trash} className="h-3.5 w-3.5" />
                </button>
              </>
            ) : null}
          </div>
        </LayeredPopover>
      ) : null}
    </>
  );
};

export default MarkdownImageResizer;
