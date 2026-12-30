import LayeredPopover, {
  LAYERED_POPOVER_ANCHOR_WIDTH_PROPERTY,
  LAYERED_POPOVER_AS_WIDE_AS_ANCHOR_CLASS_NAME,
  LAYERED_POPOVER_CLASS_NAME,
  LAYERED_POPOVER_ENTERED_ATTRIBUTE,
  LAYERED_POPOVER_HIDDEN_ATTRIBUTE,
  LAYERED_POPOVER_MIN_HEIGHT_PX,
  LAYERED_POPOVER_WINDOW_PADDING_PX,
  LayeredPopoverAlignment,
  LayeredPopoverCloseReason,
  LayeredPopoverSide,
  chooseLayeredPopoverSide,
  getLayeredMenuHeight,
  getClipBoxesAround,
  getLayeredPopoverPlacement,
  isReadRightToLeft,
  isReferenceClippedByAncestor,
} from "../../../UI/Components/Tooltip/LayeredPopover";
import Modal from "../../../UI/Components/Modal/Modal";
import Tooltip from "../../../UI/Components/Tooltip/Tooltip";
import { getTooltipLayer } from "../../../UI/Components/Tooltip/TooltipLayer";
import { wasPressConsumedByAnAnchoredPopup } from "../../../UI/Types/LayeredDismissal";
import useComponentOutsideClick, {
  isInsideComponent,
} from "../../../UI/Types/UseComponentOutsideClick";
import getJestMockFunction, { MockFunction } from "../../MockType";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";
import React, { ReactElement, RefObject, useRef, useState } from "react";

/*
 * A MENU OR A PANEL OPENED FROM A CONTROL IS DRAWN ON THE TOOLTIP LAYER.
 *
 * Hand-rolled menus - a toolbar's Columns, Export and time range, saved
 * views, the Copy attributes menu - drew themselves `absolute` inside the
 * box their control sat in, and a card, a table that scrolls sideways or a
 * side panel's scrolling body cut off their foot (#9859, #9861).
 * LayeredPopover draws them where every tooltip is drawn since #9769: on
 * the page's body, placed against the window. It keeps what a menu drawn
 * right after its control had: Tab goes through it as if it sat there,
 * Escape closes it and is spent there, a press outside closes it - and a
 * press inside it is a press inside whatever holds its control.
 *
 * jsdom lays nothing out, so the placement tests give the window, the
 * control and the menu their sizes, and read where Popper put the menu.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.setTimeout(30000);

// Lets Popper place what it was handed: its updates wait a promise.
async function placed(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

// Lets Tippy's own delays run out (a tooltip waits 120ms to show).
async function settle(): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 250);
    });
  });
}

// Tab, or Shift+Tab, to what has the focus; true when the browser's own move is left to it.
function pressTab(options?: { shiftKey?: boolean }): boolean {
  return fireEvent.keyDown(document.activeElement || document.body, {
    key: "Tab",
    code: "Tab",
    shiftKey: Boolean(options?.shiftKey),
  });
}

// The layer's element a menu is drawn in.
function layerOf(element: HTMLElement): HTMLElement {
  const layer: HTMLElement | null = element.closest<HTMLElement>(
    `.${LAYERED_POPOVER_CLASS_NAME}`,
  );

  expect(layer).not.toBeNull();

  return layer as HTMLElement;
}

interface MenuProps {
  // Where the control sits: a box that clips, by its style.
  boxStyle?: React.CSSProperties | undefined;
  align?: LayeredPopoverAlignment | undefined;
  side?: LayeredPopoverSide | undefined;
  windowPaddingPx?: number | undefined;
  // What the menu holds.
  content?: ReactElement | undefined;
  onClose?: ((reason: LayeredPopoverCloseReason) => void) | undefined;
  // The control has a Tooltip of its own.
  hasTooltip?: boolean | undefined;
  // Its owner hides it, open.
  isHidden?: boolean | undefined;
}

// A control that opens a menu, as the toolbars draw theirs.
function MenuControl(props: MenuProps): ReactElement {
  const [isOpen, setIsOpen] = useState<boolean>(false);
  const triggerRef: RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);
  const button: ReactElement = (
    <button
      ref={triggerRef}
      type="button"
      aria-expanded={isOpen}
      onClick={() => {
        setIsOpen(!isOpen);
      }}
    >
      Columns
    </button>
  );

  return (
    <div data-testid="box" style={props.boxStyle}>
      {props.hasTooltip ? (
        <Tooltip text="Choose the columns">{button}</Tooltip>
      ) : (
        button
      )}
      {isOpen ? (
        <LayeredPopover
          anchorRef={triggerRef}
          align={props.align}
          side={props.side}
          windowPaddingPx={props.windowPaddingPx}
          isHidden={props.isHidden}
          dataTestId="menu-layer"
          onClose={(reason: LayeredPopoverCloseReason) => {
            props.onClose?.(reason);
            setIsOpen(false);
          }}
        >
          {props.content || (
            <div data-testid="menu" className="w-72">
              <button type="button">Time</button>
              <button type="button">Service</button>
            </div>
          )}
        </LayeredPopover>
      ) : null}
      <button type="button">After the control</button>
    </div>
  );
}

function trigger(): HTMLElement {
  return screen.getByRole("button", { name: "Columns" });
}

function openMenu(props: MenuProps = {}): HTMLElement {
  render(<MenuControl {...props} />);
  fireEvent.click(trigger());

  return screen.getByTestId("menu");
}

afterEach(() => {
  cleanup();
  document.documentElement.removeAttribute("dir");
});

describe("LayeredPopover - drawn on the page's body, never inside its control's box", () => {
  const CLIPPING_BOXES: Array<[string, React.CSSProperties]> = [
    ["a list's card that hides what runs past it", { overflow: "hidden" }],
    ["a table that scrolls sideways", { overflowX: "auto" }],
    ["a side panel's scrolling body", { overflowY: "auto" }],
    ["a box that clips", { overflow: "clip" }],
    ["a box that paints only inside itself", { contain: "paint" }],
    ["a box lifted by a transform", { transform: "translateY(-2px)" }],
  ];

  test.each(CLIPPING_BOXES)(
    "a menu opened in %s is drawn on the body, outside it",
    (_name: string, style: React.CSSProperties) => {
      const menu: HTMLElement = openMenu({ boxStyle: style });

      expect(screen.getByTestId("box")).not.toContainElement(menu);
      expect(layerOf(menu).parentElement).toBe(document.body);
      expect(layerOf(menu)).toHaveAttribute("data-testid", "menu-layer");
    },
  );

  test("it is placed against its own control, and above the page's chrome", () => {
    const layer: HTMLElement = layerOf(openMenu());

    expect(
      (layer as HTMLElement & { _tippy?: { reference: Element } })._tippy
        ?.reference,
    ).toBe(trigger());
    // Over a dialog (z-50), as every portalled menu is (DropdownMenuZIndex).
    expect(layer.style.zIndex).toBe("60");
  });

  test("it is drawn only while it is open, and goes with it", () => {
    openMenu();

    expect(
      document.querySelectorAll(`.${LAYERED_POPOVER_CLASS_NAME}`),
    ).toHaveLength(1);

    fireEvent.click(trigger());

    expect(screen.queryByTestId("menu")).toBeNull();
    expect(
      document.querySelectorAll(`.${LAYERED_POPOVER_CLASS_NAME}`),
    ).toHaveLength(0);
  });

  test("a field in it that focuses itself as it is drawn takes the focus", () => {
    openMenu({
      content: (
        <div data-testid="menu">
          <input aria-label="Search columns" autoFocus={true} />
        </div>
      ),
    });

    expect(
      screen.getByRole("textbox", { name: "Search columns" }),
    ).toHaveFocus();
  });

  test("a control with a Tooltip of its own keeps it", async () => {
    openMenu({ hasTooltip: true });

    // The control still names its own tooltip's instance.
    expect(
      (trigger() as HTMLElement & { _tippy?: { props: { content: unknown } } })
        ._tippy,
    ).toBeDefined();

    fireEvent.click(trigger());
    fireEvent.mouseEnter(trigger());
    await settle();

    expect(screen.getByText("Choose the columns")).toBeInTheDocument();
  });

  test("hidden by its owner, it stays open and placed where it is: its layer marked, and unmarked as it is shown again (#13602)", () => {
    const { rerender } = render(<MenuControl />);
    fireEvent.click(trigger());

    const layer: HTMLElement = layerOf(screen.getByTestId("menu"));

    expect(layer).not.toHaveAttribute(LAYERED_POPOVER_HIDDEN_ATTRIBUTE);

    rerender(<MenuControl isHidden={true} />);

    // The same layer, what it holds still in it.
    expect(layerOf(screen.getByTestId("menu"))).toBe(layer);
    expect(layer).toHaveAttribute(LAYERED_POPOVER_HIDDEN_ATTRIBUTE, "true");
    expect(trigger()).toHaveAttribute("aria-expanded", "true");

    rerender(<MenuControl isHidden={false} />);

    expect(layer).not.toHaveAttribute(LAYERED_POPOVER_HIDDEN_ATTRIBUTE);
    expect(layerOf(screen.getByTestId("menu"))).toBe(layer);
  });

  test("Tooltip.css hides it while its control is scrolled out of sight, and while its owner hides it - the layer whole, so nothing of it is pressed", () => {
    const css: string = fs.readFileSync(
      path.join(__dirname, "../../../UI/Components/Tooltip/Tooltip.css"),
      "utf8",
    );

    expect(css.replace(/\s+/g, " ")).toContain(
      `.${LAYERED_POPOVER_CLASS_NAME}[data-popper-reference-hidden] { visibility: hidden; pointer-events: none; }`,
    );
    expect(css.replace(/\s+/g, " ")).toContain(
      `.${LAYERED_POPOVER_CLASS_NAME}[${LAYERED_POPOVER_HIDDEN_ATTRIBUTE}] { visibility: hidden; pointer-events: none; }`,
    );

    const source: string = fs.readFileSync(
      path.join(__dirname, "../../../UI/Components/Tooltip/LayeredPopover.tsx"),
      "utf8",
    );

    expect(source).toContain('import "./Tooltip.css";');
  });
});

describe("LayeredPopover - which side and which edge", () => {
  test("its start on its control's start, or its end on its end, in the line's direction", () => {
    expect(
      getLayeredPopoverPlacement({
        side: "bottom",
        align: "start",
        isRightToLeft: false,
      }),
    ).toBe("bottom-start");
    expect(
      getLayeredPopoverPlacement({
        side: "bottom",
        align: "end",
        isRightToLeft: false,
      }),
    ).toBe("bottom-end");
    // A line read from the right starts at the right.
    expect(
      getLayeredPopoverPlacement({
        side: "bottom",
        align: "start",
        isRightToLeft: true,
      }),
    ).toBe("bottom-end");
    expect(
      getLayeredPopoverPlacement({
        side: "top",
        align: "end",
        isRightToLeft: true,
      }),
    ).toBe("top-start");
  });

  test("the side it asks for while it fits, the other while that fits, else the roomier", () => {
    expect(
      chooseLayeredPopoverSide({
        preferred: "bottom",
        roomAbove: 100,
        roomBelow: 400,
        height: 300,
      }),
    ).toBe("bottom");
    expect(
      chooseLayeredPopoverSide({
        preferred: "bottom",
        roomAbove: 500,
        roomBelow: 120,
        height: 300,
      }),
    ).toBe("top");
    expect(
      chooseLayeredPopoverSide({
        preferred: "top",
        roomAbove: 20,
        roomBelow: 400,
        height: 300,
      }),
    ).toBe("bottom");
    // Neither has all of it: the one with more room, not a sliver.
    expect(
      chooseLayeredPopoverSide({
        preferred: "bottom",
        roomAbove: 250,
        roomBelow: 40,
        height: 600,
      }),
    ).toBe("top");
    expect(
      chooseLayeredPopoverSide({
        preferred: "bottom",
        roomAbove: 40,
        roomBelow: 40,
        height: 600,
      }),
    ).toBe("bottom");
  });

  test("reads the direction its control's line is read in", () => {
    render(
      <div dir="rtl">
        <button type="button">Persian</button>
      </div>,
    );

    expect(isReadRightToLeft(screen.getByRole("button"))).toBe(true);

    cleanup();
    render(<button type="button">English</button>);

    expect(isReadRightToLeft(screen.getByRole("button"))).toBe(false);
  });
});

describe("LayeredPopover - placed against the window", () => {
  const WINDOW_WIDTH: number = 1280;
  const WINDOW_HEIGHT: number = 640;
  let menuHeight: number = 300;
  const MENU_WIDTH: number = 288;

  let restore: Array<() => void> = [];

  const defineGetter: (
    target: HTMLElement,
    property: string,
    getter: (this: HTMLElement) => number,
  ) => void = (
    target: HTMLElement,
    property: string,
    getter: (this: HTMLElement) => number,
  ): void => {
    const original: PropertyDescriptor | undefined =
      Object.getOwnPropertyDescriptor(target, property);

    Object.defineProperty(target, property, {
      configurable: true,
      get: getter,
    });

    restore.push(() => {
      if (original) {
        Object.defineProperty(target, property, original);
      } else {
        Reflect.deleteProperty(target, property);
      }
    });
  };

  const isMenu: (element: HTMLElement) => boolean = (
    element: HTMLElement,
  ): boolean => {
    return (
      element.classList.contains(LAYERED_POPOVER_CLASS_NAME) ||
      element.getAttribute("data-testid") === "menu"
    );
  };

  beforeEach(() => {
    restore = [];
    menuHeight = 300;

    defineGetter(document.documentElement, "clientWidth", () => {
      return WINDOW_WIDTH;
    });
    defineGetter(document.documentElement, "clientHeight", () => {
      return WINDOW_HEIGHT;
    });
    defineGetter(HTMLElement.prototype, "offsetWidth", function () {
      return isMenu(this) ? MENU_WIDTH : 0;
    });

    // The menu's full height; a max-height cuts what it draws, not what it holds.
    const drawnHeight: (this: HTMLElement) => number = function (
      this: HTMLElement,
    ): number {
      if (!isMenu(this)) {
        return 0;
      }

      const cut: number = parseFloat(this.style.maxHeight || "");

      return Number.isFinite(cut) ? Math.min(cut, menuHeight) : menuHeight;
    };

    defineGetter(HTMLElement.prototype, "offsetHeight", drawnHeight);
    defineGetter(HTMLElement.prototype, "clientHeight", drawnHeight);
    defineGetter(HTMLElement.prototype, "scrollHeight", function () {
      return isMenu(this) ? menuHeight : 0;
    });
  });

  afterEach(() => {
    for (const undo of restore.reverse()) {
      undo();
    }
  });

  function placeAt(
    element: HTMLElement,
    box: { left: number; top: number; width: number; height: number },
  ): void {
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

  interface Placed {
    placement: string | null;
    left: number;
    top: number;
    menu: HTMLElement;
  }

  async function openAt(
    control: { left: number; top: number; width?: number; height?: number },
    props: MenuProps = {},
  ): Promise<Placed> {
    render(<MenuControl {...props} />);
    placeAt(trigger(), { width: 120, height: 30, ...control });
    fireEvent.click(trigger());
    await placed();

    const menu: HTMLElement = screen.getByTestId("menu");
    const layer: HTMLElement = layerOf(menu);
    const corner: { x: number; y: number } | undefined = (
      layer as HTMLElement & {
        _tippy?: {
          popperInstance?: {
            state: { modifiersData: Record<string, { x: number; y: number }> };
          };
        };
      }
    )._tippy?.popperInstance?.state.modifiersData["popperOffsets"];

    expect(corner).toBeDefined();

    return {
      placement: layer.getAttribute("data-popper-placement"),
      left: corner!.x,
      top: corner!.y,
      menu: menu,
    };
  }

  test("with room under its control, it opens under it, from its start", async () => {
    const shown: Placed = await openAt({ left: 400, top: 100 });

    expect(shown.placement).toBe("bottom-start");
    expect(shown.left).toBe(400);
    expect(shown.top).toBeGreaterThanOrEqual(130);
  });

  test("at the window's foot, with no room under its control, it opens above it", async () => {
    const shown: Placed = await openAt({ left: 400, top: WINDOW_HEIGHT - 60 });

    expect(shown.placement).toBe("top-start");
    expect(shown.top + menuHeight).toBeLessThanOrEqual(WINDOW_HEIGHT - 60);
    // It had all its room there: not cut down, nothing scrolls in it.
    expect(shown.menu.style.overflowY).toBe("");
    // Its own height, and any max-height of its own, are left to it.
    expect(shown.menu.style.maxHeight).toBe("");
  });

  test("with its end on its control's end, at the window's right edge", async () => {
    const shown: Placed = await openAt(
      { left: WINDOW_WIDTH - 140, top: 100 },
      { align: "end" },
    );

    expect(shown.placement).toBe("bottom-end");
    expect(shown.left + MENU_WIDTH).toBe(WINDOW_WIDTH - 20);
  });

  test("slid in to stay inside the window's side, wherever its edge would have put it", async () => {
    const shown: Placed = await openAt({ left: WINDOW_WIDTH - 130, top: 100 });

    expect(shown.placement).toBe("bottom-start");
    expect(shown.left + MENU_WIDTH).toBeLessThanOrEqual(
      WINDOW_WIDTH - LAYERED_POPOVER_WINDOW_PADDING_PX,
    );
  });

  test("honors a custom windowPaddingPx when keeping the popover inside the window's edge", async () => {
    const shown: Placed = await openAt(
      { left: WINDOW_WIDTH - 130, top: 100 },
      { windowPaddingPx: 16 },
    );

    expect(shown.placement).toBe("bottom-start");
    expect(shown.left + MENU_WIDTH).toBeLessThanOrEqual(WINDOW_WIDTH - 16);
  });

  test("on a page read right to left, its start is on its control's right edge", async () => {
    document.documentElement.setAttribute("dir", "rtl");

    const shown: Placed = await openAt({ left: 600, top: 100 });

    expect(shown.placement).toBe("bottom-end");
    expect(shown.left + MENU_WIDTH).toBe(720);
  });

  test("taller than the room on either side, it opens on the roomier one, cut down to it, and scrolls inside", async () => {
    menuHeight = 900;

    const shown: Placed = await openAt({ left: 400, top: 420 });
    // 420 above the control, less the gap and the window's margin.
    const roomAbove: number = 420 - 4 - LAYERED_POPOVER_WINDOW_PADDING_PX;

    expect(shown.placement).toBe("top-start");
    expect(shown.menu.style.maxHeight).toBe(`${roomAbove}px`);
    expect(shown.menu.style.overflowY).toBe("auto");
  });

  test("never cut down to less than a few rows", async () => {
    menuHeight = 900;

    const shown: Placed = await openAt({ left: 400, top: 40 });

    expect(shown.placement).toBe("bottom-start");
    expect(parseFloat(shown.menu.style.maxHeight)).toBeGreaterThanOrEqual(
      LAYERED_POPOVER_MIN_HEIGHT_PX,
    );
  });

  test("a menu with a max-height of its own needs room for that, not for all it holds", async () => {
    /*
     * A search's suggestions scroll inside their own 14rem: 224px drawn,
     * though they hold 900. Measured by all they held, they opened above a
     * control with 300px under it, and were given a max-height of 300px -
     * taller than their own.
     */
    menuHeight = 900;
    defineGetter(HTMLElement.prototype, "offsetHeight", function () {
      if (!isMenu(this)) {
        return 0;
      }

      const cut: number = parseFloat(this.style.maxHeight || "");
      const ownCap: number = 224;

      return Number.isFinite(cut) ? Math.min(cut, ownCap) : ownCap;
    });

    const shown: Placed = await openAt({ left: 400, top: 300 });

    expect(shown.placement).toBe("bottom-start");
    expect(shown.menu.style.maxHeight).toBe("");
    expect(shown.menu.style.overflowY).toBe("");
  });

  test("a menu cut down to its room is measured again at its own height, not the cut", () => {
    const menu: HTMLElement = document.createElement("div");
    let ownHeight: number = 320;

    Object.defineProperty(menu, "offsetHeight", {
      configurable: true,
      get: (): number => {
        const cut: number = parseFloat(menu.style.maxHeight || "");

        return Number.isFinite(cut) ? Math.min(cut, ownHeight) : ownHeight;
      },
    });

    expect(getLayeredMenuHeight(menu)).toBe(320);

    // Cut to 180px by the layer: still 320 tall as it draws itself.
    menu.style.maxHeight = "180px";
    expect(getLayeredMenuHeight(menu)).toBe(320);
    // The cut is put back.
    expect(menu.style.maxHeight).toBe("180px");

    ownHeight = 120;
    expect(getLayeredMenuHeight(menu)).toBe(120);
  });

  test("its control's width is on the layer before it is first measured, and follows the control", async () => {
    const shown: Placed = await openAt({ left: 400, top: 100 });
    const layer: HTMLElement = layerOf(shown.menu);

    // The control's box: 120px wide (openAt).
    expect(
      layer.style.getPropertyValue(LAYERED_POPOVER_ANCHOR_WIDTH_PROPERTY),
    ).toBe("120px");

    placeAt(trigger(), { left: 400, top: 100, width: 260, height: 30 });
    fireEvent.scroll(window);
    await placed();

    expect(
      layer.style.getPropertyValue(LAYERED_POPOVER_ANCHOR_WIDTH_PROPERTY),
    ).toBe("260px");
  });

  test("a menu as wide as its control says so with the shared class, which reads that width", () => {
    expect(LAYERED_POPOVER_AS_WIDE_AS_ANCHOR_CLASS_NAME).toBe(
      `w-[var(${LAYERED_POPOVER_ANCHOR_WIDTH_PROPERTY})]`,
    );
  });

  test("it follows its control as a box around it scrolls", async () => {
    const before: Placed = await openAt(
      { left: 400, top: 100 },
      { boxStyle: { overflow: "auto" } },
    );

    placeAt(trigger(), { left: 360, top: 80, width: 120, height: 30 });
    fireEvent.scroll(screen.getByTestId("box"));
    await placed();

    const layer: HTMLElement = layerOf(before.menu);
    const corner: { x: number; y: number } = (
      layer as HTMLElement & {
        _tippy: {
          popperInstance: {
            state: { modifiersData: Record<string, { x: number; y: number }> };
          };
        };
      }
    )._tippy.popperInstance.state.modifiersData["popperOffsets"]!;

    expect(corner.x).toBe(before.left - 40);
    expect(corner.y).toBe(before.top - 20);
  });

  test("once its control is scrolled out of the box it is in, it is marked to go", async () => {
    const shown: Placed = await openAt(
      { left: 100, top: 400 },
      { boxStyle: { overflow: "auto" } },
    );

    const box: HTMLElement = screen.getByTestId("box");
    placeAt(box, { left: 0, top: 0, width: 600, height: 200 });
    Object.defineProperty(box, "clientWidth", {
      configurable: true,
      value: 600,
    });
    Object.defineProperty(box, "clientHeight", {
      configurable: true,
      value: 200,
    });
    fireEvent.scroll(box);
    await placed();

    expect(layerOf(shown.menu)).toHaveAttribute("data-popper-reference-hidden");
  });

  test("stays visible when page scroll moves the trigger slightly above the viewport while the menu itself is still in view, and hides once the menu is also off-screen", async () => {
    menuHeight = 240;
    const shown: Placed = await openAt({
      left: 100,
      top: 80,
      width: 40,
      height: 32,
    });

    const layer: HTMLElement = layerOf(shown.menu);

    /*
     * Scroll the page down so the trigger is above the viewport top (-120..-88),
     * while the 240px menu below it still extends to +160px inside the viewport.
     */
    placeAt(trigger(), { left: 100, top: -120, width: 40, height: 32 });
    fireEvent.scroll(window);
    await placed();

    expect(layer).not.toHaveAttribute("data-popper-reference-hidden");

    const hideData: { isReferenceHidden?: boolean } | undefined = (
      layer as HTMLElement & {
        _tippy?: {
          popperInstance?: {
            state: {
              modifiersData: Record<string, { isReferenceHidden?: boolean }>;
            };
          };
        };
      }
    )._tippy?.popperInstance?.state.modifiersData["hide"];
    expect(hideData?.isReferenceHidden).toBe(false);

    /*
     * Scroll far enough that the entire menu is also above the viewport top:
     * now it is marked hidden.
     */
    placeAt(trigger(), { left: 100, top: -400, width: 40, height: 32 });
    fireEvent.scroll(window);
    await placed();

    expect(layer).toHaveAttribute("data-popper-reference-hidden");
  });

  test("stays visible when page scroll moves the trigger below the viewport while an upward-opening menu remains in view, and hides once the menu leaves the viewport", async () => {
    menuHeight = 240;
    const shown: Placed = await openAt(
      { left: 100, top: WINDOW_HEIGHT - 80, width: 120, height: 32 },
      { side: "top" },
    );

    expect(shown.placement).toBe("top-start");
    const layer: HTMLElement = layerOf(shown.menu);

    /*
     * Trigger scrolled 60px below the viewport bottom (700..732), while the
     * 240px menu above it sits at 456..696 inside the 640px viewport.
     */
    placeAt(trigger(), {
      left: 100,
      top: WINDOW_HEIGHT + 60,
      width: 120,
      height: 32,
    });
    fireEvent.scroll(window);
    await placed();

    expect(layer).not.toHaveAttribute("data-popper-reference-hidden");

    /*
     * Scroll further so the entire upward menu is also past the viewport foot:
     * now it is marked hidden.
     */
    placeAt(trigger(), {
      left: 100,
      top: WINDOW_HEIGHT + 300,
      width: 120,
      height: 32,
    });
    fireEvent.scroll(window);
    await placed();

    expect(layer).toHaveAttribute("data-popper-reference-hidden");
  });

  test("stays visible when a previously height-constrained menu un-cuts on page scroll so its full height remains in the viewport", async () => {
    /*
     * Regression: KEEP_VISIBLE_WHILE_POPPER_IN_VIEWPORT_MODIFIER runs before
     * APPLY_MAX_HEIGHT_MODIFIER writes the updated maxHeight. When a 360px
     * menu was previously capped to ~140px and a page scroll moves the trigger
     * to -180..-148 (uncapping roomBelow to 776px), stale state.rects.popper
     * height (~140px) would compute popperBottom = -144 + 140 = -4 <= 0 and
     * falsely hide the menu even though its uncapped height extends to +216px.
     */
    defineGetter(document.documentElement, "clientHeight", () => {
      return 200;
    });
    menuHeight = 360;

    const shown: Placed = await openAt({
      left: 100,
      top: 16,
      width: 120,
      height: 32,
    });

    const layer: HTMLElement = layerOf(shown.menu);
    expect(shown.placement).toBe("bottom-start");
    expect(shown.menu.style.maxHeight).toBe("140px");

    /*
     * Simulate scrollIntoView({ block: "start" }) pushing the trigger to
     * -180..-148: roomBelow expands to 336px (from 140px), so the menu spans
     * -144..+192 inside the 200px viewport even though stale 140px height
     * would have put popperBottom at -4 <= 0.
     */
    placeAt(trigger(), { left: 100, top: -180, width: 120, height: 32 });
    fireEvent.scroll(window);
    await placed();

    expect(shown.menu.style.maxHeight).toBe("336px");
    expect(layer).not.toHaveAttribute("data-popper-reference-hidden");

    /*
     * Scroll 40px further (-220..-188): roomBelow (376px) now fits the entire
     * 360px menu so maxHeight clears completely and -184..+176 stays visible.
     */
    placeAt(trigger(), { left: 100, top: -220, width: 120, height: 32 });
    fireEvent.scroll(window);
    await placed();

    expect(shown.menu.style.maxHeight).toBe("");
    expect(layer).not.toHaveAttribute("data-popper-reference-hidden");
  });

  test("stays visible when an upward height-constrained menu un-cuts on page scroll into view", async () => {
    defineGetter(document.documentElement, "clientHeight", () => {
      return 200;
    });
    menuHeight = 360;

    const shown: Placed = await openAt(
      { left: 100, top: 152, width: 120, height: 32 },
      { side: "top" },
    );

    const layer: HTMLElement = layerOf(shown.menu);
    expect(shown.placement).toBe("top-start");
    expect(shown.menu.style.maxHeight).toBe("140px");

    /*
     * Scroll up so the trigger sits at 380..412 (below the 200px viewport):
     * stale 140px height would put popperTop at 236 >= 200, while the uncapped
     * 360px menu extends upward to 16px inside the viewport.
     */
    placeAt(trigger(), { left: 100, top: 380, width: 120, height: 32 });
    fireEvent.scroll(window);
    await placed();

    expect(shown.menu.style.maxHeight).toBe("");
    expect(layer).not.toHaveAttribute("data-popper-reference-hidden");
  });

  test("stays visible when horizontal document scroll moves the trigger past the left edge while the menu remains in view", async () => {
    menuHeight = 200;
    const shown: Placed = await openAt({
      left: 40,
      top: 100,
      width: 80,
      height: 32,
    });

    const layer: HTMLElement = layerOf(shown.menu);

    placeAt(trigger(), { left: -120, top: 100, width: 80, height: 32 });
    fireEvent.scroll(window);
    await placed();

    expect(layer).not.toHaveAttribute("data-popper-reference-hidden");
  });

  test("stays visible on page scroll when an ancestor box with overflow scrolls with the trigger instead of clipping it", async () => {
    menuHeight = 260;
    const shown: Placed = await openAt(
      { left: 100, top: 120, width: 120, height: 32 },
      { boxStyle: { overflowX: "auto", overflowY: "auto" } },
    );

    const box: HTMLElement = screen.getByTestId("box");
    const layer: HTMLElement = layerOf(shown.menu);

    /*
     * Document scrolls down by 200px: both the table wrapper (-140..260) and
     * the trigger (-80..-48) move together, so the trigger is still inside its
     * ancestor box while the menu (-44..216) remains in the viewport.
     */
    placeAt(box, { left: 0, top: -140, width: 800, height: 400 });
    Object.defineProperty(box, "clientWidth", {
      configurable: true,
      value: 800,
    });
    Object.defineProperty(box, "clientHeight", {
      configurable: true,
      value: 400,
    });
    placeAt(trigger(), { left: 100, top: -80, width: 120, height: 32 });
    fireEvent.scroll(window);
    await placed();

    expect(layer).not.toHaveAttribute("data-popper-reference-hidden");
  });

  test("honors custom windowPaddingPx vertically when capping a tall menu", async () => {
    menuHeight = 900;

    const shown: Placed = await openAt(
      { left: 400, top: 420 },
      { windowPaddingPx: 16 },
    );
    const roomAbove: number = 420 - 4 - 16;

    expect(shown.placement).toBe("top-start");
    expect(shown.menu.style.maxHeight).toBe(`${roomAbove}px`);
    expect(shown.menu.style.overflowY).toBe("auto");
  });

  test("synchronously repositions without clearing placement when alignment changes while open", () => {
    function AlignSwitchControl(): ReactElement {
      const [align, setAlign] = useState<LayeredPopoverAlignment>("start");
      const triggerRef: RefObject<HTMLButtonElement> =
        useRef<HTMLButtonElement>(null);

      return (
        <div>
          <button ref={triggerRef} type="button">
            Range
          </button>
          <button
            type="button"
            onClick={() => {
              setAlign("end");
            }}
          >
            Flip align
          </button>
          <LayeredPopover
            anchorRef={triggerRef}
            align={align}
            onClose={() => {}}
          >
            <div data-testid="menu">Options</div>
          </LayeredPopover>
        </div>
      );
    }

    render(<AlignSwitchControl />);
    placeAt(screen.getByRole("button", { name: "Range" }), {
      left: WINDOW_WIDTH - 140,
      top: 100,
      width: 120,
      height: 30,
    });

    const layer: HTMLElement = layerOf(screen.getByTestId("menu"));
    expect(layer).toHaveAttribute("data-popper-placement", "bottom-start");

    /*
     * Switch alignment without flushing microtasks: forceUpdate() must run
     * synchronously inside useLayoutEffect so the popover never flashes at
     * (0, 0) or drops data-popper-placement.
     */
    fireEvent.click(screen.getByRole("button", { name: "Flip align" }));

    expect(layer).toHaveAttribute("data-popper-placement", "bottom-end");
    expect(layer.style.transform).not.toBe("");
  });

  test("marks the entrance settled after animationend and ignores unrelated nested animations", async () => {
    const shown: Placed = await openAt({ left: 400, top: 100 });
    const layer: HTMLElement = layerOf(shown.menu);

    expect(layer).not.toHaveAttribute(LAYERED_POPOVER_ENTERED_ATTRIBUTE);

    // A nested spinner animation inside the menu must not settle the wrapper.
    const nestedEvent: Event = new Event("animationend", { bubbles: true });
    Object.defineProperty(nestedEvent, "animationName", {
      value: "spin",
    });
    screen.getByRole("button", { name: "Time" }).dispatchEvent(nestedEvent);
    expect(layer).not.toHaveAttribute(LAYERED_POPOVER_ENTERED_ATTRIBUTE);

    // An unrelated animation on the menu itself must not settle it either.
    const otherMenuEvent: Event = new Event("animationend", { bubbles: true });
    Object.defineProperty(otherMenuEvent, "animationName", {
      value: "pulse",
    });
    shown.menu.dispatchEvent(otherMenuEvent);
    expect(layer).not.toHaveAttribute(LAYERED_POPOVER_ENTERED_ATTRIBUTE);

    // The LayeredPopover entrance animation settling marks the layer entered.
    const entranceEnd: Event = new Event("animationend", { bubbles: true });
    Object.defineProperty(entranceEnd, "animationName", {
      value: "ou-popover-enter-down",
    });
    shown.menu.dispatchEvent(entranceEnd);
    expect(layer).toHaveAttribute(LAYERED_POPOVER_ENTERED_ATTRIBUTE, "true");
  });

  test("isReferenceClippedByAncestor checks overflow per axis, respects position:fixed containing blocks, and stops at fullscreenElement", () => {
    // 1. Axis-specific clipping: overflow-x: clip does not clip vertically.
    const xClipBox: HTMLDivElement = document.createElement("div");
    xClipBox.style.overflowX = "clip";
    xClipBox.style.overflowY = "visible";
    const xChild: HTMLButtonElement = document.createElement("button");
    xClipBox.appendChild(xChild);
    document.body.appendChild(xClipBox);

    placeAt(xClipBox, { left: 100, top: 100, width: 300, height: 200 });
    // Vertically outside (above), horizontally inside -> NOT clipped.
    placeAt(xChild, { left: 150, top: 20, width: 80, height: 30 });
    expect(isReferenceClippedByAncestor(xChild)).toBe(false);
    // Horizontally outside (past right edge) -> clipped.
    placeAt(xChild, { left: 420, top: 150, width: 80, height: 30 });
    expect(isReferenceClippedByAncestor(xChild)).toBe(true);
    xClipBox.remove();

    // 2. Axis-specific clipping: overflow-y: clip does not clip horizontally.
    const yClipBox: HTMLDivElement = document.createElement("div");
    yClipBox.style.overflowX = "visible";
    yClipBox.style.overflowY = "clip";
    const yChild: HTMLButtonElement = document.createElement("button");
    yClipBox.appendChild(yChild);
    document.body.appendChild(yClipBox);

    placeAt(yClipBox, { left: 100, top: 100, width: 300, height: 200 });
    // Horizontally outside, vertically inside -> NOT clipped.
    placeAt(yChild, { left: 450, top: 150, width: 80, height: 30 });
    expect(isReferenceClippedByAncestor(yChild)).toBe(false);
    // Vertically outside -> clipped.
    placeAt(yChild, { left: 150, top: 320, width: 80, height: 30 });
    expect(isReferenceClippedByAncestor(yChild)).toBe(true);
    yClipBox.remove();

    // 3. position: fixed escapes an overflow: hidden ancestor without transform.
    const plainClipBox: HTMLDivElement = document.createElement("div");
    plainClipBox.style.overflow = "hidden";
    const fixedBtn: HTMLButtonElement = document.createElement("button");
    fixedBtn.style.position = "fixed";
    plainClipBox.appendChild(fixedBtn);
    document.body.appendChild(plainClipBox);

    placeAt(plainClipBox, { left: 0, top: 0, width: 300, height: 100 });
    placeAt(fixedBtn, { left: 50, top: 250, width: 80, height: 30 });
    expect(isReferenceClippedByAncestor(fixedBtn)).toBe(false);

    // Adding transform creates a fixed containing block, so it now clips.
    plainClipBox.style.transform = "translateZ(0)";
    expect(isReferenceClippedByAncestor(fixedBtn)).toBe(true);
    plainClipBox.remove();

    // 4. Scrollable fullscreenElement acts as viewport root, not clipping ancestor.
    const fullscreenRoot: HTMLDivElement = document.createElement("div");
    fullscreenRoot.style.overflow = "auto";
    const fsChild: HTMLButtonElement = document.createElement("button");
    fullscreenRoot.appendChild(fsChild);
    document.body.appendChild(fullscreenRoot);

    placeAt(fullscreenRoot, { left: 0, top: 0, width: 1280, height: 640 });
    placeAt(fsChild, { left: 100, top: -60, width: 80, height: 30 });

    Object.defineProperty(document, "fullscreenElement", {
      configurable: true,
      get: (): Element | null => {
        return fullscreenRoot;
      },
    });

    try {
      expect(isReferenceClippedByAncestor(fsChild)).toBe(false);
    } finally {
      Reflect.deleteProperty(document, "fullscreenElement");
      fullscreenRoot.remove();
    }
  });

  test("getClipBoxesAround: the boxes that cut off what overflows them, innermost first, on the axes they do - an element's own only when asked (#13602)", () => {
    const outer: HTMLDivElement = document.createElement("div");
    outer.style.overflow = "hidden";
    const inner: HTMLDivElement = document.createElement("div");
    inner.style.overflowY = "auto";
    const element: HTMLDivElement = document.createElement("div");
    element.style.overflowX = "clip";
    const plain: HTMLDivElement = document.createElement("div");

    outer.appendChild(inner);
    inner.appendChild(plain);
    plain.appendChild(element);
    document.body.appendChild(outer);

    placeAt(outer, { left: 0, top: 0, width: 800, height: 600 });
    placeAt(inner, { left: 10, top: 64, width: 700, height: 500 });
    placeAt(element, { left: 20, top: 100, width: 300, height: 200 });

    try {
      // A box that cuts off nothing (`plain`) is not among them.
      expect(getClipBoxesAround(element, false)).toEqual([
        {
          left: 10,
          top: 64,
          right: 710,
          bottom: 564,
          clipsX: false,
          clipsY: true,
        },
        {
          left: 0,
          top: 0,
          right: 800,
          bottom: 600,
          clipsX: true,
          clipsY: true,
        },
      ]);
      // Its own, for what is drawn inside it: sideways only.
      expect(getClipBoxesAround(element, true)[0]).toEqual({
        left: 20,
        top: 100,
        right: 320,
        bottom: 300,
        clipsX: true,
        clipsY: false,
      });
      expect(getClipBoxesAround(element, true)).toHaveLength(3);

      // A fixed box escapes those around it that are no containing block of it.
      plain.style.position = "fixed";

      expect(getClipBoxesAround(element, false)).toEqual([]);

      // A transform makes `inner` its containing block: it cuts it off again, and `outer` with it.
      inner.style.transform = "translateZ(0)";

      expect(getClipBoxesAround(element, false)).toHaveLength(2);
    } finally {
      outer.remove();
    }
  });

  test("stays visible inside a scrollable fullscreen element while the menu remains in view, and hides once the menu scrolls out", async () => {
    menuHeight = 240;

    function FullscreenMenu(): ReactElement {
      const [isOpen, setIsOpen] = useState<boolean>(false);
      const triggerRef: RefObject<HTMLButtonElement> =
        useRef<HTMLButtonElement>(null);

      return (
        <div data-testid="fs-root" style={{ overflow: "auto" }}>
          <button
            ref={triggerRef}
            type="button"
            onClick={() => {
              setIsOpen(true);
            }}
          >
            Columns
          </button>
          {isOpen ? (
            <LayeredPopover anchorRef={triggerRef} onClose={() => {}}>
              <div data-testid="menu">
                <button type="button">Time</button>
              </div>
            </LayeredPopover>
          ) : null}
        </div>
      );
    }

    render(<FullscreenMenu />);
    const fsRoot: HTMLElement = screen.getByTestId("fs-root");
    placeAt(fsRoot, { left: 0, top: 0, width: WINDOW_WIDTH, height: 500 });
    placeAt(trigger(), { left: 100, top: 80, width: 120, height: 32 });

    Object.defineProperty(document, "fullscreenElement", {
      configurable: true,
      get: (): Element | null => {
        return fsRoot;
      },
    });

    try {
      fireEvent.click(trigger());
      await placed();

      const layer: HTMLElement = layerOf(screen.getByTestId("menu"));
      expect(layer.parentElement).toBe(fsRoot);

      // Scroll trigger above fullscreen root top (-100..-68), menu still in view (-64..+176).
      placeAt(trigger(), { left: 100, top: -100, width: 120, height: 32 });
      fireEvent.scroll(fsRoot);
      await placed();

      expect(layer).not.toHaveAttribute("data-popper-reference-hidden");

      // Scroll far enough that menu also leaves fullscreen root (-400..-124).
      placeAt(trigger(), { left: 100, top: -400, width: 120, height: 32 });
      fireEvent.scroll(fsRoot);
      await placed();

      expect(layer).toHaveAttribute("data-popper-reference-hidden");
    } finally {
      Reflect.deleteProperty(document, "fullscreenElement");
    }
  });
});

describe("LayeredPopover - the keyboard goes through it as if it sat after its control", () => {
  test("Tab on the control goes to its first, then its next, then on from the control", () => {
    openMenu();

    act(() => {
      trigger().focus();
    });

    expect(pressTab()).toBe(false);
    expect(screen.getByRole("button", { name: "Time" })).toHaveFocus();

    expect(pressTab()).toBe(false);
    expect(screen.getByRole("button", { name: "Service" })).toHaveFocus();

    // Past its last: back on the control, the browser's own Tab moves on.
    expect(pressTab()).toBe(true);
    expect(trigger()).toHaveFocus();
    expect(screen.queryByTestId("menu")).toBeNull();
  });

  test("Shift+Tab on its first goes back to the control, and it stays open", () => {
    openMenu();

    act(() => {
      trigger().focus();
    });
    pressTab();

    expect(pressTab({ shiftKey: true })).toBe(false);
    expect(trigger()).toHaveFocus();
    expect(screen.getByTestId("menu")).toBeInTheDocument();
  });

  test("from an item reached with the arrows (out of the Tab order), Tab goes on from the control", () => {
    openMenu({
      content: (
        <div data-testid="menu" role="menu">
          <button type="button" role="menuitemradio" tabIndex={-1}>
            Flat JSON
          </button>
          <button type="button" role="menuitemradio" tabIndex={-1}>
            Nested JSON
          </button>
        </div>
      ),
    });

    act(() => {
      screen.getByRole("menuitemradio", { name: "Nested JSON" }).focus();
    });

    expect(pressTab()).toBe(true);
    expect(trigger()).toHaveFocus();
    expect(screen.queryByTestId("menu")).toBeNull();
  });

  test("Tab is answered before the menu's own keys: a menu that closes on Tab has handed the focus back already", () => {
    const seenFocus: Array<Element | null> = [];

    openMenu({
      content: (
        <div
          data-testid="menu"
          onKeyDown={(event: React.KeyboardEvent) => {
            if (event.key === "Tab") {
              seenFocus.push(document.activeElement);
            }
          }}
        >
          <button type="button">Time</button>
        </div>
      ),
    });

    act(() => {
      screen.getByRole("button", { name: "Time" }).focus();
    });
    pressTab();

    expect(seenFocus).toEqual([trigger()]);
  });

  /*
   * The browser's own Tab goes through a date's month, day and year before
   * it leaves the field, and nothing but the browser knows which one it is
   * on (jsdom has none). Taken from it, a date typed "1, Tab, 5, Tab, 2026"
   * went into the field after it.
   */
  describe("a date's field in it", () => {
    const DATES: ReactElement = (
      <div data-testid="menu">
        <button type="button">Operator</button>
        <input type="date" aria-label="From" />
        <button type="button">Until</button>
      </div>
    );

    test.each([
      ["Tab", { shiftKey: false }],
      ["Shift+Tab", { shiftKey: true }],
    ])(
      "%s in it is the browser's, in a dialog too, which leaves the focus where it is",
      (_key: string, options: { shiftKey: boolean }) => {
        render(
          <Modal title="Add devices" onClose={() => {}}>
            <MenuControl content={DATES} />
          </Modal>,
        );
        fireEvent.click(trigger());

        const from: HTMLElement = screen.getByLabelText("From");

        act(() => {
          from.focus();
        });

        // Not prevented: the browser goes on to its next part, or out of it.
        expect(pressTab(options)).toBe(true);
        expect(from).toHaveFocus();
        expect(screen.getByTestId("menu")).toBeInTheDocument();
      },
    );

    describe("and the page", () => {
      const heardOnThePage: Array<string> = [];
      const listener: (event: KeyboardEvent) => void = (
        event: KeyboardEvent,
      ): void => {
        heardOnThePage.push(event.key);
      };

      beforeEach(() => {
        heardOnThePage.length = 0;
        document.addEventListener("keydown", listener);
      });

      afterEach(() => {
        document.removeEventListener("keydown", listener);
      });

      test("does not hear that Tab, which the menu's own keys do, and hears the next key as ever", () => {
        const heardInTheMenu: Array<string> = [];

        openMenu({
          content: (
            <div
              data-testid="menu"
              onKeyDown={(event: React.KeyboardEvent) => {
                heardInTheMenu.push(event.key);
              }}
            >
              <input type="date" aria-label="From" />
              <button type="button">Until</button>
            </div>
          ),
        });
        act(() => {
          screen.getByLabelText("From").focus();
        });
        pressTab();
        fireEvent.keyDown(screen.getByLabelText("From"), { key: "F4" });

        expect(heardInTheMenu).toEqual(["Tab", "F4"]);
        expect(heardOnThePage).toEqual(["F4"]);
      });

      test("hears the next key when the field kept that Tab to itself, too", () => {
        openMenu({ content: DATES });

        const from: HTMLElement = screen.getByLabelText("From");

        from.addEventListener("keydown", (event: KeyboardEvent): void => {
          if (event.key === "Tab") {
            event.stopPropagation();
          }
        });
        act(() => {
          from.focus();
        });
        pressTab();
        fireEvent.keyDown(from, { key: "F4" });

        expect(heardOnThePage).toEqual(["F4"]);
      });
    });

    test("as the last thing in it, Tab goes on from the control, as from anything else", () => {
      openMenu({
        content: (
          <div data-testid="menu">
            <input type="date" aria-label="From" />
          </div>
        ),
      });
      act(() => {
        screen.getByLabelText("From").focus();
      });

      expect(pressTab()).toBe(true);
      expect(trigger()).toHaveFocus();
      expect(screen.queryByTestId("menu")).toBeNull();
    });
  });

  test("the focus leaving it for the rest of the page closes it", () => {
    const onClose: MockFunction = getJestMockFunction();
    openMenu({ onClose: onClose as () => void });

    act(() => {
      screen.getByRole("button", { name: "Time" }).focus();
    });
    act(() => {
      screen.getByRole("button", { name: "After the control" }).focus();
    });

    expect(screen.queryByTestId("menu")).toBeNull();
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe("LayeredPopover - Escape", () => {
  test("closes it, hands the focus back to its control, and is spent there", () => {
    const pageEscape: MockFunction = getJestMockFunction();
    const listener: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (event.key === "Escape") {
        pageEscape();
      }
    };
    document.addEventListener("keydown", listener);

    try {
      openMenu();
      act(() => {
        screen.getByRole("button", { name: "Service" }).focus();
      });

      fireEvent.keyDown(screen.getByRole("button", { name: "Service" }), {
        key: "Escape",
      });

      expect(screen.queryByTestId("menu")).toBeNull();
      expect(trigger()).toHaveFocus();
      // The logs explorer closes a log's details on a page Escape: not this one.
      expect(pageEscape).not.toHaveBeenCalled();
    } finally {
      document.removeEventListener("keydown", listener);
    }
  });

  test("with the focus nowhere (a menu opened with the mouse in Safari), it still closes, and the control takes the focus", () => {
    openMenu();
    act(() => {
      (document.activeElement as HTMLElement | null)?.blur();
    });

    fireEvent.keyDown(document.body, { key: "Escape" });

    expect(screen.queryByTestId("menu")).toBeNull();
    expect(trigger()).toHaveFocus();
  });

  test("a list open inside it closes first, on its own Escape", () => {
    openMenu({
      content: (
        <div data-testid="menu">
          <input aria-label="Pick" aria-expanded="true" role="combobox" />
        </div>
      ),
    });

    fireEvent.keyDown(screen.getByRole("combobox"), { key: "Escape" });

    expect(screen.getByTestId("menu")).toBeInTheDocument();
  });

  test("inside a dialog, Escape closes the menu and leaves the dialog open", () => {
    const onDialogClose: MockFunction = getJestMockFunction();

    render(
      <Modal title="Edit dashboard" onClose={onDialogClose as () => void}>
        <MenuControl />
      </Modal>,
    );
    fireEvent.click(trigger());
    act(() => {
      screen.getByRole("button", { name: "Time" }).focus();
    });

    fireEvent.keyDown(screen.getByRole("button", { name: "Time" }), {
      key: "Escape",
    });

    expect(screen.queryByTestId("menu")).toBeNull();
    expect(onDialogClose).not.toHaveBeenCalled();
    expect(trigger()).toHaveFocus();
  });

  test("a dialog opened over it hears its own Escape", () => {
    const onDialogClose: MockFunction = getJestMockFunction();

    render(
      <div>
        <MenuControl />
        <Modal title="Save view" onClose={onDialogClose as () => void}>
          <input aria-label="Name" />
        </Modal>
      </div>,
    );
    fireEvent.click(trigger());

    fireEvent.keyDown(screen.getByRole("textbox", { name: "Name" }), {
      key: "Escape",
    });

    expect(onDialogClose).toHaveBeenCalledTimes(1);
  });
});

describe("LayeredPopover - a press", () => {
  test("outside it and its control closes it, and is not also a press on a dialog's backdrop", () => {
    const onClose: MockFunction = getJestMockFunction();
    render(
      <div>
        <p>Elsewhere</p>
        <MenuControl onClose={onClose as () => void} />
      </div>,
    );
    fireEvent.click(trigger());

    const press: MouseEvent = new MouseEvent("mousedown", {
      bubbles: true,
      cancelable: true,
    });

    act(() => {
      screen.getByText("Elsewhere").dispatchEvent(press);
    });

    expect(screen.queryByTestId("menu")).toBeNull();
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(wasPressConsumedByAnAnchoredPopup(press)).toBe(true);
  });

  test("inside it, or on its control, does not close it", () => {
    openMenu();

    fireEvent.mouseDown(screen.getByRole("button", { name: "Time" }));
    fireEvent.mouseDown(trigger());

    expect(screen.getByTestId("menu")).toBeInTheDocument();
  });

  test("inside it is a press inside whatever holds its control", () => {
    function Panel(): ReactElement {
      const { ref, isComponentVisible } = useComponentOutsideClick(true);

      return (
        <div ref={ref}>
          {isComponentVisible ? <MenuControl /> : <p>Closed</p>}
        </div>
      );
    }

    render(<Panel />);
    fireEvent.click(trigger());

    const item: HTMLElement = screen.getByRole("button", { name: "Time" });
    fireEvent.mouseDown(item);
    fireEvent.click(item);

    expect(screen.queryByText("Closed")).toBeNull();
    expect(screen.getByTestId("menu")).toBeInTheDocument();
  });

  test("in a tooltip drawn from something in it is a press inside it", async () => {
    openMenu({
      content: (
        <div data-testid="menu">
          <Tooltip richContent={<a href="/docs/columns">About columns</a>}>
            <button type="button">Time</button>
          </Tooltip>
        </div>
      ),
    });

    fireEvent.mouseEnter(screen.getByRole("button", { name: "Time" }));
    await settle();
    fireEvent.mouseDown(screen.getByRole("link", { name: "About columns" }));

    expect(screen.getByTestId("menu")).toBeInTheDocument();
  });

  test("a click on an item reaches the control's own handlers, not a row behind it as a click on the row's own elements", () => {
    const rowClick: MockFunction = getJestMockFunction();

    render(
      <div
        data-testid="row"
        onClick={(event: React.MouseEvent<HTMLDivElement>) => {
          // A row opens only on a click on its own elements (RowClick).
          if (event.currentTarget.contains(event.target as Node)) {
            rowClick();
          }
        }}
      >
        <MenuControl />
      </div>,
    );
    fireEvent.click(trigger());
    rowClick.mockClear();

    fireEvent.click(screen.getByRole("button", { name: "Time" }));

    expect(rowClick).not.toHaveBeenCalled();
  });

  test("one gesture that both presses outside and takes the focus out asks it to close once", () => {
    const onClose: MockFunction = getJestMockFunction();
    openMenu({ onClose: onClose as () => void });
    act(() => {
      screen.getByRole("button", { name: "Time" }).focus();
    });

    const outside: HTMLElement = screen.getByRole("button", {
      name: "After the control",
    });

    fireEvent.mouseDown(outside);
    act(() => {
      outside.focus();
    });

    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

/*
 * A menu may hold a control that opens a menu of its own: a date filter's
 * popover, the calendar of its field (#22133). The second is drawn on the
 * layer too, beside the first and not inside it, so what is in it has to be
 * known as inside the first: the focus going to a day in the calendar closed
 * the filter around it.
 */
describe("LayeredPopover - one opened from something in another", () => {
  function DateMenu(props: {
    hasNothingAfter?: boolean | undefined;
  }): ReactElement {
    const [isOpen, setIsOpen] = useState<boolean>(false);
    const fromRef: RefObject<HTMLButtonElement> =
      useRef<HTMLButtonElement>(null);

    return (
      <div data-testid="menu">
        <button
          ref={fromRef}
          type="button"
          aria-expanded={isOpen}
          onClick={() => {
            setIsOpen(!isOpen);
          }}
        >
          From
        </button>
        {isOpen ? (
          <LayeredPopover
            anchorRef={fromRef}
            onClose={() => {
              setIsOpen(false);
            }}
          >
            <div data-testid="calendar">
              <button type="button">Monday</button>
              <button type="button">Tuesday</button>
            </div>
          </LayeredPopover>
        ) : null}
        {props.hasNothingAfter ? null : <button type="button">Until</button>}
      </div>
    );
  }

  function button(name: string): HTMLElement {
    return screen.getByRole("button", { name: name });
  }

  // Both open, the focus on the one named.
  function openBoth(props: {
    focusOn: string;
    hasNothingAfter?: boolean | undefined;
    onClose?: (reason: LayeredPopoverCloseReason) => void;
  }): void {
    openMenu({
      content: <DateMenu hasNothingAfter={props.hasNothingAfter} />,
      onClose: props.onClose,
    });
    act(() => {
      button("From").focus();
    });
    fireEvent.click(button("From"));
    act(() => {
      button(props.focusOn).focus();
    });
  }

  function isOpen(testId: "menu" | "calendar"): boolean {
    return screen.queryByTestId(testId) !== null;
  }

  test("the focus going into it, and a press in it, leave the one around it open", () => {
    openBoth({ focusOn: "Monday" });

    expect(isOpen("menu")).toBe(true);
    expect(isOpen("calendar")).toBe(true);

    fireEvent.mouseDown(button("Tuesday"));

    expect(isOpen("menu")).toBe(true);
    expect(isOpen("calendar")).toBe(true);
  });

  test("Escape closes the one on top, then the one around it, the focus going back the way it came", () => {
    openBoth({ focusOn: "Tuesday" });

    fireEvent.keyDown(button("Tuesday"), { key: "Escape" });

    expect(isOpen("calendar")).toBe(false);
    expect(isOpen("menu")).toBe(true);
    expect(button("From")).toHaveFocus();

    fireEvent.keyDown(button("From"), { key: "Escape" });

    expect(isOpen("menu")).toBe(false);
    expect(trigger()).toHaveFocus();
  });

  test("so it does with the focus elsewhere in the one around it, where it stays", () => {
    openBoth({ focusOn: "Until" });

    fireEvent.keyDown(button("Until"), { key: "Escape" });

    expect(isOpen("calendar")).toBe(false);
    expect(isOpen("menu")).toBe(true);
    expect(button("Until")).toHaveFocus();
  });

  test("so it does with the focus nowhere (both opened with the mouse in Safari)", () => {
    openMenu({ content: <DateMenu /> });
    fireEvent.click(button("From"));

    expect(document.body).toHaveFocus();

    fireEvent.keyDown(document.body, { key: "Escape" });

    expect(isOpen("calendar")).toBe(false);
    expect(isOpen("menu")).toBe(true);
    expect(button("From")).toHaveFocus();
  });

  test("in a dialog, each Escape closes one of them, and the dialog last", () => {
    const onDialogClose: MockFunction = getJestMockFunction();

    render(
      <Modal title="Add devices" onClose={onDialogClose as () => void}>
        <MenuControl content={<DateMenu />} />
      </Modal>,
    );
    fireEvent.click(trigger());
    fireEvent.click(button("From"));
    act(() => {
      button("Monday").focus();
    });

    fireEvent.keyDown(button("Monday"), { key: "Escape" });

    expect(isOpen("calendar")).toBe(false);
    expect(isOpen("menu")).toBe(true);
    expect(onDialogClose).not.toHaveBeenCalled();

    fireEvent.keyDown(button("From"), { key: "Escape" });

    expect(isOpen("menu")).toBe(false);
    expect(onDialogClose).not.toHaveBeenCalled();
    expect(trigger()).toHaveFocus();

    fireEvent.keyDown(trigger(), { key: "Escape" });

    expect(onDialogClose).toHaveBeenCalledTimes(1);
  });

  test("Tab on its control goes into it, and Shift+Tab on its first back to that control", () => {
    openBoth({ focusOn: "From" });

    expect(pressTab()).toBe(false);
    expect(button("Monday")).toHaveFocus();

    expect(pressTab({ shiftKey: true })).toBe(false);
    expect(button("From")).toHaveFocus();
    expect(isOpen("calendar")).toBe(true);
  });

  test("Tab past its last closes it alone, and goes on to what comes after its control", () => {
    openBoth({ focusOn: "Tuesday" });

    expect(pressTab()).toBe(false);

    expect(isOpen("calendar")).toBe(false);
    expect(isOpen("menu")).toBe(true);
    expect(button("Until")).toHaveFocus();
  });

  test("with nothing after its control, Tab past its last goes on from the control of the one around it, both closed", () => {
    openBoth({ focusOn: "Tuesday", hasNothingAfter: true });

    // The browser's own Tab moves on from there.
    expect(pressTab()).toBe(true);

    expect(isOpen("calendar")).toBe(false);
    expect(isOpen("menu")).toBe(false);
    expect(trigger()).toHaveFocus();
  });

  test("the focus leaving both closes both", () => {
    const onClose: MockFunction = getJestMockFunction();
    openBoth({
      focusOn: "Tuesday",
      onClose: onClose as (reason: LayeredPopoverCloseReason) => void,
    });

    act(() => {
      button("After the control").focus();
    });

    expect(isOpen("calendar")).toBe(false);
    expect(isOpen("menu")).toBe(false);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

/*
 * Most owners only close. One that holds something not applied yet - a
 * filter's typed value (#22133) - takes Escape for "never mind", and the
 * others for "done".
 */
describe("LayeredPopover - says what closed it", () => {
  function reasonAfter(close: () => void): Array<unknown> {
    const onClose: MockFunction = getJestMockFunction();
    openMenu({
      onClose: onClose as (reason: LayeredPopoverCloseReason) => void,
    });
    act(() => {
      screen.getByRole("button", { name: "Service" }).focus();
    });
    close();

    expect(screen.queryByTestId("menu")).toBeNull();

    return onClose.mock.calls.flat();
  }

  test("Escape", () => {
    expect(
      reasonAfter(() => {
        fireEvent.keyDown(document.activeElement!, { key: "Escape" });
      }),
    ).toEqual(["escape"]);
  });

  test("a press outside it", () => {
    expect(
      reasonAfter(() => {
        fireEvent.mouseDown(document.body);
      }),
    ).toEqual(["press-outside"]);
  });

  test("the focus leaving it, by Tab past its last or for elsewhere on the page", () => {
    expect(
      reasonAfter(() => {
        pressTab();
      }),
    ).toEqual(["focus-left"]);

    cleanup();

    expect(
      reasonAfter(() => {
        act(() => {
          screen.getByRole("button", { name: "After the control" }).focus();
        });
      }),
    ).toEqual(["focus-left"]);
  });
});

/*
 * The popup of a field (#9909): a search's suggestions. The field keeps the
 * focus, its own keys and a press, as it did while the popup was drawn in
 * place, so the harness's search does what the explorers' does: it shows
 * the list while it has the focus, its Escape closes it, and a press
 * outside the search and the list (isInsideComponent) closes it.
 */
interface FieldProps {
  boxStyle?: React.CSSProperties | undefined;
  onFieldEscape?: (() => void) | undefined;
}

function SearchWithSuggestions(props: FieldProps): ReactElement {
  const searchRef: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);
  const [isOpen, setIsOpen] = useState<boolean>(false);

  React.useEffect(() => {
    const onPress: (event: MouseEvent) => void = (event: MouseEvent): void => {
      if (!isInsideComponent(searchRef.current, event.target)) {
        setIsOpen(false);
      }
    };

    document.addEventListener("mousedown", onPress);

    return () => {
      document.removeEventListener("mousedown", onPress);
    };
  }, []);

  return (
    <div data-testid="drawer" style={props.boxStyle}>
      <div ref={searchRef} data-testid="search">
        <input
          aria-label="Search"
          onFocus={() => {
            setIsOpen(true);
          }}
          onBlur={() => {
            setIsOpen(false);
          }}
          onKeyDown={(event: React.KeyboardEvent) => {
            if (event.key === "Escape") {
              props.onFieldEscape?.();
              setIsOpen(false);
            }
          }}
        />
        <button type="button">Clear search</button>
      </div>
      {isOpen ? (
        <LayeredPopover
          anchorRef={searchRef}
          isFieldPopup={true}
          dataTestId="suggestions-layer"
        >
          <div
            data-testid="suggestions"
            className={LAYERED_POPOVER_AS_WIDE_AS_ANCHOR_CLASS_NAME}
          >
            <button
              type="button"
              onMouseDown={(event: React.MouseEvent) => {
                event.preventDefault();
              }}
            >
              service
            </button>
            <p>+3 more...</p>
          </div>
        </LayeredPopover>
      ) : null}
      <button type="button">After the search</button>
    </div>
  );
}

function searchInput(): HTMLElement {
  return screen.getByRole("textbox", { name: "Search" });
}

function openSuggestions(props: FieldProps = {}): HTMLElement {
  render(<SearchWithSuggestions {...props} />);
  act(() => {
    searchInput().focus();
  });

  return screen.getByTestId("suggestions");
}

describe("LayeredPopover - the popup of a field (isFieldPopup)", () => {
  test.each([
    ["a drawer's scrolling body", { overflowY: "auto" }],
    ["a card that hides what runs past it", { overflow: "hidden" }],
  ] as Array<[string, React.CSSProperties]>)(
    "opened in %s, it is drawn on the body, against its field, as a menu is",
    (_name: string, style: React.CSSProperties) => {
      const list: HTMLElement = openSuggestions({ boxStyle: style });
      const layer: HTMLElement = layerOf(list);

      expect(screen.getByTestId("drawer")).not.toContainElement(list);
      expect(layer.parentElement).toBe(document.body);
      expect(layer).toHaveAttribute("data-testid", "suggestions-layer");
      expect(
        (layer as HTMLElement & { _tippy?: { reference: Element } })._tippy
          ?.reference,
      ).toBe(screen.getByTestId("search"));
      expect(layer).toHaveAttribute("data-popper-placement", "bottom-start");
    },
  );

  test("the field keeps the focus: it is never moved into the list", () => {
    openSuggestions();

    expect(searchInput()).toHaveFocus();
  });

  test("Tab in the field is the browser's, on to its Clear button - never into the list", () => {
    openSuggestions();

    // Not prevented: the browser moves on from the field as it did before.
    expect(pressTab()).toBe(true);
    expect(screen.getByRole("button", { name: "service" })).not.toHaveFocus();
  });

  test("Escape is the field's: its own handler closes the list, and the page still hears it", () => {
    const fieldEscape: MockFunction = getJestMockFunction();
    const pageEscape: MockFunction = getJestMockFunction();
    const listener: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (event.key === "Escape") {
        pageEscape();
      }
    };
    document.addEventListener("keydown", listener);

    try {
      openSuggestions({ onFieldEscape: fieldEscape as () => void });

      const isLeftToTheBrowser: boolean = fireEvent.keyDown(searchInput(), {
        key: "Escape",
      });

      expect(isLeftToTheBrowser).toBe(true);
      expect(fieldEscape).toHaveBeenCalledTimes(1);
      expect(pageEscape).toHaveBeenCalledTimes(1);
      expect(screen.queryByTestId("suggestions")).toBeNull();
      expect(searchInput()).toHaveFocus();
    } finally {
      document.removeEventListener("keydown", listener);
    }
  });

  test("a press on it keeps the field's focus, and is a press inside the field's owner", () => {
    openSuggestions();

    const item: HTMLElement = screen.getByRole("button", { name: "service" });

    expect(isInsideComponent(screen.getByTestId("search"), item)).toBe(true);
    // Spent on the item, which keeps the focus in the field.
    expect(fireEvent.mouseDown(item)).toBe(false);
    // A press on its words, not an item, is inside too: the list stays.
    fireEvent.mouseDown(screen.getByText("+3 more..."));

    expect(screen.getByTestId("suggestions")).toBeInTheDocument();
    expect(searchInput()).toHaveFocus();
  });

  test("a press outside is the owner's to answer, and is never spent on the list", () => {
    render(
      <div>
        <p>Elsewhere</p>
        <SearchWithSuggestions />
      </div>,
    );
    act(() => {
      searchInput().focus();
    });

    const press: MouseEvent = new MouseEvent("mousedown", {
      bubbles: true,
      cancelable: true,
    });

    act(() => {
      screen.getByText("Elsewhere").dispatchEvent(press);
    });

    // The owner closed it; a dialog's backdrop behind it still hears the press.
    expect(screen.queryByTestId("suggestions")).toBeNull();
    expect(wasPressConsumedByAnAnchoredPopup(press)).toBe(false);
  });

  test("the field losing the focus is its owner's to answer: the layer asks nothing", () => {
    openSuggestions();

    act(() => {
      screen.getByRole("button", { name: "After the search" }).focus();
    });

    expect(screen.queryByTestId("suggestions")).toBeNull();
  });

  test("inside a dialog, Escape in the field closes the list and leaves the dialog to its own Escape", () => {
    const onDialogClose: MockFunction = getJestMockFunction();

    render(
      <Modal title="Investigate" onClose={onDialogClose as () => void}>
        <SearchWithSuggestions />
      </Modal>,
    );
    act(() => {
      searchInput().focus();
    });

    fireEvent.keyDown(searchInput(), { key: "Escape" });

    expect(screen.queryByTestId("suggestions")).toBeNull();
  });

  test("it is as wide as its field: the field's width is on the layer", () => {
    render(<SearchWithSuggestions />);
    screen.getByTestId("search").getBoundingClientRect = (): DOMRect => {
      return {
        x: 10,
        y: 10,
        left: 10,
        top: 10,
        width: 480,
        height: 36,
        right: 490,
        bottom: 46,
        toJSON: (): string => {
          return "";
        },
      } as DOMRect;
    };
    act(() => {
      searchInput().focus();
    });

    const list: HTMLElement = screen.getByTestId("suggestions");

    expect(
      layerOf(list).style.getPropertyValue(
        LAYERED_POPOVER_ANCHOR_WIDTH_PROPERTY,
      ),
    ).toBe("480px");
    expect(list).toHaveClass(LAYERED_POPOVER_AS_WIDE_AS_ANCHOR_CLASS_NAME);
  });
});

describe("the tooltip layer, shown full screen", () => {
  test("is the part of the page shown full screen when it holds the trigger, else the body", () => {
    render(
      <div data-testid="canvas">
        <button type="button">Inside</button>
      </div>,
    );

    const canvas: HTMLElement = screen.getByTestId("canvas");
    const inside: HTMLElement = screen.getByRole("button", { name: "Inside" });
    const outside: HTMLElement = document.createElement("button");
    document.body.appendChild(outside);

    Object.defineProperty(document, "fullscreenElement", {
      configurable: true,
      get: (): Element | null => {
        return canvas;
      },
    });

    try {
      expect(getTooltipLayer(inside)).toBe(canvas);
      expect(getTooltipLayer(outside)).toBe(document.body);
      // The full-screen element itself draws on the body as before.
      expect(getTooltipLayer(canvas)).toBe(document.body);
    } finally {
      Reflect.deleteProperty(document, "fullscreenElement");
      outside.remove();
    }

    expect(getTooltipLayer(inside)).toBe(document.body);
  });
});
