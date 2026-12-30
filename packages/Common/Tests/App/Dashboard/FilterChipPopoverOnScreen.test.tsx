import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import FilterChipDateRange from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDateRange";
import FilterChipDropdown from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdown";
import { FILTER_CHIP_POPOVER_SCREEN_MARGIN_PX } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipPopover";
import FilterChipValueInput from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipValueInput";
import IconProp from "../../../Types/Icon/IconProp";
import { LAYERED_POPOVER_CLASS_NAME } from "../../../UI/Components/Tooltip/LayeredPopover";

/*
 * AN OPEN CHIP'S POPOVER STAYS ON THE SCREEN.
 *
 * A popover hangs from its chip's start edge. On a 390px phone the second
 * chip of On-Call Schedules - Labels, beside Owner - starts 207px from the
 * screen's left, and its 288px popover ran past the screen's right edge:
 * the whole page scrolled sideways, the search box half off the screen.
 * Every kind of chip (a list, a date, a typed value) draws its popover on
 * the page's body, against the window (FilterChipPopover, LayeredPopover),
 * slid along until it keeps the page's 16px margin. The layer's own suite
 * covers the rest of its placing: above the chip where there is no room
 * under it, and again as it grows. jsdom lays nothing out, so the boxes are
 * given here; the OwnerFilters offline suite measures them in a browser.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
      };
    },
  };
});

const PHONE_WIDTH: number = 390;
const PHONE_HEIGHT: number = 844;
const POPOVER_WIDTH: number = 288;
const POPOVER_HEIGHT: number = 300;
const CHIP_WIDTH: number = 100;
const CHIP_TOP: number = 300;
const CHIP_HEIGHT: number = 26;

// Where the chip starts, from the screen's left.
let chipLeft: number = 207;

let restore: Array<() => void> = [];

function define(
  target: HTMLElement,
  property: string,
  descriptor: PropertyDescriptor,
): void {
  const original: PropertyDescriptor | undefined =
    Object.getOwnPropertyDescriptor(target, property);

  Object.defineProperty(target, property, {
    configurable: true,
    ...descriptor,
  });

  restore.push((): void => {
    if (original) {
      Object.defineProperty(target, property, original);
    } else {
      Reflect.deleteProperty(target, property);
    }
  });
}

// The popover, or the layer's element around it, which is as large.
function isPopover(element: HTMLElement): boolean {
  return (
    element.classList.contains(LAYERED_POPOVER_CLASS_NAME) ||
    element.getAttribute("role") === "dialog"
  );
}

beforeEach((): void => {
  chipLeft = 207;

  define(document.documentElement, "clientWidth", {
    get: (): number => {
      return PHONE_WIDTH;
    },
  });
  define(document.documentElement, "clientHeight", {
    get: (): number => {
      return PHONE_HEIGHT;
    },
  });
  define(HTMLElement.prototype, "offsetWidth", {
    get: function (this: HTMLElement): number {
      return isPopover(this) ? POPOVER_WIDTH : 0;
    },
  });
  define(HTMLElement.prototype, "offsetHeight", {
    get: function (this: HTMLElement): number {
      return isPopover(this) ? POPOVER_HEIGHT : 0;
    },
  });

  const realBox: () => DOMRect = HTMLElement.prototype.getBoundingClientRect;

  define(HTMLElement.prototype, "getBoundingClientRect", {
    writable: true,
    value: function (this: HTMLElement): DOMRect {
      // The chip's own button, which its popover hangs from.
      if (!this.matches('[data-testid="filter-chip"] > [aria-haspopup]')) {
        return realBox.call(this);
      }

      return {
        x: chipLeft,
        y: CHIP_TOP,
        left: chipLeft,
        top: CHIP_TOP,
        right: chipLeft + CHIP_WIDTH,
        bottom: CHIP_TOP + CHIP_HEIGHT,
        width: CHIP_WIDTH,
        height: CHIP_HEIGHT,
        toJSON: (): string => {
          return "";
        },
      } as DOMRect;
    },
  });
});

afterEach((): void => {
  cleanup();
  document.documentElement.removeAttribute("dir");

  for (const undo of restore.reverse()) {
    undo();
  }

  restore = [];
});

interface Chip {
  name: string;
  label: string;
  element: ReactElement;
}

const CHIPS: Array<Chip> = [
  {
    name: "a list chip (Labels)",
    label: "Labels",
    element: (
      <FilterChipDropdown
        label="Labels"
        emptyIcon={IconProp.Tag}
        options={[{ value: "night", label: "night-shift" }]}
        isMultiSelect={true}
        value={[]}
        onChange={(): void => {}}
      />
    ),
  },
  {
    name: "a date chip (Last Seen)",
    label: "Last Seen",
    element: (
      <FilterChipDateRange
        label="Last Seen"
        values={[]}
        operator="is"
        onChange={(): void => {}}
      />
    ),
  },
  {
    name: "a typed value chip (Ticket)",
    label: "Ticket",
    element: (
      <FilterChipValueInput
        label="Ticket"
        values={[]}
        operator="contains"
        valueType="text"
        onChange={(): void => {}}
      />
    ),
  },
];

type PlacedLayer = HTMLElement & {
  _tippy?: {
    popperInstance?: {
      state: { modifiersData: Record<string, { x: number; y: number }> };
    };
  };
};

// Draws the chip in a bar, opens it, and says where its popover starts.
function openAt(chip: Chip): { left: number; top: number } {
  render(<div data-testid="bar">{chip.element}</div>);
  fireEvent.click(screen.getByRole("button", { name: chip.label }));

  const popover: HTMLElement = screen.getByRole("dialog", { name: chip.label });
  const layer: PlacedLayer = popover.parentElement as PlacedLayer;

  // Over the page, where nothing around the bar cuts it off.
  expect(screen.getByTestId("bar")).not.toContainElement(popover);
  expect(layer.parentElement).toBe(document.body);

  const corner: { x: number; y: number } | undefined =
    layer._tippy?.popperInstance?.state.modifiersData["popperOffsets"];

  expect(corner).toBeDefined();

  return { left: corner!.x, top: corner!.y };
}

describe("an open chip's popover stays on the screen", () => {
  test("the page's own margin, 16px", () => {
    expect(FILTER_CHIP_POPOVER_SCREEN_MARGIN_PX).toBe(16);
  });

  test.each(CHIPS)(
    "$name, right of the bar on a 390px phone, moves left to keep the 16px margin",
    (chip: Chip) => {
      // 207 + 288 would end at 495: it ends at 374, 16px from the edge.
      expect(openAt(chip).left + POPOVER_WIDTH).toBe(PHONE_WIDTH - 16);
    },
  );

  test.each(CHIPS)(
    "$name that fits stays under its chip, 8px below it",
    (chip: Chip) => {
      chipLeft = 70;

      const { left, top }: { left: number; top: number } = openAt(chip);

      expect(left).toBe(70);
      expect(top).toBe(CHIP_TOP + CHIP_HEIGHT + 8);
    },
  );
});

/*
 * On a page read right to left (Persian) a popover hangs from its chip's
 * right edge and opens towards the left. On a 390px phone App Platforms'
 * Cloud Account chip ends 280px from the screen's left, and its 288px
 * popover reached past the screen's left edge: the page scrolled sideways
 * (the UI review of #6149).
 */
describe("an open chip's popover on a page read right to left", () => {
  beforeEach((): void => {
    document.documentElement.setAttribute("dir", "rtl");
  });

  test.each(CHIPS)(
    "$name, ending 280px from the left on a 390px phone, moves right to keep the 16px margin",
    (chip: Chip) => {
      // The chip spans 180 to 280: 280 - 288 would start at -8.
      chipLeft = 180;

      expect(openAt(chip).left).toBe(16);
    },
  );

  test.each(CHIPS)(
    "$name that fits hangs from its chip's right edge",
    (chip: Chip) => {
      // The chip spans 250 to 350: its popover starts at 62.
      chipLeft = 250;

      expect(openAt(chip).left).toBe(62);
    },
  );
});
