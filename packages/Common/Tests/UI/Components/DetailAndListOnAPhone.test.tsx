import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, fireEvent, render, within } from "@testing-library/react";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import Detail from "../../../UI/Components/Detail/Detail";
import Field from "../../../UI/Components/Detail/Field";
import List from "../../../UI/Components/List/List";
import ActionButtonSchema, {
  ActionButtonPlacement,
} from "../../../UI/Components/ActionButton/ActionButtonSchema";
import { ButtonStyleType } from "../../../UI/Components/Button/Button";
import FieldType from "../../../UI/Components/Types/FieldType";
import IconProp from "../../../Types/Icon/IconProp";
import {
  listScanRoots,
  listSourceFiles,
  toRelativePath,
} from "../../ForeignHiddenRuleGuard";
import { firstFrameOf } from "../../Helpers/FirstFrame";

/*
 * A record's details, and a list's cards, know a phone as they are first
 * drawn. They used to begin as on a wide screen and learn the window's width
 * in an effect: what a phone leaves out - a field, or an action, marked
 * hideOnMobile - was drawn for a moment and then went, what was under it
 * moved up, and each of them drew itself twice (#22186).
 */

type Rule = {
  _id: string;
  name: string;
  order: string;
};

const RULES: Array<Rule> = [
  { _id: "1", name: "Call the first line", order: "First" },
  { _id: "2", name: "Call the manager", order: "Second" },
];

const PHONE: number = 390;
// The same phone on its side, which is as wide as a tablet.
const PHONE_ON_ITS_SIDE: number = 844;
const LAPTOP: number = 1280;

const ORIGINAL_WIDTH: number = window.innerWidth;

const setWindowWidth: (width: number) => void = (width: number): void => {
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: width,
  });
};

const resizeTo: (width: number) => void = (width: number): void => {
  setWindowWidth(width);
  fireEvent(window, new Event("resize"));
};

// Asked for its value each time the details are drawn.
const drawName: jest.Mock<(rule: Rule) => ReactElement> = jest.fn(
  (rule: Rule): ReactElement => {
    return <span>{rule.name}</span>;
  },
);

const FIELDS: Array<Field<Rule>> = [
  {
    key: "name",
    title: "Rule",
    fieldType: FieldType.Element,
    getElement: drawName,
  },
  {
    key: "order",
    title: "Order",
    fieldType: FieldType.Text,
    hideOnMobile: true,
  },
];

// All that a reader who may change nothing can do with a card.
const SHOW_ID: ActionButtonSchema<Rule> = {
  title: "Show ID",
  icon: IconProp.Identification,
  buttonStyleType: ButtonStyleType.OUTLINE,
  hideOnMobile: true,
  placement: ActionButtonPlacement.MoreMenu,
  onClick: (): void => {},
};

const details: () => ReactElement = (): ReactElement => {
  return <Detail<Rule> item={RULES[0]!} fields={FIELDS} />;
};

const cards: () => ReactElement = (): ReactElement => {
  return (
    <List<Rule>
      id="rules"
      data={RULES}
      fields={FIELDS}
      actionButtons={[SHOW_ID]}
      onNavigateToPage={(): void => {}}
      currentPageNumber={1}
      totalItemsCount={RULES.length}
      itemsOnPage={10}
      error=""
      isLoading={false}
      singularLabel="Rule"
      pluralLabel="Rules"
    />
  );
};

const namesIn: (page: HTMLElement) => Array<string> = (
  page: HTMLElement,
): Array<string> => {
  return within(page)
    .getAllByTestId("detail-field")
    .map((field: HTMLElement): string => {
      return field.textContent || "";
    });
};

const moreButtonsIn: (page: HTMLElement) => number = (
  page: HTMLElement,
): number => {
  return within(page).queryAllByTestId("row-actions-more-button").length;
};

afterEach(() => {
  cleanup();
  drawName.mockClear();
  setWindowWidth(ORIGINAL_WIDTH);
});

describe("a record's details on a phone", () => {
  test("leave out from the first frame what a phone does not show", () => {
    setWindowWidth(PHONE);

    expect(namesIn(firstFrameOf(details()))).toEqual([
      "RuleCall the first line",
    ]);
  });

  test("show it from the first frame on a laptop", () => {
    setWindowWidth(LAPTOP);

    expect(namesIn(firstFrameOf(details()))).toEqual([
      "RuleCall the first line",
      "OrderFirst",
    ]);
  });

  test.each([PHONE, LAPTOP])(
    "are drawn once as they come, in a window of %i pixels",
    (width: number) => {
      setWindowWidth(width);
      render(details());

      expect(drawName).toHaveBeenCalledTimes(1);
    },
  );

  test("follow the phone as it is turned, and are drawn again only then", () => {
    setWindowWidth(PHONE);
    const { container } = render(details());

    resizeTo(PHONE_ON_ITS_SIDE);
    expect(namesIn(container)).toEqual([
      "RuleCall the first line",
      "OrderFirst",
    ]);

    resizeTo(PHONE);
    expect(namesIn(container)).toEqual(["RuleCall the first line"]);
    expect(drawName).toHaveBeenCalledTimes(3);

    // The keyboard comes up, the address bar folds away: still a phone.
    resizeTo(PHONE);
    resizeTo(PHONE - 30);
    expect(drawName).toHaveBeenCalledTimes(3);
  });
});

describe("a list's cards on a phone", () => {
  test("have no ⋯ in the first frame when it would hold nothing there", () => {
    setWindowWidth(PHONE);

    const page: HTMLElement = firstFrameOf(cards());

    expect(moreButtonsIn(page)).toBe(0);
    expect(namesIn(page)).toEqual([
      "RuleCall the first line",
      "RuleCall the manager",
    ]);
  });

  test("have it from the first frame on a laptop", () => {
    setWindowWidth(LAPTOP);

    const page: HTMLElement = firstFrameOf(cards());

    expect(moreButtonsIn(page)).toBe(RULES.length);
    expect(namesIn(page)).toHaveLength(RULES.length * 2);
  });

  test.each([PHONE, LAPTOP])(
    "are drawn once as they come, in a window of %i pixels",
    (width: number) => {
      setWindowWidth(width);
      render(cards());

      expect(drawName).toHaveBeenCalledTimes(RULES.length);
    },
  );

  test("follow the phone as it is turned", () => {
    setWindowWidth(PHONE);
    const { container } = render(cards());

    resizeTo(PHONE_ON_ITS_SIDE);
    expect(moreButtonsIn(container)).toBe(RULES.length);
    expect(namesIn(container)).toHaveLength(RULES.length * 2);

    resizeTo(PHONE);
    expect(moreButtonsIn(container)).toBe(0);
    expect(namesIn(container)).toHaveLength(RULES.length);
  });
});

/*
 * The product bar, the side menu, the details and the cards each kept the
 * window's width by hand, and each learned it too late. useIsBelowWidth
 * knows it as a component is first drawn.
 */
describe("the window's width", () => {
  const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");
  const KEPT_BY_HAND: RegExp = /\bset[A-Z]\w*\(\s*window\.innerWidth\s*[<>]/u;

  test("is kept by hand in no frontend", () => {
    const files: Array<string> = listScanRoots(REPOSITORY_ROOT).flatMap(
      (root: string): Array<string> => {
        return listSourceFiles(root);
      },
    );

    // The walk reached the frontends, so an empty list means something.
    expect(files.length).toBeGreaterThan(1000);
    expect(
      files
        .filter((file: string): boolean => {
          return KEPT_BY_HAND.test(fs.readFileSync(file, "utf8"));
        })
        .map((file: string): string => {
          return toRelativePath(REPOSITORY_ROOT, file);
        }),
    ).toEqual([]);
  });

  test("a component that keeps it by hand is found, one that asks the hook is not", () => {
    expect(KEPT_BY_HAND.test("setIsMobile(window.innerWidth < 768);")).toBe(
      true,
    );
    expect(
      KEPT_BY_HAND.test(
        "const isPhone: boolean = useIsBelowWidth(PHONE_BELOW_WIDTH_IN_PX);",
      ),
    ).toBe(false);
  });
});
