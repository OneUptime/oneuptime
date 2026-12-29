import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import React, { FunctionComponent, ReactElement, useRef } from "react";
import { createPortal } from "react-dom";
import useAnchoredFieldPopup, {
  AnchoredFieldPopup,
  AnchoredPopupBox,
  getAnchoredPopupWidth,
  placeAnchoredPopupAcross,
} from "../../../../UI/Types/UseAnchoredFieldPopup";

/*
 * A LIST OPENED FROM A FIELD IS AS WIDE AS THE FIELD (#14304).
 *
 * "Add responder" opened a list 320px wide in a form 600px wide, and cut its
 * schedules' names after some 25 letters. It is opened by a small button at
 * the field's start, so the button's width says nothing: the field says how
 * wide the list may be.
 */

// The list of people: 384px on its own, never wider than 576px.
const POPUP_WIDTH: number = 384;
const POPUP_MAX_WIDTH: number = 576;
const WINDOW_MARGIN: number = 8;

const box: (left: number, width: number) => AnchoredPopupBox = (
  left: number,
  width: number,
): AnchoredPopupBox => {
  return { left, right: left + width, top: 100, bottom: 132 };
};

describe("getAnchoredPopupWidth", () => {
  const widthIn: (fieldWidth?: number | undefined) => number = (
    fieldWidth?: number | undefined,
  ): number => {
    return getAnchoredPopupWidth({
      popupWidth: POPUP_WIDTH,
      popupMaxWidth: POPUP_MAX_WIDTH,
      field: fieldWidth === undefined ? undefined : box(100, fieldWidth),
    });
  };

  test("is the field's", () => {
    expect(widthIn(500)).toBe(500);
  });

  test("stops at the widest line that reads well, in a field as wide as the page", () => {
    expect(widthIn(1100)).toBe(POPUP_MAX_WIDTH);
  });

  test("is its own in a narrower field, and without one", () => {
    expect(widthIn(200)).toBe(POPUP_WIDTH);
    expect(widthIn(undefined)).toBe(POPUP_WIDTH);
  });

  test("is the field's whatever that is when nothing caps it", () => {
    expect(
      getAnchoredPopupWidth({
        popupWidth: POPUP_WIDTH,
        field: box(100, 1100),
      }),
    ).toBe(1100);
  });
});

describe("placeAnchoredPopupAcross", () => {
  const place: (data: {
    anchor: AnchoredPopupBox;
    field?: AnchoredPopupBox | undefined;
    viewportWidth?: number | undefined;
    isRightToLeft?: boolean | undefined;
  }) => { left: number; width: number } = (data: {
    anchor: AnchoredPopupBox;
    field?: AnchoredPopupBox | undefined;
    viewportWidth?: number | undefined;
    isRightToLeft?: boolean | undefined;
  }): { left: number; width: number } => {
    return placeAnchoredPopupAcross({
      anchor: data.anchor,
      field: data.field,
      viewportWidth: data.viewportWidth ?? 1280,
      popupWidth: POPUP_WIDTH,
      popupMaxWidth: POPUP_MAX_WIDTH,
      isRightToLeft: data.isRightToLeft ?? false,
    });
  };

  test("stands right under its field, from the field's start to its end", () => {
    expect(place({ anchor: box(400, 140), field: box(400, 480) })).toEqual({
      left: 400,
      width: 480,
    });
  });

  test("stays under the field when its button has moved along it", () => {
    // From the button alone it would run 200px past the form's edge.
    expect(place({ anchor: box(600, 140), field: box(400, 480) })).toEqual({
      left: 400,
      width: 480,
    });
  });

  test("starts at its button in a field with room to spare, and never leaves the field", () => {
    const field: AnchoredPopupBox = box(100, 1100);

    expect(place({ anchor: box(200, 140), field })).toEqual({
      left: 200,
      width: POPUP_MAX_WIDTH,
    });
    expect(place({ anchor: box(1000, 140), field })).toEqual({
      left: 1200 - POPUP_MAX_WIDTH,
      width: POPUP_MAX_WIDTH,
    });
  });

  test("a field too narrow for it does not hold it in: it starts at its button", () => {
    expect(place({ anchor: box(400, 140), field: box(400, 200) })).toEqual({
      left: 400,
      width: POPUP_WIDTH,
    });
  });

  test("is never wider than the window, on a phone", () => {
    expect(
      place({
        anchor: box(24, 140),
        field: box(24, 312),
        viewportWidth: 360,
      }),
    ).toEqual({
      left: WINDOW_MARGIN,
      width: 360 - 2 * WINDOW_MARGIN,
    });
  });

  test("on a page read right to left, ends where its field ends", () => {
    // The button is at the field's right, its start there.
    expect(
      place({
        anchor: box(740, 140),
        field: box(400, 480),
        isRightToLeft: true,
      }),
    ).toEqual({ left: 400, width: 480 });
    expect(
      place({
        anchor: box(1060, 140),
        field: box(100, 1100),
        isRightToLeft: true,
      }),
    ).toEqual({ left: 1200 - POPUP_MAX_WIDTH, width: POPUP_MAX_WIDTH });
  });

  test("without a field, opens from its button as it always did", () => {
    expect(place({ anchor: box(400, 140) })).toEqual({
      left: 400,
      width: POPUP_WIDTH,
    });
    // Moved in from the window's edge.
    expect(place({ anchor: box(1200, 60) })).toEqual({
      left: 1280 - WINDOW_MARGIN - POPUP_WIDTH,
      width: POPUP_WIDTH,
    });
  });
});

const Harness: FunctionComponent<{
  hasField: boolean;
  isInsideDialog?: boolean;
}> = (props: { hasField: boolean; isInsideDialog?: boolean }): ReactElement => {
  const fieldRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const popup: AnchoredFieldPopup = useAnchoredFieldPopup({
    popupWidth: POPUP_WIDTH,
    popupMaxWidth: POPUP_MAX_WIDTH,
    popupMaxHeight: 380,
    fieldRef: props.hasField ? fieldRef : undefined,
    stayInsideBoundary: props.isInsideDialog,
  });

  return (
    <div ref={fieldRef} data-width="500">
      <div ref={popup.anchorRef} data-width="140">
        <button
          type="button"
          onClick={(): void => {
            popup.togglePopup();
          }}
        >
          Add responder
        </button>
      </div>
      {popup.isPopupOpen &&
        popup.portalTarget &&
        createPortal(
          <div
            ref={popup.popupRef}
            data-testid="popup"
            data-place={`${popup.popupPosition?.left} ${popup.popupPosition?.width}`}
          />,
          popup.portalTarget,
        )}
    </div>
  );
};

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("useAnchoredFieldPopup, given the field", () => {
  // Boxes from x=300, as wide as their data-width says, in jsdom's 1024px.
  const layOut: () => void = (): void => {
    jest
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement): DOMRect {
        const width: number = Number(this.getAttribute("data-width") || 0);

        return {
          ...box(300, width),
          width,
          height: 32,
          x: 300,
          y: 100,
          toJSON: (): unknown => {
            return {};
          },
        } as DOMRect;
      });
  };

  const open: () => string | null = (): string | null => {
    act(() => {
      screen.getByRole("button", { name: "Add responder" }).click();
    });

    return screen.getByTestId("popup").getAttribute("data-place");
  };

  test("opens as wide as the field its button is in", () => {
    layOut();
    render(<Harness hasField={true} />);

    expect(open()).toBe("300 500");
  });

  test("opens as wide as the field where it is kept inside a dialog's body too", () => {
    layOut();
    render(<Harness hasField={true} isInsideDialog={true} />);

    expect(open()).toBe("300 500");
  });

  test("opens at its own width without one", () => {
    layOut();
    render(<Harness hasField={false} />);

    expect(open()).toBe(`300 ${POPUP_WIDTH}`);
  });
});
