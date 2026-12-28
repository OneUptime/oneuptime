import "@testing-library/jest-dom";
import {
  afterEach,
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
  waitFor,
} from "@testing-library/react";
import {
  chooseDropdownOption,
  clearDropdown,
  closeDropdown,
  getShownDropdownPlaceholder,
  getShownDropdownValue,
  openDropdown,
} from "../../DropdownPicks";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A dashboard variable has two readers that must never disagree: the toolbar
 * control, which tells the user what the board is scoped to, and the query
 * interpolation in Common/Utils/Dashboard/VariableInterpolation.ts, which
 * decides what the widgets actually fetch.
 *
 * Picking "All" emits selectedValue: "" — an explicit choice, distinct from
 * "the user has not touched this yet" (undefined). The interpolation side has
 * always read it that way (`??`), so "" applies no filter. The toolbar used
 * `||`, which folds "" back into defaultValue: the dropdown snapped back to
 * "prod" while the widgets went right on showing every cluster, and no amount
 * of clicking could get out of it.
 *
 * So these tests assert both halves together — what the control displays AND
 * what the same variable resolves to for the query — because a selector that
 * merely looks right while the widgets are filtered differently is the exact
 * bug being pinned here.
 */

const getTelemetryAttributeValuesMock: MockFunction = getJestMockFunction();

/*
 * The arrow wrapper is load bearing: jest.mock is hoisted above the compiled
 * requires, so the mock variable above is still unassigned when the factory
 * runs. Dereferencing it lazily, at call time, is what makes this work.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics",
  () => {
    return {
      __esModule: true,
      default: {
        getTelemetryAttributeValues: (...args: Array<any>): unknown => {
          return getTelemetryAttributeValuesMock(...args);
        },
      },
    };
  },
);

import DashboardVariableSelector, {
  VariableValueChange,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/DashboardVariableSelector";
import DashboardVariable, {
  DashboardVariableType,
} from "../../../Types/Dashboard/DashboardVariable";
import { ATTRIBUTE_VALUES_LIMIT } from "../../../Types/Telemetry/AttributeSuggestionLimits";
import DashboardVariableInterpolation, {
  ResolvedVariableValue,
} from "../../../Utils/Dashboard/VariableInterpolation";

const ATTRIBUTE_KEY: string = "k8s.cluster.name";
const OPTIONS: Array<string> = ["prod", "staging"];

type MakeVariableFunction = (
  overrides?: Partial<DashboardVariable>,
) => DashboardVariable;

const telemetryVariable: MakeVariableFunction = (
  overrides: Partial<DashboardVariable> = {},
): DashboardVariable => {
  return {
    id: "cluster",
    name: "cluster",
    label: "Cluster",
    type: DashboardVariableType.TelemetryAttribute,
    attributeKey: ATTRIBUTE_KEY,
    ...overrides,
  };
};

const customListVariable: MakeVariableFunction = (
  overrides: Partial<DashboardVariable> = {},
): DashboardVariable => {
  return {
    id: "region",
    name: "region",
    label: "Region",
    type: DashboardVariableType.CustomList,
    customListValues: "eu-west-1, us-east-1",
    ...overrides,
  };
};

const textVariable: MakeVariableFunction = (
  overrides: Partial<DashboardVariable> = {},
): DashboardVariable => {
  return {
    id: "service",
    name: "service",
    label: "Service",
    type: DashboardVariableType.TextInput,
    ...overrides,
  };
};

/*
 * Verbatim from DashboardView.tsx's onVariableValueChange. The bug only
 * appears on the render AFTER the parent stores the change, so a harness that
 * did not round-trip through the owner's state could not see it.
 */
type ApplyVariableChangeFunction = (
  variables: Array<DashboardVariable>,
  variableId: string,
  change: VariableValueChange,
) => Array<DashboardVariable>;

const applyVariableChange: ApplyVariableChangeFunction = (
  variables: Array<DashboardVariable>,
  variableId: string,
  change: VariableValueChange,
): Array<DashboardVariable> => {
  return variables.map((v: DashboardVariable): DashboardVariable => {
    if (v.id !== variableId) {
      return v;
    }

    if (change.selectedValues !== undefined) {
      return {
        ...v,
        selectedValues: change.selectedValues,
        selectedValue: undefined,
      };
    }

    return { ...v, selectedValue: change.selectedValue };
  });
};

interface RecordedChange {
  variableId: string;
  change: VariableValueChange;
}

/** What the dashboard owner is holding after the user's interactions. */
interface ToolbarState {
  variables: Array<DashboardVariable>;
  changes: Array<RecordedChange>;
}

interface HarnessProps {
  state: ToolbarState;
}

const ToolbarHarness: React.FunctionComponent<HarnessProps> = (
  props: HarnessProps,
): React.ReactElement => {
  const [variables, setVariables] = React.useState<Array<DashboardVariable>>(
    props.state.variables,
  );

  return (
    <DashboardVariableSelector
      variables={variables}
      onVariableValueChange={(
        variableId: string,
        change: VariableValueChange,
      ) => {
        const updated: Array<DashboardVariable> = applyVariableChange(
          variables,
          variableId,
          change,
        );
        props.state.changes.push({ variableId: variableId, change: change });
        props.state.variables = updated;
        setVariables(updated);
      }}
    />
  );
};

type RenderToolbarFunction = (
  variables: Array<DashboardVariable>,
) => ToolbarState;

const renderToolbar: RenderToolbarFunction = (
  variables: Array<DashboardVariable>,
): ToolbarState => {
  const state: ToolbarState = { variables: variables, changes: [] };
  render(<ToolbarHarness state={state} />);
  return state;
};

/*
 * A variable's picker is the shared Dropdown (#9310): "All" is its
 * placeholder, a pick is an option of its menu, and clearing it picks "All".
 */
type GetSelectFunction = (index?: number) => HTMLElement;

const getSelect: GetSelectFunction = (index: number = 0): HTMLElement => {
  // A locked picker (its values on their way) is out of the accessibility tree.
  return screen.getAllByRole("combobox", { hidden: true })[
    index
  ] as HTMLElement;
};

type GetTextInputFunction = (index?: number) => HTMLInputElement;

const getTextInput: GetTextInputFunction = (
  index: number = 0,
): HTMLInputElement => {
  return screen.getAllByRole("textbox")[index] as HTMLInputElement;
};

type WaitForOptionsFunction = (index?: number) => Promise<HTMLElement>;

const waitForOptions: WaitForOptionsFunction = async (
  index: number = 0,
): Promise<HTMLElement> => {
  await waitFor((): void => {
    expect(screen.queryByText("Loading…")).toBeNull();
    expect(getSelect(index)).not.toBeDisabled();
  });
  return getSelect(index);
};

// What the picker reads: its pick, or "All" - its placeholder.
type ShownFunction = (select: HTMLElement) => string | null;

const shown: ShownFunction = (select: HTMLElement): string | null => {
  return getShownDropdownValue(select) ?? getShownDropdownPlaceholder(select);
};

type SelectValueFunction = (element: HTMLElement, value: string) => void;

const selectValue: SelectValueFunction = (
  element: HTMLElement,
  value: string,
): void => {
  if (value === "") {
    clearDropdown(element);
    return;
  }

  chooseDropdownOption(element, value);
};

// The choices: "All" (the placeholder), then the options the menu lists.
type OptionLabelsFunction = (select: HTMLElement) => Array<string>;

const optionLabels: OptionLabelsFunction = (
  select: HTMLElement,
): Array<string> => {
  openDropdown(select);
  const names: Array<string> = screen
    .queryAllByRole("option")
    .map((option: HTMLElement): string => {
      return option.textContent || "";
    });
  closeDropdown(select);

  return ["All", ...names];
};

/** What the widgets would be filtered by, given what the toolbar is holding. */
type ResolveFunction = (
  variable: DashboardVariable,
) => ResolvedVariableValue | undefined;

const resolvedFilter: ResolveFunction = (
  variable: DashboardVariable,
): ResolvedVariableValue | undefined => {
  return DashboardVariableInterpolation.resolveValue(variable);
};

beforeEach((): void => {
  getTelemetryAttributeValuesMock.mockReset();
  getTelemetryAttributeValuesMock.mockResolvedValue(OPTIONS);
});

afterEach((): void => {
  cleanup();
});

describe("DashboardVariableSelector", () => {
  describe('picking "All" on a variable that has a default', () => {
    test('the select stays on "All" instead of snapping back to the default', async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
      ]);

      const select: HTMLElement = await waitForOptions();

      // Untouched, the variable shows its default. That part was never broken.
      expect(shown(select)).toBe("prod");

      selectValue(select, "");

      /*
       * The whole report in two assertions: the value is the empty string the
       * user picked, and what they read is "All" — not "prod".
       */
      expect(shown(getSelect())).toBe("All");
      expect(shown(getSelect())).toBe("All");
      expect(state.variables[0]!.selectedValue).toBe("");
    });

    test("the change handed to the dashboard is an empty string, not undefined", async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
      ]);

      selectValue(await waitForOptions(), "");

      expect(state.changes).toEqual([
        { variableId: "cluster", change: { selectedValue: "" } },
      ]);
    });

    test("what the toolbar shows and what the widgets query agree", async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
      ]);

      selectValue(await waitForOptions(), "");

      /*
       * The damage the display bug did was not cosmetic: the toolbar claimed
       * "prod" while the interpolation, reading the same variable, applied no
       * filter at all and the widgets showed every cluster.
       */
      expect(shown(getSelect())).toBe("All");
      expect(resolvedFilter(state.variables[0]!)).toBeUndefined();
      expect(
        DashboardVariableInterpolation.applyToAttributes({}, state.variables),
      ).toEqual({});
    });

    test('a pre-existing filter on the attribute key is dropped when "All" is picked', async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
      ]);

      selectValue(await waitForOptions(), "");

      expect(
        DashboardVariableInterpolation.applyToAttributes(
          { [ATTRIBUTE_KEY]: "prod", "service.name": "checkout" },
          state.variables,
        ),
      ).toEqual({ "service.name": "checkout" });
    });

    test("the user can pick a real value again afterwards", async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
      ]);

      selectValue(await waitForOptions(), "");
      expect(shown(getSelect())).toBe("All");

      selectValue(getSelect(), "staging");

      expect(shown(getSelect())).toBe("staging");
      expect(resolvedFilter(state.variables[0]!)).toEqual({
        scalar: "staging",
      });
    });

    test('"All" survives a round trip through a concrete value', async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
      ]);

      selectValue(await waitForOptions(), "");
      selectValue(getSelect(), "staging");
      selectValue(getSelect(), "");

      expect(shown(getSelect())).toBe("All");
      expect(shown(getSelect())).toBe("All");
      expect(state.variables[0]!.selectedValue).toBe("");
      expect(resolvedFilter(state.variables[0]!)).toBeUndefined();
    });

    test('a variable restored with an empty selection opens on "All"', async () => {
      /*
       * An explicit "All" that is already in place on the very first render,
       * with no change event to reveal it. DashboardVariableUrlState.
       * parseFromSearch produces exactly this from `var-cluster=`, and the
       * public dashboard's server-side variable policy passes an empty
       * string straight through.
       *
       * Note the asymmetry it implies: writeToBrowserUrl skips an empty
       * selectedValue (Common/Utils/Dashboard/VariableUrlState.ts:117), so
       * the URL cannot yet record an "All" the reader would happily restore.
       * That gap is untouched here — this pins only the render.
       */
      renderToolbar([
        telemetryVariable({ defaultValue: "prod", selectedValue: "" }),
      ]);

      const select: HTMLElement = await waitForOptions();

      expect(shown(select)).toBe("All");
      expect(shown(select)).toBe("All");
    });
  });

  describe("the default value still works", () => {
    test("an untouched variable shows and queries its default", async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
      ]);

      expect(shown(await waitForOptions())).toBe("prod");
      expect(resolvedFilter(state.variables[0]!)).toEqual({ scalar: "prod" });
    });

    test("a selected value takes precedence over the default", async () => {
      renderToolbar([
        telemetryVariable({ defaultValue: "prod", selectedValue: "staging" }),
      ]);

      expect(shown(await waitForOptions())).toBe("staging");
    });

    test('a variable with no default and no selection opens on "All"', async () => {
      const state: ToolbarState = renderToolbar([telemetryVariable({})]);

      const select: HTMLElement = await waitForOptions();

      expect(shown(select)).toBe("All");
      expect(shown(select)).toBe("All");
      expect(resolvedFilter(state.variables[0]!)).toBeUndefined();
    });

    test("a default the attribute no longer reports does not select some other value", async () => {
      /*
       * The attribute stopped reporting "prod" in this time range. The
       * widgets still filter by "prod", so the control shows "prod" rather
       * than scoping the board to a different cluster, or reading "All".
       */
      getTelemetryAttributeValuesMock.mockResolvedValue(["staging"]);

      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
      ]);

      const select: HTMLElement = await waitForOptions();

      expect(optionLabels(select)).toEqual(["All", "prod", "staging"]);
      expect(shown(select)).toBe("prod");
      expect(resolvedFilter(state.variables[0]!)).toEqual({ scalar: "prod" });
    });
  });

  describe("fetching the options", () => {
    test("the variable's attribute key is what gets asked for", async () => {
      renderToolbar([telemetryVariable({ defaultValue: "prod" })]);

      await waitForOptions();

      expect(getTelemetryAttributeValuesMock).toHaveBeenCalledWith({
        attributeKey: ATTRIBUTE_KEY,
      });
    });

    test('while values load the select is disabled and reads "Loading…"', async () => {
      let releaseValues: (values: Array<string>) => void = (): void => {
        // Replaced synchronously by the executor below.
      };

      getTelemetryAttributeValuesMock.mockImplementation((): unknown => {
        return new Promise<Array<string>>(
          (resolve: (values: Array<string>) => void): void => {
            releaseValues = resolve;
          },
        );
      });

      renderToolbar([telemetryVariable({ defaultValue: "prod" })]);

      expect(getSelect()).toBeDisabled();
      expect(shown(getSelect())).toBe("Loading…");

      await act(async (): Promise<void> => {
        releaseValues(OPTIONS);
      });

      expect(getSelect()).not.toBeDisabled();
      expect(optionLabels(getSelect())).toEqual(["All", "prod", "staging"]);
      expect(shown(getSelect())).toBe("prod");
    });

    test("a failed fetch leaves the control usable and still showing the default", async () => {
      getTelemetryAttributeValuesMock.mockRejectedValue(
        new Error("attribute values unavailable"),
      );

      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
      ]);

      const select: HTMLElement = await waitForOptions();

      // No values came back, but the widgets are still filtered by "prod".
      expect(optionLabels(select)).toEqual(["All", "prod"]);
      expect(shown(select)).toBe("prod");
      expect(resolvedFilter(state.variables[0]!)).toEqual({ scalar: "prod" });
    });

    test("a failed fetch with no default or selection stays on All", async () => {
      getTelemetryAttributeValuesMock.mockRejectedValue(
        new Error("attribute values unavailable"),
      );

      renderToolbar([telemetryVariable({})]);

      const select: HTMLElement = await waitForOptions();

      expect(optionLabels(select)).toEqual(["All"]);
      expect(shown(select)).toBe("All");
    });
  });

  describe("a value missing from the fetched options", () => {
    /*
     * The option list is not every value the attribute has: the server
     * returns the first 100 in ascending order, from the last day only. A
     * variable's default is free text, and a selection can come from the URL,
     * so the value in effect can be missing from the list and still match
     * data. The widgets filter by it regardless. The select used to have no
     * option for it, so the browser showed the first one, "All", over widgets
     * that were filtered.
     */
    const FIRST_HUNDRED: Array<string> = Array.from(
      { length: 100 },
      (_unused: unknown, index: number): string => {
        return `cluster-${String(index).padStart(3, "0")}`;
      },
    );

    test("a default past the first 100 values reads as itself, not All", async () => {
      getTelemetryAttributeValuesMock.mockResolvedValue(FIRST_HUNDRED);

      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "zeta" }),
      ]);

      const select: HTMLElement = await waitForOptions();

      expect(shown(select)).toBe("zeta");
      expect(shown(select)).toBe("zeta");
      expect(optionLabels(select)).toEqual(["All", "zeta", ...FIRST_HUNDRED]);
      expect(resolvedFilter(state.variables[0]!)).toEqual({ scalar: "zeta" });
      expect(
        DashboardVariableInterpolation.applyToAttributes({}, state.variables),
      ).toEqual({ [ATTRIBUTE_KEY]: "zeta" });
    });

    test("a selection missing from the options reads as itself", async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod", selectedValue: "zeta" }),
      ]);

      const select: HTMLElement = await waitForOptions();

      expect(shown(select)).toBe("zeta");
      expect(shown(select)).toBe("zeta");
      expect(optionLabels(select)).toEqual(["All", "zeta", "prod", "staging"]);
      expect(resolvedFilter(state.variables[0]!)).toEqual({ scalar: "zeta" });
    });

    test("a listed value is not offered twice", async () => {
      renderToolbar([telemetryVariable({ defaultValue: "staging" })]);

      const select: HTMLElement = await waitForOptions();

      expect(optionLabels(select)).toEqual(["All", "prod", "staging"]);
      expect(shown(select)).toBe("staging");
    });

    test("the extra option goes away once the user picks something else", async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "zeta" }),
      ]);

      selectValue(await waitForOptions(), "staging");

      expect(shown(getSelect())).toBe("staging");
      expect(optionLabels(getSelect())).toEqual(["All", "prod", "staging"]);
      expect(resolvedFilter(state.variables[0]!)).toEqual({
        scalar: "staging",
      });

      selectValue(getSelect(), "");

      expect(shown(getSelect())).toBe("All");
      expect(optionLabels(getSelect())).toEqual(["All", "prod", "staging"]);
      expect(resolvedFilter(state.variables[0]!)).toBeUndefined();
    });

    test("while values load it still reads Loading…, not the value", async () => {
      let releaseValues: (values: Array<string>) => void = (): void => {
        // Replaced synchronously by the executor below.
      };

      getTelemetryAttributeValuesMock.mockImplementation((): unknown => {
        return new Promise<Array<string>>(
          (resolve: (values: Array<string>) => void): void => {
            releaseValues = resolve;
          },
        );
      });

      renderToolbar([telemetryVariable({ defaultValue: "zeta" })]);

      expect(shown(getSelect())).toBe("Loading…");

      await act(async (): Promise<void> => {
        releaseValues(OPTIONS);
      });

      expect(optionLabels(getSelect())).toEqual([
        "All",
        "zeta",
        "prod",
        "staging",
      ]);
      expect(shown(getSelect())).toBe("zeta");
    });

    test("a multi-select keeps and names a picked value the options do not list", async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ isMultiSelect: true, selectedValues: ["zeta"] }),
      ]);

      await waitFor((): void => {
        expect(screen.getByRole("button")).not.toBeDisabled();
      });

      expect(screen.getByRole("button")).toHaveTextContent("zeta");
      expect(resolvedFilter(state.variables[0]!)).toEqual({ multi: ["zeta"] });

      fireEvent.click(screen.getByRole("button"));
      fireEvent.click(screen.getByRole("checkbox", { name: "staging" }));

      // Ticking a listed value adds to the selection; "zeta" is not dropped.
      expect(state.variables[0]!.selectedValues).toEqual(["zeta", "staging"]);
      expect(
        screen.getByRole("button", { name: "Cluster: 2 selected" }),
      ).toBeInTheDocument();
      expect(resolvedFilter(state.variables[0]!)).toEqual({
        multi: ["zeta", "staging"],
      });

      // And it is listed, so that it can be taken back.
      fireEvent.click(screen.getByRole("checkbox", { name: "zeta" }));

      expect(state.variables[0]!.selectedValues).toEqual(["staging"]);
    });
  });

  describe("custom list variables", () => {
    test("options come from the comma-separated list, trimmed", () => {
      renderToolbar([customListVariable({ defaultValue: "eu-west-1" })]);

      expect(optionLabels(getSelect())).toEqual([
        "All",
        "eu-west-1",
        "us-east-1",
      ]);
      expect(shown(getSelect())).toBe("eu-west-1");
    });

    test('picking "All" stays on "All"', () => {
      const state: ToolbarState = renderToolbar([
        customListVariable({ defaultValue: "eu-west-1" }),
      ]);

      selectValue(getSelect(), "");

      expect(shown(getSelect())).toBe("All");
      expect(shown(getSelect())).toBe("All");
      expect(state.variables[0]!.selectedValue).toBe("");
    });

    test("no network call is made for a custom list", () => {
      renderToolbar([customListVariable({})]);

      expect(getTelemetryAttributeValuesMock).not.toHaveBeenCalled();
    });
  });

  describe("free-text variables", () => {
    test("the default is shown until the user types", () => {
      renderToolbar([textVariable({ defaultValue: "checkout" })]);

      expect(getTextInput()).toHaveValue("checkout");
    });

    test("clearing the box leaves it empty instead of restoring the default", () => {
      const state: ToolbarState = renderToolbar([
        textVariable({ defaultValue: "checkout" }),
      ]);

      fireEvent.change(getTextInput(), { target: { value: "" } });

      /*
       * Same defect, other control: with `||` the field refilled itself with
       * "checkout" the instant it was emptied, so the value could never be
       * cleared.
       */
      expect(getTextInput()).toHaveValue("");
      expect(state.variables[0]!.selectedValue).toBe("");
      expect(resolvedFilter(state.variables[0]!)).toBeUndefined();
    });

    test("typing replaces the default and is stored", () => {
      const state: ToolbarState = renderToolbar([
        textVariable({ defaultValue: "checkout" }),
      ]);

      fireEvent.change(getTextInput(), { target: { value: "payments" } });

      expect(getTextInput()).toHaveValue("payments");
      expect(state.variables[0]!.selectedValue).toBe("payments");
    });

    test("a cleared box can be typed into again", () => {
      renderToolbar([textVariable({ defaultValue: "checkout" })]);

      fireEvent.change(getTextInput(), { target: { value: "" } });
      fireEvent.change(getTextInput(), { target: { value: "payments" } });

      expect(getTextInput()).toHaveValue("payments");
    });
  });

  describe("several variables on one toolbar", () => {
    test("each is labelled and rendered with its own control", async () => {
      renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
        customListVariable({ defaultValue: "eu-west-1" }),
        textVariable({ defaultValue: "checkout" }),
      ]);

      await waitForOptions();

      expect(screen.getByText("Cluster")).toBeInTheDocument();
      expect(screen.getByText("Region")).toBeInTheDocument();
      expect(screen.getByText("Service")).toBeInTheDocument();
      expect(screen.getAllByRole("combobox")).toHaveLength(2);
      expect(screen.getAllByRole("textbox")).toHaveLength(1);
    });

    test('picking "All" on one leaves the others on their defaults', async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
        customListVariable({ defaultValue: "eu-west-1" }),
      ]);

      selectValue(await waitForOptions(0), "");

      expect(shown(getSelect(0))).toBe("All");
      expect(shown(getSelect(1))).toBe("eu-west-1");
      expect(state.variables[1]!.selectedValue).toBeUndefined();
      expect(resolvedFilter(state.variables[1]!)).toEqual({
        scalar: "eu-west-1",
      });
    });

    test("a second variable changing does not resurrect the first one's default", async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ defaultValue: "prod" }),
        customListVariable({ defaultValue: "eu-west-1" }),
      ]);

      selectValue(await waitForOptions(0), "");
      selectValue(getSelect(1), "us-east-1");

      /*
       * The re-render that the second variable forces is exactly where the
       * first one used to jump back to "prod".
       */
      expect(shown(getSelect(0))).toBe("All");
      expect(shown(getSelect(0))).toBe("All");
      expect(shown(getSelect(1))).toBe("us-east-1");
      expect(state.variables[0]!.selectedValue).toBe("");
    });

    test("the variable label falls back to the name when unset", () => {
      renderToolbar([customListVariable({ label: undefined })]);

      expect(screen.getByText("region")).toBeInTheDocument();
    });
  });

  describe("multi-select variables", () => {
    test('the button reads "All" while nothing is picked, default or not', async () => {
      renderToolbar([
        telemetryVariable({ isMultiSelect: true, defaultValue: "prod" }),
      ]);

      await waitFor((): void => {
        expect(screen.getByRole("button")).not.toBeDisabled();
      });

      expect(screen.getByRole("button")).toHaveTextContent("All");
    });

    test("picking and then clearing values returns the button to All", async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ isMultiSelect: true, defaultValue: "prod" }),
      ]);

      await waitFor((): void => {
        expect(screen.getByRole("button")).not.toBeDisabled();
      });

      fireEvent.click(screen.getByRole("button"));
      fireEvent.click(screen.getByRole("checkbox", { name: "staging" }));

      expect(state.variables[0]!.selectedValues).toEqual(["staging"]);
      expect(
        screen.getByRole("button", { name: /staging/ }),
      ).toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Clear" }));

      expect(state.variables[0]!.selectedValues).toEqual([]);
      expect(screen.getAllByRole("button")[0]).toHaveTextContent("All");
    });
  });

  /*
   * A picker lists the first values of its attribute by name. Of a project
   * with more hosts, services or pods, the others are found by typing (issue
   * #20427).
   */
  describe("an attribute with more values than its picker lists", () => {
    const FIRST_HOSTS: Array<string> = Array.from(
      { length: ATTRIBUTE_VALUES_LIMIT },
      (_: unknown, place: number): string => {
        return `host-${String(place).padStart(3, "0")}`;
      },
    );

    // The parts of a name that the server was asked for, in turn.
    const askedFor: () => Array<string | undefined> = (): Array<
      string | undefined
    > => {
      return getTelemetryAttributeValuesMock.mock.calls.map(
        (call: Array<unknown>): string | undefined => {
          return (call[0] as { searchText?: string | undefined }).searchText;
        },
      );
    };

    const openMultiSelect: () => Promise<void> = async (): Promise<void> => {
      await waitFor((): void => {
        expect(screen.getByRole("button")).not.toBeDisabled();
      });
      fireEvent.click(screen.getByRole("button"));
    };

    beforeEach((): void => {
      getTelemetryAttributeValuesMock.mockImplementation(
        async (asked: {
          searchText?: string | undefined;
        }): Promise<Array<string>> => {
          if (!asked.searchText) {
            return FIRST_HOSTS;
          }
          return "host-149".includes(asked.searchText) ? ["host-149"] : [];
        },
      );
    });

    afterEach((): void => {
      jest.useRealTimers();
    });

    test("typing finds one that is not among the first, once the reader stops", async () => {
      const state: ToolbarState = renderToolbar([telemetryVariable()]);
      const select: HTMLElement = await waitForOptions();

      jest.useFakeTimers();
      for (const typed of ["1", "14", "149"]) {
        fireEvent.change(select, { target: { value: typed } });
      }
      expect(screen.queryAllByRole("option")).toEqual([]);
      expect(screen.getByText("Loading...")).toBeInTheDocument();
      await act(async (): Promise<void> => {
        jest.advanceTimersByTime(1000);
      });

      expect(askedFor()).toEqual([undefined, "149"]);
      fireEvent.click(screen.getByRole("option", { name: "host-149" }));
      expect(shown(getSelect())).toBe("host-149");
      expect(resolvedFilter(state.variables[0]!)).toEqual({
        scalar: "host-149",
      });
      expect(optionLabels(getSelect())).toEqual([
        "All",
        ...FIRST_HOSTS,
        "host-149",
      ]);
    });

    test("a name that no value has says so once the server has answered", async () => {
      renderToolbar([telemetryVariable()]);
      const select: HTMLElement = await waitForOptions();

      jest.useFakeTimers();
      fireEvent.change(select, { target: { value: "zeta" } });
      expect(screen.queryByText("No matches found")).toBeNull();
      await act(async (): Promise<void> => {
        jest.advanceTimersByTime(1000);
      });

      expect(screen.getByText("No matches found")).toBeInTheDocument();
    });

    test("a multi-select has a field to find it with, and lists what was found", async () => {
      const state: ToolbarState = renderToolbar([
        telemetryVariable({ isMultiSelect: true }),
      ]);
      await openMultiSelect();
      const search: HTMLElement = screen.getByRole("textbox", {
        name: "Search values",
      });

      jest.useFakeTimers();
      fireEvent.change(search, { target: { value: "149" } });
      expect(screen.queryAllByRole("checkbox")).toEqual([]);
      expect(screen.getByText("Loading...")).toBeInTheDocument();
      await act(async (): Promise<void> => {
        jest.advanceTimersByTime(1000);
      });

      expect(screen.queryByText("Loading...")).toBeNull();
      expect(screen.getAllByRole("checkbox")).toHaveLength(1);
      fireEvent.click(screen.getByRole("checkbox", { name: "host-149" }));
      expect(state.variables[0]!.selectedValues).toEqual(["host-149"]);

      fireEvent.change(search, { target: { value: "" } });
      expect(screen.getAllByRole("checkbox")).toHaveLength(
        FIRST_HOSTS.length + 1,
      );
      fireEvent.click(screen.getByRole("checkbox", { name: "host-149" }));
      expect(state.variables[0]!.selectedValues).toEqual([]);
      expect(askedFor()).toEqual([undefined, "149"]);
    });

    test("a list that holds every value is searched on the page alone", async () => {
      getTelemetryAttributeValuesMock.mockResolvedValue(
        FIRST_HOSTS.slice(0, 20),
      );
      renderToolbar([telemetryVariable({ isMultiSelect: true })]);
      await openMultiSelect();

      jest.useFakeTimers();
      fireEvent.change(screen.getByRole("textbox"), {
        target: { value: "HOST-01" },
      });
      expect(screen.getAllByRole("checkbox")).toHaveLength(10);
      await act(async (): Promise<void> => {
        jest.advanceTimersByTime(1000);
      });

      expect(askedFor()).toEqual([undefined]);
    });

    test("a multi-select of a few values has no field to search them", async () => {
      getTelemetryAttributeValuesMock.mockResolvedValue(OPTIONS);
      renderToolbar([telemetryVariable({ isMultiSelect: true })]);
      await openMultiSelect();

      expect(screen.getAllByRole("checkbox")).toHaveLength(OPTIONS.length);
      expect(screen.queryByRole("textbox")).toBeNull();
    });
  });

  test("no variables renders nothing at all", () => {
    const { container }: { container: HTMLElement } = render(
      <DashboardVariableSelector
        variables={[]}
        onVariableValueChange={(): void => {
          // Never called: there is nothing to change.
        }}
      />,
    );

    expect(container).toBeEmptyDOMElement();
  });
});
