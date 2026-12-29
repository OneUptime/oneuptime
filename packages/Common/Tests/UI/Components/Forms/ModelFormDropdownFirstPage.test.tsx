import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A MODEL FORM READS THE FIRST PAGE OF A DROPDOWN'S RECORDS (#12413).
 *
 * A form read up to 10,000 records of every dropdown over a model before it
 * drew - and each record's labels, for a multi-select - though the dropdown
 * shows 50 at a time and searches the server as it is typed in. It now
 * reads the page the dropdown opens on: 50 records, in the field's order.
 * So that no record is hidden by it:
 *
 *   - typing in the dropdown searches the server, so a record past the
 *     first page is found and picked, and the list says when there are more
 *     than it shows ("Search to find more.");
 *   - the values a record holds past the first page are read by id, and a
 *     value picked from a search is named by the pick, so the summary step
 *     and the dropdown name them; a value no record answers for is shown by
 *     what it holds, as before;
 *   - "Select items by Labels" stays as it was - every record under its
 *     labels - its list read when the link is pressed rather than before
 *     the form draws.
 *
 * The real ModelForm, BasicForm, FormField, EntityDropdown, FormSummary,
 * Modal and CategoryCheckbox, over a pretend server holding 10,050 monitors:
 * it answers a read by id, a search by name, the order asked for and the
 * page asked for, as the real one does.
 */

let permissionsForTest: Array<unknown> = [];

jest.mock("../../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return permissionsForTest;
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<unknown> } => {
        return { globalPermissions: permissionsForTest };
      },
    },
  };
});

jest.mock("../../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

interface ListArgs {
  modelType: { new (): { tableName: string | null } };
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
  limit: number;
  skip: number;
}

interface ListAnswer {
  data: Array<unknown>;
  count: number;
  skip: number;
  limit: number;
}

// What the form and its dropdowns asked the server for, in order.
interface ListCall {
  tableName: string;
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
  limit: number;
  rowsAnswered: number;
}

let listCalls: Array<ListCall> = [];

// How many records each table holds.
let tableSizes: Record<string, number> = {};

// The tables whose read with the records' labels fails.
let failingLabelledReads: Array<string> = [];

// Whether answers wait to be let go (letAnswersGo).
let isHoldingAnswers: boolean = false;
let heldAnswers: Array<() => void> = [];

// The record an edit reads.
let recordToEdit: unknown = null;

jest.mock("../../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: async (): Promise<unknown> => {
        return recordToEdit;
      },
      getList: async (data: ListArgs): Promise<ListAnswer> => {
        return answerList(data);
      },
      count: async (): Promise<number> => {
        return 0;
      },
      createOrUpdate: async (): Promise<null> => {
        return null;
      },
    },
  };
});

jest.mock("../../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyMessage: (err: unknown): string => {
        return (err as { message?: string })?.message || "Server Error";
      },
    },
  };
});

import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../../Models/DatabaseModels/IncidentSeverity";
import Label from "../../../../Models/DatabaseModels/Label";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import Includes from "../../../../Types/BaseDatabase/Includes";
import Search from "../../../../Types/BaseDatabase/Search";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import Color from "../../../../Types/Color";
import ObjectID from "../../../../Types/ObjectID";
import { JSONObject } from "../../../../Types/JSON";
import Permission from "../../../../Types/Permission";
import { ENTITY_DROPDOWN_PAGE_SIZE } from "../../../../UI/Components/EntityDropdown/EntityDropdownPage";
import BasicForm from "../../../../UI/Components/Forms/BasicForm";
import ModelForm, { FormType } from "../../../../UI/Components/Forms/ModelForm";
import Field from "../../../../UI/Components/Forms/Types/Field";
import Fields from "../../../../UI/Components/Forms/Types/Fields";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import PermissionGate from "../../../../UI/Utils/PermissionGate";
import { searchedWords } from "../../../Helpers/SearchedWords";

const MANY_MONITORS: number = 10050;

const ID_TAGS: Record<string, string> = {
  Monitor: "8bbb",
  IncidentSeverity: "8ccc",
};

const NAME_PREFIXES: Record<string, string> = {
  Monitor: "Monitor",
  IncidentSeverity: "Severity",
};

// The id of a table's record, by its number from 1.
function rowId(tableName: string, index: number): string {
  return `0193c0de-0000-4aaa-${ID_TAGS[tableName] || "8eee"}-${String(
    index,
  ).padStart(12, "0")}`;
}

// Its name: "Monitor 00007". Names sort as the records are numbered.
function rowName(tableName: string, index: number): string {
  return `${NAME_PREFIXES[tableName] || "Record"} ${String(index).padStart(
    5,
    "0",
  )}`;
}

const PRODUCTION_ID: string = "0193c0de-0000-4aaa-8ddd-000000000001";
const STAGING_ID: string = "0193c0de-0000-4aaa-8ddd-000000000002";

function labelNamed(id: string, name: string): Label {
  const label: Label = new Label();
  label._id = id;
  label.name = name;
  label.color = new Color("#6366f1");
  return label;
}

/*
 * A monitor's labels: every even one is Production, every fifth Staging -
 * so some carry both, and some none.
 */
function labelNamesOf(index: number): Array<string> {
  const names: Array<string> = [];

  if (index % 2 === 0) {
    names.push("Production");
  }

  if (index % 5 === 0) {
    names.push("Staging");
  }

  return names;
}

function buildRow(
  tableName: string,
  index: number,
  withLabels: boolean,
): unknown {
  if (tableName === "IncidentSeverity") {
    const severity: IncidentSeverity = new IncidentSeverity();
    severity._id = rowId(tableName, index);
    severity.name = rowName(tableName, index);
    severity.color = new Color("#dc2626");
    return severity;
  }

  const monitor: Monitor = new Monitor();
  monitor._id = rowId(tableName, index);
  monitor.name = rowName(tableName, index);

  if (withLabels) {
    monitor.labels = labelNamesOf(index).map((name: string): Label => {
      return name === "Production"
        ? labelNamed(PRODUCTION_ID, "Production")
        : labelNamed(STAGING_ID, "Staging");
    });
  }

  return monitor;
}

/*
 * The pretend server: a table's records by number, narrowed by a read by id
 * or a search by name, in the order asked for (by name, either way; else by
 * number), one page of them.
 */
async function answerList(data: ListArgs): Promise<ListAnswer> {
  const tableName: string = new data.modelType().tableName || "";
  const call: ListCall = {
    tableName: tableName,
    query: { ...(data.query || {}) },
    select: { ...(data.select || {}) },
    sort: { ...(data.sort || {}) },
    limit: data.limit,
    rowsAnswered: 0,
  };

  listCalls.push(call);

  if (isHoldingAnswers) {
    await new Promise<void>((resolve: () => void) => {
      heldAnswers.push(resolve);
    });
  } else {
    // Cross a task boundary, as a real request does.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  }

  const readsLabels: boolean = "labels" in call.select;

  if (readsLabels && failingLabelledReads.includes(tableName)) {
    throw new Error("The monitors and their labels could not be read.");
  }

  let indexes: Array<number> = Array.from(
    { length: tableSizes[tableName] || 0 },
    (_value: unknown, at: number): number => {
      return at + 1;
    },
  );

  const byId: unknown = call.query["_id"];

  if (byId instanceof Includes) {
    const wanted: Set<string> = new Set(
      (byId.values as Array<unknown>).map((value: unknown): string => {
        return String(value);
      }),
    );

    indexes = indexes.filter((index: number): boolean => {
      return wanted.has(rowId(tableName, index));
    });
  }

  for (const word of searchedWords(call.query, "name")) {
    indexes = indexes.filter((index: number): boolean => {
      return rowName(tableName, index)
        .toLowerCase()
        .includes(word.toLowerCase());
    });
  }

  if (call.sort["name"] === SortOrder.Descending) {
    indexes.reverse();
  }

  const page: Array<number> = indexes.slice(data.skip, data.skip + data.limit);

  call.rowsAnswered = page.length;

  return {
    data: page.map((index: number): unknown => {
      return buildRow(tableName, index, readsLabels);
    }),
    count: indexes.length,
    skip: data.skip,
    limit: data.limit,
  };
}

const MONITORS_TITLE: string = "Monitors";
const SEVERITY_TITLE: string = "Severity";

function monitorsField(
  sort?: { [columnName: string]: SortOrder } | undefined,
): Field<Incident> {
  return {
    field: { monitors: true },
    title: MONITORS_TITLE,
    fieldType: FormFieldSchemaType.MultiSelectDropdown,
    dropdownModal: {
      type: Monitor,
      labelField: "name",
      valueField: "_id",
      ...(sort ? { sort: sort } : {}),
    },
    required: false,
  };
}

const SEVERITY_FIELD: Field<Incident> = {
  field: { incidentSeverity: true },
  title: SEVERITY_TITLE,
  fieldType: FormFieldSchemaType.Dropdown,
  dropdownModal: {
    type: IncidentSeverity,
    labelField: "name",
    valueField: "_id",
  },
  required: false,
};

const INCIDENT_ID: string = "0193c0de-0000-4aaa-8fff-000000000001";

async function drawCreateForm(
  fields: Fields<Incident>,
  options?: { hasSummary?: boolean },
): Promise<void> {
  await act(async (): Promise<void> => {
    render(
      <ModelForm<Incident>
        modelType={Incident}
        name="Create Incident"
        id="create-incident-form"
        formType={FormType.Create}
        submitButtonText="Create"
        onSuccess={() => {}}
        fields={fields}
        summary={options?.hasSummary ? { enabled: true } : undefined}
      />,
    );
  });

  await waitFor(() => {
    expect(
      screen.getByRole("button", {
        name: options?.hasSummary ? "Next" : "Create",
      }),
    ).toBeInTheDocument();
  });
}

async function drawEditForm(fields: Fields<Incident>): Promise<void> {
  await act(async (): Promise<void> => {
    render(
      <ModelForm<Incident>
        modelType={Incident}
        name="Edit Incident"
        id="edit-incident-form"
        formType={FormType.Update}
        modelIdToEdit={new ObjectID(INCIDENT_ID)}
        submitButtonText="Save"
        onSuccess={() => {}}
        fields={fields}
        summary={{ enabled: true }}
      />,
    );
  });

  await waitFor(() => {
    expect(screen.getByRole("button", { name: "Next" })).toBeInTheDocument();
  });
}

// An incident holding these monitors and this severity, as an edit reads it.
function incidentHolding(
  monitorIds: Array<string>,
  severityId?: string | undefined,
): Incident {
  const incident: Incident = new Incident();
  incident._id = INCIDENT_ID;
  incident.monitors = monitorIds.map((id: string): Monitor => {
    const monitor: Monitor = new Monitor();
    monitor._id = id;
    return monitor;
  });

  if (severityId) {
    const severity: IncidentSeverity = new IncidentSeverity();
    severity._id = severityId;
    incident.incidentSeverity = severity;
  }

  return incident;
}

function callsTo(tableName: string): Array<ListCall> {
  return listCalls.filter((call: ListCall): boolean => {
    return call.tableName === tableName;
  });
}

async function settle(ms: number = 20): Promise<void> {
  await act(async (): Promise<void> => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, ms);
    });
  });
}

async function letAnswersGo(): Promise<void> {
  isHoldingAnswers = false;

  await act(async (): Promise<void> => {
    for (const answer of heldAnswers.splice(0)) {
      answer();
    }

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 10);
    });
  });
}

async function openMonitorsMenu(): Promise<HTMLElement> {
  const input: HTMLElement = await screen.findByRole("combobox", {
    name: new RegExp(`^${MONITORS_TITLE}`),
  });

  await act(async (): Promise<void> => {
    fireEvent.focus(input);
  });

  // The search behind the menu answers after a task boundary.
  await settle();

  return screen.getByTestId("entity-dropdown-menu");
}

async function typeInMonitors(text: string): Promise<void> {
  const input: HTMLElement = screen.getByRole("combobox", {
    name: new RegExp(`^${MONITORS_TITLE}`),
  });

  await act(async (): Promise<void> => {
    fireEvent.change(input, { target: { value: text } });
  });

  // Past the search's debounce, and its answer.
  await settle(320);
}

function optionNames(menu: HTMLElement): Array<string> {
  return within(menu)
    .queryAllByRole("option")
    .map((option: HTMLElement): string => {
      return option.textContent?.trim() || "";
    });
}

describe("a model form over more than 10,000 records reads one page (#12413)", () => {
  beforeEach(() => {
    permissionsForTest = [Permission.ProjectOwner];
    PermissionGate.clearPermissionPropsCache();
    listCalls = [];
    tableSizes = { Monitor: MANY_MONITORS, IncidentSeverity: 4 };
    failingLabelledReads = [];
    isHoldingAnswers = false;
    heldAnswers = [];
    recordToEdit = null;
  });

  afterEach(async () => {
    await letAnswersGo();
    cleanup();
    jest.restoreAllMocks();
  });

  test("reads at most one page of each list as it opens, without the records' labels", async () => {
    await drawCreateForm([monitorsField(), SEVERITY_FIELD]);
    await settle();

    expect(callsTo("Monitor")).toHaveLength(1);

    const firstPage: ListCall = callsTo("Monitor")[0]!;

    expect(firstPage.limit).toBe(ENTITY_DROPDOWN_PAGE_SIZE);
    expect(firstPage.limit).toBeLessThanOrEqual(50);
    expect(firstPage.rowsAnswered).toBe(50);
    expect(firstPage.select).not.toHaveProperty("labels");
    // In the field's order: the server's own, for a field that names none.
    expect(firstPage.sort).toEqual({});

    expect(callsTo("IncidentSeverity")).toHaveLength(1);
    expect(callsTo("IncidentSeverity")[0]!.limit).toBe(50);

    // Of 10,054 records, the form read 54.
    expect(
      listCalls.reduce((total: number, call: ListCall): number => {
        return total + call.rowsAnswered;
      }, 0),
    ).toBe(54);
  });

  test("typing in the dropdown finds a record past the first page, on the server, and picks it", async () => {
    await drawCreateForm([monitorsField()]);

    const menu: HTMLElement = await openMonitorsMenu();

    expect(optionNames(menu)).not.toContain("Monitor 10042");

    await typeInMonitors("Monitor 10042");

    const searched: ListCall | undefined = callsTo("Monitor").find(
      (call: ListCall): boolean => {
        return call.query["name"] instanceof Search;
      },
    );

    expect(searched).toBeDefined();
    expect(searchedWords(searched!.query, "name")).toEqual([
      "Monitor",
      "10042",
    ]);
    expect(searched!.limit).toBe(50);
    // What a search finds is listed by name.
    expect(searched!.sort).toEqual({ name: SortOrder.Ascending });

    const found: HTMLElement = await within(
      screen.getByTestId("entity-dropdown-menu"),
    ).findByRole("option", { name: /Monitor 10042/ });

    await act(async (): Promise<void> => {
      fireEvent.click(found);
    });

    await waitFor(() => {
      expect(
        screen.getAllByText("Monitor 10042").length,
      ).toBeGreaterThanOrEqual(1);
    });
  });

  test("a list cut short says that a search finds more; a list that is all there does not", async () => {
    await drawCreateForm([monitorsField()]);

    const menu: HTMLElement = await openMonitorsMenu();

    await waitFor(() => {
      expect(optionNames(menu)).toHaveLength(50);
    });

    expect(
      within(menu).getByTestId("entity-dropdown-more-hint"),
    ).toHaveTextContent("Search to find more.");

    cleanup();
    listCalls = [];
    tableSizes = { Monitor: 3, IncidentSeverity: 4 };

    await drawCreateForm([monitorsField()]);

    const shortMenu: HTMLElement = await openMonitorsMenu();

    await waitFor(() => {
      expect(optionNames(shortMenu)).toEqual([
        "Monitor 00001",
        "Monitor 00002",
        "Monitor 00003",
      ]);
    });

    expect(
      within(shortMenu).queryByTestId("entity-dropdown-more-hint"),
    ).not.toBeInTheDocument();
  });

  test("the list opens in the field's order, as the form read its first page", async () => {
    await drawCreateForm([monitorsField({ name: SortOrder.Descending })]);

    expect(callsTo("Monitor")[0]!.sort).toEqual({
      name: SortOrder.Descending,
    });

    const menu: HTMLElement = await openMonitorsMenu();

    const opening: ListCall = callsTo("Monitor")[1]!;

    expect(opening.query["name"]).toBeUndefined();
    expect(opening.sort).toEqual({ name: SortOrder.Descending });
    expect(opening.select).toEqual(expect.objectContaining({ name: true }));

    await waitFor(() => {
      expect(optionNames(menu).slice(0, 3)).toEqual([
        "Monitor 10050",
        "Monitor 10049",
        "Monitor 10048",
      ]);
    });

    // The form's page and the menu's are one list: 50 entries, not 100.
    expect(optionNames(menu)).toHaveLength(50);
  });

  test("a field that names no order opens in the server's own, as the form read it", async () => {
    await drawCreateForm([monitorsField()]);
    await openMonitorsMenu();

    expect(callsTo("Monitor")[1]!.sort).toEqual({});
  });

  test("a picker in a form that reads no first page of its own opens by name, as before", async () => {
    const pickMonitors: Field<JSONObject> = {
      field: { monitors: true },
      title: MONITORS_TITLE,
      fieldType: FormFieldSchemaType.MultiSelectDropdown,
      dropdownModal: {
        type: Monitor,
        labelField: "name",
        valueField: "_id",
      },
      required: false,
    };

    await act(async (): Promise<void> => {
      render(
        <BasicForm
          id="pick-monitors-form"
          fields={[pickMonitors]}
          onSubmit={() => {}}
          submitButtonText="Save"
          disableAutofocus={true}
        />,
      );
    });

    const menu: HTMLElement = await openMonitorsMenu();

    // The dropdown's own search is its whole list: 50 by name.
    expect(callsTo("Monitor")).toHaveLength(1);
    expect(callsTo("Monitor")[0]!.sort).toEqual({
      name: SortOrder.Ascending,
    });
    expect(callsTo("Monitor")[0]!.limit).toBe(50);

    await waitFor(() => {
      expect(optionNames(menu)).toHaveLength(50);
    });
  });
});

describe("a stepped form's summary names what its dropdowns hold (#12413)", () => {
  beforeEach(() => {
    permissionsForTest = [Permission.ProjectOwner];
    PermissionGate.clearPermissionPropsCache();
    listCalls = [];
    tableSizes = { Monitor: MANY_MONITORS, IncidentSeverity: MANY_MONITORS };
    failingLabelledReads = [];
    isHoldingAnswers = false;
    heldAnswers = [];
    recordToEdit = null;
  });

  afterEach(async () => {
    await letAnswersGo();
    cleanup();
    jest.restoreAllMocks();
  });

  test("an edit reads the values it holds past the first page by id, and its summary names them", async () => {
    recordToEdit = incidentHolding(
      [rowId("Monitor", 7), rowId("Monitor", 10042)],
      rowId("IncidentSeverity", 9999),
    );

    await drawEditForm([monitorsField(), SEVERITY_FIELD]);

    // Read by id: only what the first page does not hold, and just those.
    const monitorsById: Array<ListCall> = callsTo("Monitor").filter(
      (call: ListCall): boolean => {
        return call.query["_id"] instanceof Includes;
      },
    );

    expect(monitorsById).toHaveLength(1);
    expect((monitorsById[0]!.query["_id"] as Includes).values).toEqual([
      rowId("Monitor", 10042),
    ]);
    expect(monitorsById[0]!.limit).toBe(1);
    expect(monitorsById[0]!.select).not.toHaveProperty("labels");

    const severityById: Array<ListCall> = callsTo("IncidentSeverity").filter(
      (call: ListCall): boolean => {
        return call.query["_id"] instanceof Includes;
      },
    );

    expect(severityById).toHaveLength(1);
    expect((severityById[0]!.query["_id"] as Includes).values).toEqual([
      rowId("IncidentSeverity", 9999),
    ]);

    // The dropdowns name them too, without a read of their own.
    await waitFor(() => {
      expect(screen.getAllByText("Monitor 10042").length).toBeGreaterThan(0);
    });
    expect(screen.getAllByText("Monitor 00007").length).toBeGreaterThan(0);
    expect(screen.getAllByText("Severity 09999").length).toBeGreaterThan(0);

    await settle();

    expect(callsTo("Monitor")).toHaveLength(2);
    expect(callsTo("IncidentSeverity")).toHaveLength(2);

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("button", { name: "Next" }));
    });

    await waitFor(() => {
      expect(screen.getAllByText("Monitor 10042").length).toBeGreaterThan(0);
    });

    expect(screen.getAllByText("Monitor 00007").length).toBeGreaterThan(0);
    expect(screen.getAllByText("Severity 09999").length).toBeGreaterThan(0);
    expect(screen.queryAllByText(rowId("Monitor", 10042))).toHaveLength(0);
    expect(screen.queryAllByText(rowId("IncidentSeverity", 9999))).toHaveLength(
      0,
    );
  });

  test("a value no record answers for is shown by what it holds, as before", async () => {
    const goneMonitorId: string = "0193c0de-0000-4aaa-8bbb-999999999999";
    const goneSeverityId: string = "0193c0de-0000-4aaa-8ccc-999999999999";

    recordToEdit = incidentHolding([goneMonitorId], goneSeverityId);

    await drawEditForm([monitorsField(), SEVERITY_FIELD]);
    await settle();

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("button", { name: "Next" }));
    });

    await waitFor(() => {
      expect(screen.getAllByText(goneMonitorId).length).toBeGreaterThan(0);
    });

    expect(screen.getAllByText(goneSeverityId).length).toBeGreaterThan(0);
  });

  test("a new record's summary names a value picked from a search past the first page", async () => {
    await drawCreateForm([monitorsField()], { hasSummary: true });

    await openMonitorsMenu();
    await typeInMonitors("Monitor 10042");

    const found: HTMLElement = await within(
      screen.getByTestId("entity-dropdown-menu"),
    ).findByRole("option", { name: /Monitor 10042/ });

    await act(async (): Promise<void> => {
      fireEvent.click(found);
    });

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("button", { name: "Next" }));
    });

    await waitFor(() => {
      expect(screen.getAllByText("Monitor 10042").length).toBeGreaterThan(0);
    });

    expect(screen.queryAllByText(rowId("Monitor", 10042))).toHaveLength(0);
  });
});

describe("Select items by Labels lists every record, read when it is pressed (#12413)", () => {
  // Past the first page, so the dialog's list is plainly not the form's.
  const LABELLED_MONITORS: number = 60;

  beforeEach(() => {
    permissionsForTest = [Permission.ProjectOwner];
    PermissionGate.clearPermissionPropsCache();
    listCalls = [];
    tableSizes = { Monitor: LABELLED_MONITORS, IncidentSeverity: 4 };
    failingLabelledReads = [];
    isHoldingAnswers = false;
    heldAnswers = [];
    recordToEdit = null;
  });

  afterEach(async () => {
    await letAnswersGo();
    cleanup();
    jest.restoreAllMocks();
  });

  function labelledReads(): Array<ListCall> {
    return callsTo("Monitor").filter((call: ListCall): boolean => {
      return "labels" in call.select;
    });
  }

  async function pressSelectByLabels(): Promise<HTMLElement> {
    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByText("Select items by Labels"));
    });

    return screen.getByTestId("modal");
  }

  // What each box in the dialog says, in its order.
  function boxNames(dialog: HTMLElement): Array<string> {
    return within(dialog)
      .getAllByRole("checkbox")
      .map((box: HTMLElement): string => {
        const label: HTMLElement | null = dialog.querySelector(
          `label[for="${box.id}"]`,
        );

        return (label?.textContent || "").trim();
      });
  }

  /*
   * The dialog as the form drew it before: the records with no label first,
   * then each label in the order of its name over the records carrying it,
   * each list in the field's order.
   */
  function boxNamesAsBefore(): Array<string> {
    const numbers: Array<number> = Array.from(
      { length: LABELLED_MONITORS },
      (_value: unknown, at: number): number => {
        return at + 1;
      },
    );
    const names: Array<string> = [];

    for (const index of numbers) {
      if (labelNamesOf(index).length === 0) {
        names.push(rowName("Monitor", index));
      }
    }

    for (const labelName of ["Production", "Staging"]) {
      names.push(labelName);

      for (const index of numbers) {
        if (labelNamesOf(index).includes(labelName)) {
          names.push(rowName("Monitor", index));
        }
      }
    }

    return names;
  }

  test("the form reads no labels as it opens, and still offers the link", async () => {
    await drawCreateForm([monitorsField()]);
    await settle();

    expect(callsTo("Monitor")).toHaveLength(1);
    expect(labelledReads()).toHaveLength(0);
    expect(
      screen.getAllByText("Select items by Labels").length,
    ).toBeGreaterThan(0);
  });

  test("pressing it reads every record with its labels, as the form read them before, and lists the same records", async () => {
    await drawCreateForm([monitorsField()]);

    const dialog: HTMLElement = await pressSelectByLabels();

    await waitFor(() => {
      expect(within(dialog).getAllByRole("checkbox").length).toBeGreaterThan(0);
    });

    expect(labelledReads()).toHaveLength(1);

    const read: ListCall = labelledReads()[0]!;

    // Every record, up to the project's 10,000, as before.
    expect(read.limit).toBe(10000);
    expect(read.select["labels"]).toEqual({
      _id: true,
      name: true,
      color: true,
      createdAt: true,
    });
    expect(read.select).toEqual(
      expect.objectContaining({ name: true, _id: true }),
    );
    expect(read.query).toEqual({});
    expect(read.sort).toEqual({});

    expect(boxNames(dialog)).toEqual(boxNamesAsBefore());
    // A record past the form's first page is there.
    expect(boxNames(dialog)).toContain("Monitor 00059");
  });

  test("shows the list's skeleton while it is read, with nothing to pick yet", async () => {
    await drawCreateForm([monitorsField()]);

    isHoldingAnswers = true;

    const dialog: HTMLElement = await pressSelectByLabels();

    expect(within(dialog).getByTestId("detail-skeleton")).toBeInTheDocument();
    expect(within(dialog).queryAllByRole("checkbox")).toHaveLength(0);
    expect(screen.getByTestId("modal-footer-submit-button")).toBeDisabled();

    await letAnswersGo();

    await waitFor(() => {
      expect(within(dialog).getAllByRole("checkbox").length).toBeGreaterThan(0);
    });

    expect(
      within(dialog).queryByTestId("detail-skeleton"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("modal-footer-submit-button")).toBeEnabled();
  });

  test("pressed again, the list is not read again", async () => {
    await drawCreateForm([monitorsField()]);

    const dialog: HTMLElement = await pressSelectByLabels();

    await waitFor(() => {
      expect(within(dialog).getAllByRole("checkbox").length).toBeGreaterThan(0);
    });

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByTestId("modal-footer-close-button"));
    });

    await waitFor(() => {
      expect(screen.queryByTestId("modal")).not.toBeInTheDocument();
    });

    const again: HTMLElement = await pressSelectByLabels();

    expect(boxNames(again)).toEqual(boxNamesAsBefore());

    await settle();

    expect(labelledReads()).toHaveLength(1);
  });

  test("a list that cannot be read says why, and is read again on the next press", async () => {
    failingLabelledReads = ["Monitor"];

    await drawCreateForm([monitorsField()]);

    const dialog: HTMLElement = await pressSelectByLabels();

    expect(await within(dialog).findByTestId("modal-error")).toHaveTextContent(
      "The monitors and their labels could not be read.",
    );
    expect(within(dialog).queryAllByRole("checkbox")).toHaveLength(0);
    expect(screen.getByTestId("modal-footer-submit-button")).toBeDisabled();

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByTestId("modal-footer-close-button"));
    });

    await waitFor(() => {
      expect(screen.queryByTestId("modal")).not.toBeInTheDocument();
    });

    failingLabelledReads = [];

    const again: HTMLElement = await pressSelectByLabels();

    await waitFor(() => {
      expect(boxNames(again)).toEqual(boxNamesAsBefore());
    });

    expect(labelledReads()).toHaveLength(2);
  });

  test("the records picked by a label are named, past the first page too, on the summary", async () => {
    await drawCreateForm([monitorsField()], { hasSummary: true });

    const dialog: HTMLElement = await pressSelectByLabels();

    await waitFor(() => {
      expect(within(dialog).getAllByRole("checkbox").length).toBeGreaterThan(0);
    });

    // Staging: every fifth monitor, the last of them past the first page.
    const stagingBox: HTMLElement = within(dialog)
      .getAllByRole("checkbox")
      .find((box: HTMLElement): boolean => {
        return (
          dialog
            .querySelector(`label[for="${box.id}"]`)
            ?.textContent?.trim() === "Staging"
        );
      })!;

    await act(async (): Promise<void> => {
      fireEvent.click(stagingBox);
    });

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    });

    await waitFor(() => {
      expect(screen.queryByTestId("modal")).not.toBeInTheDocument();
    });

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("button", { name: "Next" }));
    });

    await waitFor(() => {
      expect(screen.getAllByText("Monitor 00055").length).toBeGreaterThan(0);
    });

    expect(screen.getAllByText("Monitor 00060").length).toBeGreaterThan(0);
    expect(screen.getAllByText("Monitor 00005").length).toBeGreaterThan(0);
    expect(screen.queryAllByText(rowId("Monitor", 55))).toHaveLength(0);
  });
});
