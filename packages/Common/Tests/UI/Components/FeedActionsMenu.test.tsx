import { afterEach, describe, expect, jest, test } from "@jest/globals";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createInstance, i18n } from "i18next";
import * as React from "react";
import { I18nextProvider } from "react-i18next";
import IconProp from "../../../Types/Icon/IconProp";
import FeedActionsMenu from "../../../UI/Components/Feed/FeedActionsMenu";
import MoreMenuItem from "../../../UI/Components/MoreMenu/MoreMenuItem";
import { getGlyphOfIcon, getGlyphOfSvg } from "./MenuItemIcons";

/*
 * A feed's main action: the Actions menu the incident, alert, episode and
 * scheduled maintenance feeds keep in sight beside their ⋯. One component, so
 * every feed's Actions looks the same - and is named in the reader's
 * language, which the five hand-built copies it replaced were not.
 */

type ClickMock = ReturnType<typeof jest.fn<() => void>>;
type UserEventController = ReturnType<typeof userEvent.setup>;

interface Rendered {
  executeRunbook: ClickMock;
  executePolicy: ClickMock;
}

const renderMenu: (
  wrap?: (ui: React.ReactElement) => React.ReactElement,
) => Rendered = (
  wrap: (ui: React.ReactElement) => React.ReactElement = (
    ui: React.ReactElement,
  ): React.ReactElement => {
    return ui;
  },
): Rendered => {
  const executeRunbook: ClickMock = jest.fn<() => void>();
  const executePolicy: ClickMock = jest.fn<() => void>();

  render(
    wrap(
      <FeedActionsMenu>
        {[
          <MoreMenuItem
            key="runbook"
            text="Execute Runbook"
            icon={IconProp.Play}
            onClick={executeRunbook}
          />,
          <MoreMenuItem
            key="policy"
            text="Execute On-Call Policy"
            icon={IconProp.Call}
            onClick={executePolicy}
          />,
        ]}
      </FeedActionsMenu>,
    ),
  );

  return { executeRunbook, executePolicy };
};

const getTrigger: (name?: string) => HTMLElement = (
  name: string = "Actions",
): HTMLElement => {
  return screen.getByRole("button", { name });
};

afterEach(() => {
  cleanup();
});

describe("FeedActionsMenu", () => {
  test("is one bordered Actions button with the bolt in front and a chevron after", () => {
    renderMenu();

    const trigger: HTMLElement = getTrigger();
    const face: HTMLElement = screen.getByTestId("feed-actions-button");

    expect(trigger).toHaveAttribute("aria-haspopup", "menu");
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(trigger).toContainElement(face);
    expect(face).toHaveTextContent(/^Actions$/);
    expect(face).toHaveClass("rounded-lg", "border", "border-gray-300");

    const glyphs: Array<string> = Array.from(face.querySelectorAll("svg")).map(
      (svg: SVGElement): string => {
        return getGlyphOfSvg(svg);
      },
    );

    expect(glyphs).toEqual([
      getGlyphOfIcon(IconProp.Bolt),
      getGlyphOfIcon(IconProp.ChevronDown),
    ]);
  });

  test("opens the feed's actions, runs the one picked once, and closes", () => {
    const { executeRunbook, executePolicy } = renderMenu();

    fireEvent.click(getTrigger());

    const menu: HTMLElement = screen.getByRole("menu");

    expect(
      within(menu)
        .getAllByRole("menuitem")
        .map((item: HTMLElement): string => {
          return (item.textContent || "").trim();
        }),
    ).toEqual(["Execute Runbook", "Execute On-Call Policy"]);

    fireEvent.click(
      within(menu).getByRole("menuitem", { name: "Execute On-Call Policy" }),
    );

    expect(executePolicy).toHaveBeenCalledTimes(1);
    expect(executeRunbook).not.toHaveBeenCalled();
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
  });

  test("opens from the keyboard and walks its actions with the arrows", async () => {
    const user: UserEventController = userEvent.setup();
    const { executeRunbook } = renderMenu();

    act(() => {
      getTrigger().focus();
    });

    await act(async () => {
      await user.keyboard("{Enter}");
    });

    const menu: HTMLElement = screen.getByRole("menu");

    expect(
      within(menu).getByRole("menuitem", { name: "Execute Runbook" }),
    ).toHaveFocus();

    await act(async () => {
      await user.keyboard("{ArrowDown}{ArrowUp}{Enter}");
    });

    expect(executeRunbook).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
  });

  test("is named in the reader's language", async () => {
    const german: i18n = createInstance();

    await german.init({
      lng: "de",
      resources: {
        de: {
          translation: {
            Actions: "Aktionen",
            "Execute Runbook": "Runbook ausführen",
          },
        },
      },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });

    renderMenu((ui: React.ReactElement): React.ReactElement => {
      return <I18nextProvider i18n={german}>{ui}</I18nextProvider>;
    });

    const trigger: HTMLElement = getTrigger("Aktionen");

    expect(screen.getByTestId("feed-actions-button")).toHaveTextContent(
      /^Aktionen$/,
    );

    fireEvent.click(trigger);

    expect(
      within(screen.getByRole("menu")).getByRole("menuitem", {
        name: "Runbook ausführen",
      }),
    ).toBeVisible();
  });

  // An episode's feed: a menu of one would be a click more to the same place.
  describe("a feed with one action", () => {
    function renderOne(isDisabled: boolean = false): ClickMock {
      const onClick: ClickMock = jest.fn<() => void>();

      render(
        <FeedActionsMenu>
          {[
            <MoreMenuItem
              key="policy"
              text="Execute On-Call Policy"
              icon={IconProp.Call}
              isDisabled={isDisabled}
              tooltip={isDisabled ? "The episode is resolved." : undefined}
              onClick={onClick}
            />,
          ]}
        </FeedActionsMenu>,
      );

      return onClick;
    }

    test("shows that action itself, and runs it with one click", () => {
      const onClick: ClickMock = renderOne();
      const button: HTMLElement = getTrigger("Execute On-Call Policy");

      expect(screen.queryByRole("button", { name: "Actions" })).toBeNull();
      expect(button).not.toHaveAttribute("aria-haspopup");
      expect(getGlyphOfSvg(button.querySelector("svg")!)).toBe(
        getGlyphOfIcon(IconProp.Call),
      );

      fireEvent.click(button);
      expect(onClick).toHaveBeenCalledTimes(1);
    });

    test("locked, it says why, and runs nothing", async () => {
      const onClick: ClickMock = renderOne(true);
      const button: HTMLElement = getTrigger("Execute On-Call Policy");

      expect(button).toBeDisabled();
      fireEvent.click(button);
      expect(onClick).not.toHaveBeenCalled();

      expect(
        await screen.findByText("The episode is resolved."),
      ).toBeInTheDocument();
    });
  });
});
