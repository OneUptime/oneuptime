import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement, useState } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * "APPLIES TO", ON AN OVERRIDE ADDED FROM A SCHEDULE (issue #16273;
 * Dashboard/src/Components/OnCallPolicy/UserOverrides/
 * ScheduleOverrideScopePicker).
 *
 * The question people got wrong is the first the dialog asks, and what the
 * choice changes is said under it, and in the list beside each choice. A
 * policy is offered by the name its people gave it, never looked up as one
 * of the page's own words. Where only one place is allowed it is said, not
 * asked.
 */

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

// The reader's language: every key of the page is marked, so a name that was looked up shows.
jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return `«${options?.defaultValue ?? key}»`;
        },
        i18n: { language: "en" },
      };
    },
  };
});

import ScheduleOverrideScopePicker from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/ScheduleOverrideScopePicker";
import {
  ScheduleOverrideScope,
  getScheduleOverrideScopeKey,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/ScheduleOverrideScopes";
import { UserOverrideScope } from "../../../Types/OnCallDutyPolicy/UserOverrideUtil";

const THIS_SCHEDULE: ScheduleOverrideScope = {
  kind: UserOverrideScope.Schedule,
};
const ALL_POLICIES: ScheduleOverrideScope = { kind: UserOverrideScope.Global };

function onPolicy(id: string, name: string): ScheduleOverrideScope {
  return { kind: UserOverrideScope.Policy, policy: { id: id, name: name } };
}

const PAYMENTS: ScheduleOverrideScope = onPolicy(
  "1627c000-0000-4000-8000-0000000000d1",
  "Payments",
);

// Named as one of the page's own words: it is still that policy's name.
const NAMED_LIKE_A_WORD: ScheduleOverrideScope = onPolicy(
  "1627c000-0000-4000-8000-0000000000d2",
  "This schedule",
);

let picked: Array<string> = [];

const Host: FunctionComponent<{
  scopes: Array<ScheduleOverrideScope>;
}> = (props: { scopes: Array<ScheduleOverrideScope> }): ReactElement => {
  const [selected, setSelected] = useState<ScheduleOverrideScope>(
    props.scopes[0]!,
  );

  return (
    <ScheduleOverrideScopePicker
      scopes={props.scopes}
      selected={selected}
      onChange={(scope: ScheduleOverrideScope) => {
        picked.push(getScheduleOverrideScopeKey(scope));
        setSelected(scope);
      }}
    />
  );
};

async function renderPicker(
  scopes: Array<ScheduleOverrideScope>,
): Promise<HTMLElement> {
  render(<Host scopes={scopes} />);
  await act(async (): Promise<void> => {});

  return screen.getByTestId("schedule-override-scope-picker");
}

function combobox(): HTMLElement {
  return screen.getByRole("combobox", { name: /Applies to/ });
}

function openChoices(): Array<HTMLElement> {
  fireEvent.keyDown(combobox(), { key: "ArrowDown", code: "ArrowDown" });

  return screen.getAllByRole("option");
}

beforeEach(() => {
  picked = [];
  getListMock.mockResolvedValue({ data: [], count: 0, skip: 0, limit: 10 });
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
});

describe("Applies to", () => {
  test("offers each choice in the order given, each saying what it changes", async () => {
    await renderPicker([THIS_SCHEDULE, ALL_POLICIES, PAYMENTS]);

    expect(
      openChoices().map((option: HTMLElement): string => {
        return within(option).getByTestId("dropdown-option-label").textContent!;
      }),
    ).toEqual(["«This schedule»", "«All policies»", "Payments"]);

    const choices: Array<HTMLElement> = screen.getAllByRole("option");

    expect(choices[0]).toHaveTextContent("No other schedule changes.");
    expect(choices[1]).toHaveTextContent(
      "Every schedule and every policy that pages the person who is away.",
    );
    expect(choices[2]).toHaveTextContent("Payments");
    expect(choices[2]).toHaveTextContent("on every schedule it uses.");
  });

  test("says under the label what the choice made changes, and hands it to a screen reader", async () => {
    await renderPicker([THIS_SCHEDULE, ALL_POLICIES]);

    expect(combobox()).toHaveAccessibleDescription(
      /Only shifts on this schedule, whichever policies use it\./,
    );

    fireEvent.click(openChoices()[1]!);

    expect(picked).toEqual([UserOverrideScope.Global]);
    expect(combobox()).toHaveAccessibleDescription(
      /Every schedule and every policy that pages the person who is away\./,
    );
  });

  test("a policy picked is handed back as that policy, by its id and not by its name", async () => {
    const twin: ScheduleOverrideScope = onPolicy(
      "1627c000-0000-4000-8000-0000000000d3",
      "Payments",
    );

    await renderPicker([THIS_SCHEDULE, PAYMENTS, twin]);

    fireEvent.click(openChoices()[2]!);

    expect(picked).toEqual([twin.policy!.id]);
  });

  test("a policy named like one of the page's words is drawn as named", async () => {
    await renderPicker([THIS_SCHEDULE, NAMED_LIKE_A_WORD]);

    expect(
      openChoices().map((option: HTMLElement): string => {
        return within(option).getByTestId("dropdown-option-label").textContent!;
      }),
    ).toEqual(["«This schedule»", "This schedule"]);
  });

  test("there is always one: it cannot be cleared", async () => {
    const picker: HTMLElement = await renderPicker([
      THIS_SCHEDULE,
      ALL_POLICIES,
    ]);

    expect(within(picker).queryByRole("button", { name: /clear/i })).toBeNull();

    fireEvent.keyDown(combobox(), { key: "Backspace", code: "Backspace" });
    fireEvent.keyDown(combobox(), { key: "Delete", code: "Delete" });

    expect(picked).toEqual([]);
    expect(combobox()).toHaveAccessibleDescription(/Only shifts on this/);
  });

  test.each([
    { what: "the schedule", scope: THIS_SCHEDULE, says: "«This schedule»" },
    { what: "every policy", scope: ALL_POLICIES, says: "«All policies»" },
    {
      what: "a policy named like a word",
      scope: NAMED_LIKE_A_WORD,
      says: "This schedule",
    },
  ])(
    "only $what allowed: it is said, with nothing to pick",
    async ({ scope, says }: { scope: ScheduleOverrideScope; says: string }) => {
      await renderPicker([scope]);

      expect(
        screen.getByTestId("schedule-override-scope-only").textContent,
      ).toBe(says);
      expect(screen.queryByRole("combobox")).toBeNull();
    },
  );
});
