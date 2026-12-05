import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import i18next from "i18next";
import type { Mock } from "jest-mock";
import { initReactI18next } from "react-i18next";
import fs from "fs";
import path from "path";
import * as React from "react";
import {
  NETWORK_DEVICE_ROLE_ICONS,
  NetworkDeviceRoleIcon,
} from "../../../Types/NetworkDevice/NetworkDeviceRoleIcon";
import RoleIconPicker, {
  previewName,
  shapeOfFormValue,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/RoleIconPicker";
import {
  ROLE_ICON_GROUPS,
  ROLE_ICON_GROUP_LABELS,
  ROLE_ICON_LABELS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/RoleIconOptions";

/*
 * THE ICON FIELD OF A DEVICE ROLE (#12555), RENDERED.
 *
 * Settings > Device Roles: a role's icon is picked from a grid of the icons
 * the map can draw, grouped as a network engineer groups devices, with a
 * preview of the node as the map will draw it - the role's shape, its icon
 * and its name. Here: what the grid offers and how it is chosen from, by
 * pointer and by keyboard (one radio group, arrows move and choose, one tab
 * stop), how a choice is taken back, the icon a new role starts with, and
 * the words, in the reader's language.
 */

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

function readLocale(locale: string): Record<string, string> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, string>;
}

const EN: Record<string, string> = readLocale("en");
const DE: Record<string, string> = readLocale("de");

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      de: { translation: DE },
      en: { translation: EN },
    },
    interpolation: { escapeValue: false },
  });
});

beforeEach(async () => {
  await i18next.changeLanguage("en");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

interface PickerOptions {
  value?: string | null | undefined;
  roleName?: string | undefined;
  shape?: unknown;
  suggestsFromName?: boolean | undefined;
}

function renderPicker(options: PickerOptions = {}): {
  onChange: Mock<(value: string) => void>;
  rerender: (next: PickerOptions) => void;
} {
  const onChange: Mock<(value: string) => void> =
    jest.fn<(value: string) => void>();
  const element: (current: PickerOptions) => React.ReactElement = (
    current: PickerOptions,
  ): React.ReactElement => {
    return (
      <>
        <span id="icon-label">Icon</span>
        <span id="icon-help">Drawn inside the shape.</span>
        <RoleIconPicker
          value={current.value}
          onChange={onChange}
          roleName={current.roleName}
          shape={current.shape}
          suggestsFromName={current.suggestsFromName}
          ariaLabelledby="icon-label"
          ariaDescribedby="icon-help"
        />
      </>
    );
  };
  const result: ReturnType<typeof render> = render(element(options));
  return {
    onChange: onChange,
    rerender: (next: PickerOptions): void => {
      result.rerender(element(next));
    },
  };
}

function tile(icon: NetworkDeviceRoleIcon): HTMLElement {
  const found: HTMLElement | null = document.querySelector(
    `[data-role-icon-option="${icon}"]`,
  );
  expect(found).not.toBeNull();
  return found as HTMLElement;
}

function radios(): Array<HTMLElement> {
  return screen.getAllByRole("radio");
}

describe("what the grid offers", () => {
  test("every icon the map draws, once each, as radios in one group named by the field", () => {
    renderPicker();

    const group: HTMLElement = screen.getByRole("radiogroup");
    expect(group).toHaveAttribute("aria-labelledby", "icon-label");
    expect(group).toHaveAttribute("aria-describedby", "icon-help");
    expect(screen.getByRole("radiogroup", { name: "Icon" })).toBe(group);

    const offered: Array<string | null> = radios().map(
      (radio: HTMLElement): string | null => {
        return radio.getAttribute("data-role-icon-option");
      },
    );
    expect(offered).toEqual([...NETWORK_DEVICE_ROLE_ICONS]);
  });

  test("under the four headings, in the order the groups are listed", () => {
    renderPicker();

    const headings: Array<string> = ROLE_ICON_GROUPS.map(
      (group: { group: keyof typeof ROLE_ICON_GROUP_LABELS }): string => {
        return ROLE_ICON_GROUP_LABELS[group.group];
      },
    );
    expect(headings).toEqual([
      "Network",
      "Servers and storage",
      "Endpoints",
      "Power and building",
    ]);
    const group: HTMLElement = screen.getByRole("radiogroup");
    for (const heading of headings) {
      expect(within(group).getByText(heading)).toBeInTheDocument();
    }
  });

  test("each tile is named for its icon, aloud and on hover, and draws it", () => {
    renderPicker();

    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      const button: HTMLElement = tile(icon);
      expect(button).toHaveAttribute("aria-label", ROLE_ICON_LABELS[icon]);
      expect(button).toHaveAttribute("title", ROLE_ICON_LABELS[icon]);
      expect(button).toHaveAttribute("type", "button");
      expect(
        button.querySelector(`svg[data-role-icon="${icon}"]`),
      ).not.toBeNull();
    }
    expect(screen.getByRole("radio", { name: "Point of sale" })).toBe(
      tile("pos-terminal"),
    );
  });

  test("the icon inside a tile is a picture of its name, hidden from a screen reader", () => {
    renderPicker();

    const art: Element | null = tile("printer").querySelector("svg");
    expect(art).toHaveAttribute("aria-hidden", "true");
    expect(art).toHaveAttribute("focusable", "false");
  });

  test("a tile is big enough to hit with a finger", () => {
    renderPicker();

    expect(tile("router").className).toContain("h-10");
    expect(tile("router").className).toContain("w-10");
    expect(tile("router").className).toContain("[@media(pointer:coarse)]:h-11");
    expect(tile("router").className).toContain("[@media(pointer:coarse)]:w-11");
  });
});

describe("with nothing chosen", () => {
  test("it says so, and that the role is drawn as its shape alone, with nothing to remove", () => {
    renderPicker({ roleName: "Edge Box" });

    expect(screen.getByTestId("role-icon-picker-selected")).toHaveTextContent(
      "No icon",
    );
    expect(screen.getByText("Drawn as its shape alone.")).toBeInTheDocument();
    expect(screen.queryByTestId("role-icon-picker-clear")).toBeNull();
  });

  test("no tile is checked, and the first is the one tab stop", () => {
    renderPicker();

    for (const radio of radios()) {
      expect(radio).toHaveAttribute("aria-checked", "false");
    }
    const stops: Array<HTMLElement> = radios().filter(
      (radio: HTMLElement): boolean => {
        return radio.tabIndex === 0;
      },
    );
    expect(stops).toEqual([tile(NETWORK_DEVICE_ROLE_ICONS[0]!)]);
  });

  test("a value the map cannot draw is shown as no icon, never as a guess", () => {
    renderPicker({ value: "hologram" });

    expect(screen.getByTestId("role-icon-picker-selected")).toHaveTextContent(
      "No icon",
    );
    for (const radio of radios()) {
      expect(radio).toHaveAttribute("aria-checked", "false");
    }
  });
});

describe("choosing", () => {
  test("clicking a tile chooses its icon", () => {
    const { onChange } = renderPicker();

    fireEvent.click(tile("printer"));

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenCalledWith("printer");
  });

  test("the chosen icon is checked, named, and the only tab stop", () => {
    renderPicker({ value: "kiosk" });

    expect(screen.getByRole("radio", { name: "Kiosk" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    const checked: Array<HTMLElement> = radios().filter(
      (radio: HTMLElement): boolean => {
        return radio.getAttribute("aria-checked") === "true";
      },
    );
    expect(checked).toEqual([tile("kiosk")]);
    const stops: Array<HTMLElement> = radios().filter(
      (radio: HTMLElement): boolean => {
        return radio.tabIndex === 0;
      },
    );
    expect(stops).toEqual([tile("kiosk")]);
    expect(screen.getByTestId("role-icon-picker-selected")).toHaveTextContent(
      "Kiosk",
    );
    expect(screen.queryByText("Drawn as its shape alone.")).toBeNull();
  });

  test("a stored value in another case or with spaces around it is still the icon", () => {
    renderPicker({ value: "  Kiosk " });

    expect(tile("kiosk")).toHaveAttribute("aria-checked", "true");
  });

  test("Remove Icon takes the choice back, leaving the field empty", () => {
    const { onChange } = renderPicker({ value: "camera" });

    const remove: HTMLElement = screen.getByTestId("role-icon-picker-clear");
    expect(remove).toHaveTextContent("Remove Icon");
    fireEvent.click(remove);

    expect(onChange).toHaveBeenCalledWith("");
  });
});

describe("by keyboard", () => {
  test("the arrows move to the next or the previous icon and choose it, moving the focus with them", () => {
    const { onChange } = renderPicker({ value: "router" });

    tile("router").focus();
    fireEvent.keyDown(tile("router"), { key: "ArrowRight" });
    expect(onChange).toHaveBeenLastCalledWith("switch");
    expect(document.activeElement).toBe(tile("switch"));

    fireEvent.keyDown(tile("switch"), { key: "ArrowDown" });
    expect(onChange).toHaveBeenLastCalledWith("firewall");
    expect(document.activeElement).toBe(tile("firewall"));

    fireEvent.keyDown(tile("firewall"), { key: "ArrowUp" });
    expect(onChange).toHaveBeenLastCalledWith("switch");

    fireEvent.keyDown(tile("switch"), { key: "ArrowLeft" });
    expect(onChange).toHaveBeenLastCalledWith("router");
  });

  test("they run on across the headings, and wrap at the ends", () => {
    const { onChange } = renderPicker({ value: "cloud" });

    // The last network icon, then the first of the next heading.
    fireEvent.keyDown(tile("cloud"), { key: "ArrowRight" });
    expect(onChange).toHaveBeenLastCalledWith("server");

    const first: NetworkDeviceRoleIcon = NETWORK_DEVICE_ROLE_ICONS[0]!;
    const last: NetworkDeviceRoleIcon =
      NETWORK_DEVICE_ROLE_ICONS[NETWORK_DEVICE_ROLE_ICONS.length - 1]!;
    fireEvent.keyDown(tile(first), { key: "ArrowLeft" });
    expect(onChange).toHaveBeenLastCalledWith(last);
    fireEvent.keyDown(tile(last), { key: "ArrowRight" });
    expect(onChange).toHaveBeenLastCalledWith(first);
  });

  test("Home and End go to the first and the last icon", () => {
    const { onChange } = renderPicker({ value: "printer" });

    fireEvent.keyDown(tile("printer"), { key: "End" });
    expect(onChange).toHaveBeenLastCalledWith(
      NETWORK_DEVICE_ROLE_ICONS[NETWORK_DEVICE_ROLE_ICONS.length - 1],
    );
    fireEvent.keyDown(tile("printer"), { key: "Home" });
    expect(onChange).toHaveBeenLastCalledWith(NETWORK_DEVICE_ROLE_ICONS[0]);
  });

  // On a page read from the right, the next icon is to the left.
  test("on a right-to-left page the arrows follow the reading direction", () => {
    const { onChange } = renderPicker({ value: "switch" });
    jest.spyOn(window, "getComputedStyle").mockReturnValue({
      direction: "rtl",
    } as unknown as CSSStyleDeclaration);

    fireEvent.keyDown(tile("switch"), { key: "ArrowLeft" });
    expect(onChange).toHaveBeenLastCalledWith("firewall");
    fireEvent.keyDown(tile("switch"), { key: "ArrowRight" });
    expect(onChange).toHaveBeenLastCalledWith("router");
  });

  test("any other key is left to the page", () => {
    const { onChange } = renderPicker({ value: "switch" });

    fireEvent.keyDown(tile("switch"), { key: "a" });
    fireEvent.keyDown(tile("switch"), { key: "Tab" });

    expect(onChange).not.toHaveBeenCalled();
  });
});

describe("the icon a new role starts with", () => {
  test("a new role starts on the icon its name suggests, once", () => {
    const { onChange, rerender } = renderPicker({
      roleName: "Lobby Kiosk",
      suggestsFromName: true,
    });

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenCalledWith("kiosk");

    // The person clears it: the picker does not put it back.
    rerender({ roleName: "Lobby Kiosk", suggestsFromName: true, value: "" });
    rerender({ roleName: "Lobby Kiosks", suggestsFromName: true, value: "" });
    expect(onChange).toHaveBeenCalledTimes(1);
  });

  test("an icon already picked is kept", () => {
    const { onChange } = renderPicker({
      roleName: "Lobby Kiosk",
      suggestsFromName: true,
      value: "display",
    });

    expect(onChange).not.toHaveBeenCalled();
  });

  test("a name that suggests nothing leaves the field empty", () => {
    const { onChange } = renderPicker({
      roleName: "Edge Box",
      suggestsFromName: true,
    });

    expect(onChange).not.toHaveBeenCalled();
  });

  // Editing a role: what it has, or has not, is what somebody chose.
  test("a role being edited is never given one", () => {
    const { onChange } = renderPicker({
      roleName: "Lobby Kiosk",
      suggestsFromName: false,
    });

    expect(onChange).not.toHaveBeenCalled();
  });
});

describe("the preview", () => {
  function preview(): HTMLElement {
    return screen.getByTestId("role-icon-preview");
  }

  test("draws the role's shape with the chosen icon in it, and its name under it", () => {
    renderPicker({
      value: "kiosk",
      roleName: "Lobby Kiosk",
      shape: "rounded-square",
    });

    expect(
      preview().querySelector('[data-role-node-shape="rounded-square"]'),
    ).not.toBeNull();
    expect(preview().querySelector('[data-role-icon="kiosk"]')).not.toBeNull();
    expect(preview()).toHaveTextContent("Lobby Kiosk");
  });

  test("with no icon, the shape alone", () => {
    renderPicker({ roleName: "Edge Box", shape: "hexagon" });

    expect(
      preview().querySelector('[data-role-node-shape="hexagon"]'),
    ).not.toBeNull();
    expect(preview().querySelector("[data-role-icon]")).toBeNull();
  });

  test("follows the shape field as it holds it, a key or a picked option", () => {
    renderPicker({
      value: "server",
      shape: { value: "tower", label: "Tower" },
    });

    expect(
      preview().querySelector('[data-role-node-shape="tower"]'),
    ).not.toBeNull();
  });

  test("is a picture of what the words beside it say, so hidden from a screen reader", () => {
    renderPicker({ value: "kiosk", roleName: "Lobby Kiosk" });

    expect(preview()).toHaveAttribute("aria-hidden", "true");
    expect(screen.getByText("On the Map")).toBeInTheDocument();
  });

  test("two pickers on one page draw their dot grids from patterns of their own", () => {
    render(
      <>
        <RoleIconPicker value="router" onChange={() => {}} />
        <RoleIconPicker value="switch" onChange={() => {}} />
      </>,
    );

    const ids: Array<string> = Array.from(
      document.querySelectorAll('[data-testid="role-icon-preview"] pattern'),
    ).map((pattern: Element): string => {
      return pattern.id;
    });
    expect(ids).toHaveLength(2);
    expect(new Set(ids).size).toBe(2);
    for (const id of ids) {
      expect(id).toMatch(/^[A-Za-z][\w-]*$/);
    }
  });
});

describe("shapeOfFormValue", () => {
  test("takes a key or a picked option, and anything else as the circle an empty shape draws", () => {
    expect(shapeOfFormValue("diamond")).toBe("diamond");
    expect(shapeOfFormValue({ value: "cylinder", label: "Cylinder" })).toBe(
      "cylinder",
    );
    expect(shapeOfFormValue(undefined)).toBe("circle");
    expect(shapeOfFormValue(null)).toBe("circle");
    expect(shapeOfFormValue("")).toBe("circle");
    expect(shapeOfFormValue("star")).toBe("circle");
    expect(shapeOfFormValue({ value: 7 })).toBe("circle");
  });
});

describe("previewName", () => {
  test("keeps a name that fits, and cuts a long one with an ellipsis", () => {
    expect(previewName("Lobby Kiosk")).toBe("Lobby Kiosk");
    expect(previewName("123456789012345678")).toBe("123456789012345678");
    expect(previewName("1234567890123456789")).toBe("12345678901234567…");
  });

  test("cuts by character, never through one", () => {
    const name: string = `${"😀".repeat(20)}`;
    const shown: string = previewName(name);
    expect(Array.from(shown)).toHaveLength(18);
    expect(shown.endsWith("…")).toBe(true);
    // Every character before the ellipsis is whole.
    expect(Array.from(shown).slice(0, -1).join("")).toBe("😀".repeat(17));
  });
});

describe("in the reader's language", () => {
  test("every word the picker shows is a key in English and in every locale", () => {
    const keys: Array<string> = [
      ...Object.values(ROLE_ICON_LABELS),
      ...Object.values(ROLE_ICON_GROUP_LABELS),
      "On the Map",
      "No icon",
      "Drawn as its shape alone.",
      "Remove Icon",
    ];
    const locales: Array<string> = fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      });
    expect(locales.length).toBeGreaterThan(10);
    for (const file of locales) {
      const locale: Record<string, string> = readLocale(
        file.replace(/\.json$/, ""),
      );
      for (const key of keys) {
        expect({ file, key, present: Boolean(locale[key]) }).toEqual({
          file,
          key,
          present: true,
        });
      }
    }
  });

  test("in German, the tiles, the headings and the words beside the preview are German", async () => {
    await act(async () => {
      await i18next.changeLanguage("de");
    });
    renderPicker({ value: "printer" });

    expect(tile("printer")).toHaveAttribute("aria-label", "Drucker");
    expect(tile("ups")).toHaveAttribute("aria-label", "USV");
    expect(screen.getByText("Server und Speicher")).toBeInTheDocument();
    expect(screen.getByText("Strom und Gebäude")).toBeInTheDocument();
    expect(screen.getByText("Auf der Karte")).toBeInTheDocument();
    expect(screen.getByTestId("role-icon-picker-selected")).toHaveTextContent(
      "Drucker",
    );
    expect(screen.getByTestId("role-icon-picker-clear")).toHaveTextContent(
      "Symbol entfernen",
    );
  });

  test("in German, with nothing chosen, it says so in German", async () => {
    await act(async () => {
      await i18next.changeLanguage("de");
    });
    renderPicker();

    expect(screen.getByTestId("role-icon-picker-selected")).toHaveTextContent(
      "Kein Symbol",
    );
    expect(screen.getByText("Nur als Form gezeichnet.")).toBeInTheDocument();
  });
});
