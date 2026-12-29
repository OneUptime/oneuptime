import React, { useLayoutEffect, useRef, useState } from "react";
import { MapBox } from "./GeoViewport";

export interface MeasuredMapBox {
  // The `ref` of the element the map fills.
  setElement: (element: HTMLDivElement | null) => void;
  element: HTMLDivElement | null;
  /*
   * Its size in whole pixels; null until it is read, and where nothing is
   * laid out (a box 0px wide, as in jsdom).
   */
  box: MapBox | null;
}

/*
 * The box a map is drawn in: read before the first paint, and again whenever
 * it changes size - a window resized, a phone turned, a dashboard's widget
 * dragged larger. What is drawn in it must not decide its size, or reading it
 * would chase itself: the map lies over its box (absolute inset-0).
 */
const useMapBox: () => MeasuredMapBox = (): MeasuredMapBox => {
  const [element, setElement] = useState<HTMLDivElement | null>(null);
  const [box, setBox] = useState<MapBox | null>(null);
  const lastBox: React.MutableRefObject<MapBox | null> = useRef<MapBox | null>(
    null,
  );

  useLayoutEffect(() => {
    if (!element) {
      return undefined;
    }

    const read: () => void = (): void => {
      const next: MapBox = {
        width: element.clientWidth,
        height: element.clientHeight,
      };
      const isUnchanged: boolean =
        lastBox.current?.width === next.width &&
        lastBox.current.height === next.height;

      // Hidden, it has no size, and comes back with the one it had.
      if (next.width > 0 && next.height > 0 && !isUnchanged) {
        lastBox.current = next;
        setBox(next);
      }
    };

    read();

    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", read);

      return () => {
        window.removeEventListener("resize", read);
      };
    }

    let frame: number | null = null;

    /*
     * Read on the next frame, as a table's box is (useTableBoxWidth): a size
     * read inside the observer's call that changes the layout is one it
     * cannot deliver.
     */
    const observer: ResizeObserver = new ResizeObserver(() => {
      if (frame !== null) {
        window.cancelAnimationFrame(frame);
      }

      frame = window.requestAnimationFrame(() => {
        frame = null;
        read();
      });
    });

    observer.observe(element);

    return () => {
      if (frame !== null) {
        window.cancelAnimationFrame(frame);
      }

      observer.disconnect();
    };
  }, [element]);

  return { setElement: setElement, element: element, box: box };
};

export default useMapBox;
