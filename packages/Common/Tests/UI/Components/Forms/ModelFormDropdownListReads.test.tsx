import "@testing-library/jest-dom";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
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
 * HOW A MODEL FORM READS ITS DROPDOWNS' LISTS (#12413).
 *
 * A form reads the list of each dropdown over a model before it draws: a
 * new incident's severity, state, monitors and on-call policies, a new
 * alert's monitor. It read them one after another, so the form waited for
 * the sum of the reads - and each list of a model that carries labels was
 * read with every record's labels, which only "Select items by Labels"
 * uses, and only a multi-select draws that link. The labels' join also
 * takes the read down TypeORM's paginated path: two queries where one does.
 * Each list is now the first page its dropdown opens on, and the labels are
 * read when the link is pressed (ModelFormDropdownFirstPage).
 *
 * Pinned here, against the real ModelForm, BasicForm, FormField and
 * EntityDropdown with only the network answered:
 *
 *   - every list is asked for at once, before any answers;
 *   - no list is read with the records' labels, and a single pick and a
 *     multi-select of one model share one list; only the multi-select
 *     offers "Select items by Labels";
 *   - the first failure in the form's order is the one shown, whichever
 *     answered first;
 *   - a page drawing the form again asks for nothing again.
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

interface ListRequest {
  tableName: string;
  select: Record<string, unknown>;
  limit: number;
}

let listRequests: Array<ListRequest> = [];

// Whether answers wait to be let go (letAnswersGo), to see what is asked at once.
let isHoldingAnswers: boolean = false;
let heldAnswers: Array<() => void> = [];

// A list that fails, by table, with its message and how long it takes to.
let failingLists: Record<string, { message: string; afterMs: number }> = {};

// What each table's list answers with.
let rowsByTable: Record<string, () => Array<unknown>> = {};

jest.mock("../../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: async (): Promise<null> => {
        return null;
      },
      getList: async (data: {
        modelType: { new (): { tableName: string | null } };
        select: Record<string, unknown>;
        limit: number;
      }): Promise<{
        data: Array<unknown>;
        count: number;
        skip: number;
        limit: number;
      }> => {
        const tableName: string = new data.modelType().tableName || "";

        listRequests.push({
          tableName: tableName,
          select: { ...data.select },
          limit: data.limit,
        });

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

        const failure: { message: string; afterMs: number } | undefined =
          failingLists[tableName];

        if (failure) {
          await new Promise<void>((resolve: () => void) => {
            setTimeout(resolve, failure.afterMs);
          });

          throw new Error(failure.message);
        }

        const rows: Array<unknown> = rowsByTable[tableName]?.() || [];

        return { data: rows, count: rows.length, skip: 0, limit: data.limit };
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
import Color from "../../../../Types/Color";
import Permission from "../../../../Types/Permission";
import ModelForm, { FormType } from "../../../../UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import Field from "../../../../UI/Components/Forms/Types/Field";
import Fields from "../../../../UI/Components/Forms/Types/Fields";
import PermissionGate from "../../../../UI/Utils/PermissionGate";

const PRODUCTION_ID: string = "0193c0de-0000-4aaa-8bbb-00000000000a";

function production(): Label {
  const label: Label = new Label();
  label._id = PRODUCTION_ID;
  label.name = "Production";
  label.color = new Color("#6366f1");
  return label;
}

function monitorNamed(id: string, name: string): Monitor {
  const monitor: Monitor = new Monitor();
  monitor._id = id;
  monitor.name = name;
  monitor.labels = [production()];
  return monitor;
}

function severityNamed(id: string, name: string): IncidentSeverity {
  const severity: IncidentSeverity = new IncidentSeverity();
  severity._id = id;
  severity.name = name;
  severity.color = new Color("#dc2626");
  return severity;
}

const SEVERITY_FIELD: Field<Incident> = {
  field: { incidentSeverity: true },
  title: "Severity",
  fieldType: FormFieldSchemaType.Dropdown,
  dropdownModal: {
    type: IncidentSeverity,
    labelField: "name",
    valueField: "_id",
  },
  required: false,
};

// A multi-select of monitors: its link selects them by their labels.
const MONITORS_FIELD: Field<Incident> = {
  field: { monitors: true },
  title: "Monitors",
  fieldType: FormFieldSchemaType.MultiSelectDropdown,
  dropdownModal: {
    type: Monitor,
    labelField: "name",
    valueField: "_id",
  },
  required: false,
};

// A single pick of one monitor, of the same model.
const ONE_MONITOR_FIELD: Field<Incident> = {
  field: { monitors: true },
  overrideFieldKey: "leadMonitor",
  title: "Lead Monitor",
  fieldType: FormFieldSchemaType.Dropdown,
  dropdownModal: {
    type: Monitor,
    labelField: "name",
    valueField: "_id",
  },
  required: false,
};

function drawForm(fields: Fields<Incident>): React.ReactElement {
  return (
    <ModelForm<Incident>
      modelType={Incident}
      name="Create Incident"
      id="create-incident-form"
      formType={FormType.Create}
      submitButtonText="Create"
      onSuccess={() => {}}
      fields={fields}
    />
  );
}

// The form's own reads: no dropdown is opened here, so every read is one.
function formReads(tableName?: string): Array<ListRequest> {
  return listRequests.filter((request: ListRequest): boolean => {
    return tableName === undefined || request.tableName === tableName;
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

describe("a model form's dropdown lists (#12413)", () => {
  beforeEach(() => {
    permissionsForTest = [Permission.ProjectOwner];
    PermissionGate.clearPermissionPropsCache();
    listRequests = [];
    isHoldingAnswers = false;
    heldAnswers = [];
    failingLists = {};
    rowsByTable = {
      Monitor: (): Array<unknown> => {
        return [
          monitorNamed("0193c0de-0000-4aaa-8bbb-000000000001", "API"),
          monitorNamed("0193c0de-0000-4aaa-8bbb-000000000002", "Website"),
        ];
      },
      IncidentSeverity: (): Array<unknown> => {
        return [
          severityNamed("0193c0de-0000-4aaa-8bbb-000000000011", "Critical"),
        ];
      },
    };
  });

  afterEach(async () => {
    await letAnswersGo();
    cleanup();
    jest.restoreAllMocks();
  });

  test("asks for every list at once, before any has answered, and draws once all have", async () => {
    isHoldingAnswers = true;

    await act(async (): Promise<void> => {
      render(drawForm([SEVERITY_FIELD, MONITORS_FIELD, ONE_MONITOR_FIELD]));
    });

    // One list of severities, and one of monitors for both monitor fields.
    await waitFor(() => {
      expect(formReads()).toHaveLength(2);
    });

    expect(
      formReads()
        .map((request: ListRequest): string => {
          return request.tableName;
        })
        .sort(),
    ).toEqual(["IncidentSeverity", "Monitor"]);

    // Nothing has answered: the form is still waiting for its lists.
    expect(heldAnswers).toHaveLength(2);
    expect(
      screen.queryByRole("button", { name: "Create" }),
    ).not.toBeInTheDocument();

    await letAnswersGo();

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "Create" }),
      ).toBeInTheDocument();
    });
  });

  test("reads one page of a model's records for a multi-select and a single pick alike, without their labels, and only the multi-select selects by labels", async () => {
    await act(async (): Promise<void> => {
      render(drawForm([MONITORS_FIELD, ONE_MONITOR_FIELD]));
    });

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "Create" }),
      ).toBeInTheDocument();
    });

    const monitorReads: Array<ListRequest> = formReads("Monitor");

    expect(monitorReads).toHaveLength(1);
    expect(monitorReads[0]!.select).not.toHaveProperty("labels");
    expect(monitorReads[0]!.limit).toBe(50);

    // The link's list is read when it is pressed (ModelFormDropdownFirstPage).
    expect(screen.getAllByText("Select items by Labels")).toHaveLength(1);
  });

  test("a single pick of a model with labels on its own reads no labels, and offers no link", async () => {
    await act(async (): Promise<void> => {
      render(drawForm([ONE_MONITOR_FIELD]));
    });

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "Create" }),
      ).toBeInTheDocument();
    });

    expect(formReads("Monitor")).toHaveLength(1);
    expect(formReads("Monitor")[0]!.select).not.toHaveProperty("labels");
    expect(
      screen.queryByText("Select items by Labels"),
    ).not.toBeInTheDocument();
  });

  test("shows the first failure in the form's order, though a later list failed first", async () => {
    failingLists = {
      IncidentSeverity: {
        message: "The severities could not be read.",
        afterMs: 40,
      },
      Monitor: { message: "The monitors could not be read.", afterMs: 0 },
    };

    await act(async (): Promise<void> => {
      render(drawForm([SEVERITY_FIELD, MONITORS_FIELD]));
    });

    expect(
      await screen.findByText("The severities could not be read."),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("The monitors could not be read."),
    ).not.toBeInTheDocument();
  });

  test("a page drawing the form again asks for nothing again", async () => {
    let view: ReturnType<typeof render> | null = null;

    await act(async (): Promise<void> => {
      view = render(drawForm([MONITORS_FIELD, ONE_MONITOR_FIELD]));
    });

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "Create" }),
      ).toBeInTheDocument();
    });

    expect(formReads("Monitor")).toHaveLength(1);

    // The page draws again: a new array of the same fields, as JSX writes it.
    await act(async (): Promise<void> => {
      view!.rerender(
        drawForm([{ ...MONITORS_FIELD }, { ...ONE_MONITOR_FIELD }]),
      );
    });

    await act(async (): Promise<void> => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 20);
      });
    });

    expect(formReads("Monitor")).toHaveLength(1);
    expect(screen.getAllByText("Select items by Labels")).toHaveLength(1);
  });
});
