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
  within,
} from "@testing-library/react";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import IncidentPrivacyRule from "../../../../Models/DatabaseModels/IncidentPrivacyRule";
import Label from "../../../../Models/DatabaseModels/Label";
import ListResult from "../../../../Types/BaseDatabase/ListResult";
import ErrorBoundary from "../../../../UI/Components/ErrorBoundary";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import Fields from "../../../../UI/Components/Forms/Types/Fields";
import { HELP_MODAL_TEST_ID } from "../../../../UI/Components/Help/HelpModal";
import Column from "../../../../UI/Components/ModelTable/Column";
import ModelTable from "../../../../UI/Components/ModelTable/ModelTable";
import ruleCriteriaTable, {
  RuleCriteriaTableLibrary,
} from "../../../../UI/Components/RuleCriteria/LazyRuleCriteriaTable";
import getRuleCriteriaTableConfiguration from "../../../../UI/Components/RuleCriteria/RuleCriteriaModelTable";
import RuleCriteriaSummary, {
  getRuleCriteriaSummaryText,
} from "../../../../UI/Components/RuleCriteria/RuleCriteriaSummary";
import { getRuleCriteriaTableHelpContent } from "../../../../UI/Components/RuleCriteria/RuleCriteriaTableHelp";
import FieldType from "../../../../UI/Components/Types/FieldType";
import { LazyLibrary } from "../../../../UI/Utils/LazyLibrary";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";

/*
 * A list of rules says what each rule matches, and its help what a condition
 * can say (#22229). Every page with a list reaches ModelTable, and what reads
 * a rule's conditions came with every one, some 12 KB as a browser is sent
 * them (packages/Common/Scripts/first-load-budgets.js). It is a file of its
 * own now (LazyRuleCriteriaTable), which a list of rules asks for as it
 * draws, beside its rows.
 *
 * These hold that file back until the test lets it arrive, so a list of
 * rules is seen before and after, and pin the imports that keep it out of
 * every other list.
 */

jest.mock("../../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return ["ProjectAdmin"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): null => {
        return null;
      },
    },
  };
});

const UI_ROOT: string = path.resolve(__dirname, "../../../../UI");

const read: (file: string) => string = (file: string): string => {
  return fs.readFileSync(path.join(UI_ROOT, file), "utf8");
};

interface HeldLoad {
  resolve: (value: unknown) => void;
  reject: (error: unknown) => void;
}

// What the real load would have done: LazyLibrary.load, not held back.
const realLoad: () => Promise<unknown> = LazyLibrary.prototype.load;
const realGetLoaded: () => unknown = LazyLibrary.prototype.getLoaded;

// The file, asked for and not yet let arrive.
let held: Array<HeldLoad> = [];
// How often it was asked for.
let asked: number = 0;
// Set when a test has it there already, and once it has arrived.
let loaded: RuleCriteriaTableLibrary | null = null;

const LIBRARY: RuleCriteriaTableLibrary = {
  RuleCriteriaSummary: RuleCriteriaSummary,
  getRuleCriteriaSummaryText: getRuleCriteriaSummaryText,
  getRuleCriteriaTableHelpContent: getRuleCriteriaTableHelpContent,
};

const tick: () => Promise<void> = async (): Promise<void> => {
  await new Promise((resolve: (value: unknown) => void) => {
    setTimeout(resolve, 0);
  });
};

const settle: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    await tick();
    await tick();
  });
};

const arrive: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    loaded = LIBRARY;

    while (held.length > 0) {
      (held.shift() as HeldLoad).resolve(LIBRARY);
    }

    await tick();
  });
};

const failLoad: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    while (held.length > 0) {
      (held.shift() as HeldLoad).reject(
        new Error("The file could not be read"),
      );
    }

    await tick();
  });
};

beforeEach(() => {
  held = [];
  asked = 0;
  loaded = null;

  jest.spyOn(LazyLibrary.prototype, "getLoaded").mockImplementation(function (
    this: LazyLibrary<unknown>,
  ): unknown {
    return this === (ruleCriteriaTable as LazyLibrary<unknown>)
      ? loaded
      : realGetLoaded.call(this);
  });

  jest.spyOn(LazyLibrary.prototype, "load").mockImplementation(function (
    this: LazyLibrary<unknown>,
  ): Promise<unknown> {
    if (this !== (ruleCriteriaTable as LazyLibrary<unknown>)) {
      return realLoad.call(this);
    }

    asked = asked + 1;

    if (loaded) {
      return Promise.resolve(loaded);
    }

    return new Promise(
      (
        resolve: (value: unknown) => void,
        reject: (error: unknown) => void,
      ): void => {
        held.push({ resolve, reject });
      },
    );
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

// A rule's form: a match field on the "match-criteria" step, and its name.
const RULE_FIELDS: Fields<IncidentPrivacyRule> = [
  {
    field: { incidentTitlePattern: true },
    title: "Incident Title",
    stepId: "match-criteria",
    fieldType: FormFieldSchemaType.Text,
  },
  {
    field: { name: true },
    title: "Name",
    stepId: "name",
    fieldType: FormFieldSchemaType.Text,
  },
];

const RULE_COLUMNS: Array<Column<IncidentPrivacyRule>> = [
  { field: { name: true }, title: "Name", type: FieldType.Text },
];

const RULE_SENTENCE: string = "Incident Title matches pattern “payroll”";
const HELP_OF_THE_PAGE: string = "The page's own words on it.";

function rule(): IncidentPrivacyRule {
  const item: IncidentPrivacyRule = new IncidentPrivacyRule();
  item._id = "11111111-1111-4111-8111-111111111111";
  item.name = "Payroll incidents";
  item.incidentTitlePattern = "payroll";

  return item;
}

// A list's rows, as the API answers: nothing reaches the network.
function answers(rows: Array<unknown>): typeof ModelAPI {
  return {
    getList: async (data: {
      skip: number;
      limit: number;
    }): Promise<ListResult<never>> => {
      return {
        data: rows as Array<never>,
        count: rows.length,
        skip: data.skip,
        limit: data.limit,
      };
    },
  } as unknown as typeof ModelAPI;
}

const RulesList: () => ReactElement = (): ReactElement => {
  return (
    <ModelTable<IncidentPrivacyRule>
      modelType={IncidentPrivacyRule}
      modelAPI={answers([rule()])}
      id="incident-privacy-rules-table"
      userPreferencesKey="incident-privacy-rules-table"
      name="Incident Privacy Rules"
      isCreateable={false}
      isEditable={false}
      isDeleteable={false}
      isViewable={false}
      cardProps={{ title: "Incident Privacy Rules", description: "" }}
      formFields={RULE_FIELDS}
      columns={RULE_COLUMNS}
      filters={[]}
      helpContent={{
        title: "How privacy rules work",
        markdown: `## Match Criteria\n\n${HELP_OF_THE_PAGE}`,
      }}
      noItemsMessage="No rules."
      showRefreshButton={false}
    />
  );
};

// Opens the list's help from its card's menu, at its section on conditions.
async function openHelpOnConditions(): Promise<HTMLElement> {
  fireEvent.click(screen.getByRole("button", { name: "More options" }));
  fireEvent.click(await screen.findByRole("menuitem", { name: "Help" }));

  const help: HTMLElement = await screen.findByTestId(HELP_MODAL_TEST_ID);
  const section: HTMLElement | null = within(help).queryByRole("button", {
    name: "Match Criteria",
    expanded: false,
  });

  if (section) {
    fireEvent.click(section);
  }

  return help;
}

function matchCriteriaColumn(): Column<IncidentPrivacyRule> {
  return getRuleCriteriaTableConfiguration<IncidentPrivacyRule>({
    model: new IncidentPrivacyRule(),
    formFields: RULE_FIELDS,
    columns: RULE_COLUMNS,
    filters: [],
  }).columns.find((column: Column<IncidentPrivacyRule>): boolean => {
    return column.id === "rule-criteria";
  })!;
}

describe("a list of rules, and the file with what it says of them", () => {
  test("asks for it as it draws, beside its rows, and says each rule's conditions once it is there", async () => {
    render(<RulesList />);

    // Before a row is there: the two are asked for together.
    expect(asked).toBeGreaterThan(0);
    expect(screen.queryByText("Payroll incidents")).toBeNull();

    await settle();

    // The rows came first: a loading line where the conditions will be.
    expect(screen.getByText("Payroll incidents")).toBeInTheDocument();
    expect(screen.getByText("Match Criteria")).toBeInTheDocument();
    expect(screen.queryByTestId("rule-criteria-summary")).toBeNull();
    expect(screen.getByTestId("rule-criteria-loading")).toBeInTheDocument();

    await arrive();

    expect(screen.getByTestId("rule-criteria-summary")).toHaveTextContent(
      RULE_SENTENCE,
    );
    expect(screen.queryByTestId("rule-criteria-loading")).toBeNull();
  });

  test("once it is there, a rule's conditions are in its row's first frame", () => {
    loaded = LIBRARY;

    render(<>{matchCriteriaColumn().getElement!(rule())}</>);

    expect(screen.getByTestId("rule-criteria-summary")).toHaveTextContent(
      RULE_SENTENCE,
    );
    expect(screen.queryByTestId("rule-criteria-loading")).toBeNull();
  });

  test("its help is the page's own, then what a condition of this page can say", async () => {
    render(<RulesList />);
    await settle();

    const help: HTMLElement = await openHelpOnConditions();

    expect(await within(help).findByText(HELP_OF_THE_PAGE)).toBeVisible();

    // In the open dialog too: it says what the list knows by now.
    await arrive();

    // As markdown: jest stands in for what draws it.
    expect(help).toHaveTextContent("**All incidents**");
    expect(help).toHaveTextContent("**Only incidents that match conditions**");
    expect(help).not.toHaveTextContent(HELP_OF_THE_PAGE);
  });

  test("a file that does not arrive reaches the page's error boundary, not an empty column", async () => {
    jest.spyOn(console, "error").mockImplementation(() => {
      return;
    });

    render(
      <ErrorBoundary>
        <RulesList />
      </ErrorBoundary>,
    );
    await settle();
    await failLoad();

    expect(screen.getByTestId("error-boundary-fallback")).toBeInTheDocument();
    expect(screen.queryByText("Payroll incidents")).toBeNull();
  });

  test("exports a rule's conditions in the words of its cell", async () => {
    const column: Column<IncidentPrivacyRule> = matchCriteriaColumn();

    loaded = LIBRARY;

    expect(column.getExportValue!(rule())).toBe(RULE_SENTENCE);
  });
});

describe("a list of anything else", () => {
  test("never asks for it, and keeps its columns and its help", async () => {
    const label: Label = new Label();
    label._id = "11111111-1111-4111-8111-111111111112";
    label.name = "production";

    render(
      <ModelTable<Label>
        modelType={Label}
        modelAPI={answers([label])}
        id="labels-table"
        userPreferencesKey="labels-table"
        name="Labels"
        isCreateable={false}
        isEditable={false}
        isDeleteable={false}
        isViewable={false}
        cardProps={{ title: "Labels", description: "" }}
        formFields={[
          {
            field: { name: true },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
          },
        ]}
        columns={[
          { field: { name: true }, title: "Name", type: FieldType.Text },
        ]}
        filters={[]}
        helpContent={{
          title: "How labels work",
          markdown: `## Match Criteria\n\n${HELP_OF_THE_PAGE}`,
        }}
        noItemsMessage="No labels."
        showRefreshButton={false}
      />,
    );
    await settle();

    expect(screen.getByText("production")).toBeInTheDocument();
    expect(asked).toBe(0);
    expect(screen.queryByText("Match Criteria")).toBeNull();

    expect(
      await within(await openHelpOnConditions()).findByText(HELP_OF_THE_PAGE),
    ).toBeVisible();
  });
});

/*
 * What brings the reading of a condition with it. TableFirstLoadBuild.test.ts
 * holds the built table to the same: this one names the import that broke it.
 */
const READS_CONDITIONS: ReadonlyArray<string> = [
  "RuleCriteriaSummary",
  "RuleCriteriaTableHelp",
  "RuleCriteriaFields",
  "RuleCriteriaSubjectCopy",
  "RuleCriteriaFieldRegistry",
  "RuleCriteriaMatcher",
];

const IMPORT_STATEMENT: RegExp = /^import\s[\s\S]*?from\s+"([^"]+)";/gm;

// The modules a file imports as it loads: not its types, nor its import()s.
function staticImportsOf(file: string): Array<string> {
  return Array.from(read(file).matchAll(IMPORT_STATEMENT))
    .filter((match: RegExpMatchArray): boolean => {
      return !match[0].startsWith("import type ");
    })
    .map((match: RegExpMatchArray): string => {
      return path.posix.basename(match[1]!);
    });
}

describe("the imports that keep it out of every other list's first load", () => {
  test.each([
    "Components/ModelTable/ModelTable.tsx",
    "Components/RuleCriteria/RuleCriteriaModelTable.tsx",
    "Components/RuleCriteria/LazyRuleCriteriaTable.tsx",
  ])("%s imports nothing that reads a condition", (file: string) => {
    const imported: Array<string> = staticImportsOf(file);

    expect(imported.length).toBeGreaterThan(0);
    expect(
      imported.filter((module: string): boolean => {
        return READS_CONDITIONS.includes(module);
      }),
    ).toEqual([]);
  });

  test("LazyRuleCriteriaTable loads both parts with import()", () => {
    const source: string = read(
      "Components/RuleCriteria/LazyRuleCriteriaTable.tsx",
    );

    expect(source).toContain('import("./RuleCriteriaSummary")');
    expect(source).toContain('import("./RuleCriteriaTableHelp")');
  });
});
