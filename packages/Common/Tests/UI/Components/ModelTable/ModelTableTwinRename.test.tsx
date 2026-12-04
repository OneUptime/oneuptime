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
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A MARKED ROW'S RENAME, ITS DIALOG (#11398).
 *
 * A list of a kind Require Unique Names holds marks the records whose name
 * another of its kind has (TwinMarks, #11021), and a reader who may change
 * the kind's name renames one from its row: Rename opens a dialog that asks
 * for the name alone - the kind's own name column, a template's
 * templateName - through the list's own API, says a taken name under the
 * field, and reads the list again once it is saved. Here the real
 * ModelTable draws a Monitors list, with its API injected, and the form
 * dialog is recorded rather than mounted (it reads the record).
 */

let permissionsForTest: Array<unknown> = [];

jest.mock("../../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return permissionsForTest;
      },
      getProjectPermissions: (): unknown => {
        return {
          _type: "UserTenantAccessPermission",
          permissions: permissionsForTest.map((permission: unknown) => {
            return {
              _type: "UserPermission",
              permission: permission,
              labelIds: [],
              isBlockPermission: false,
            };
          }),
        };
      },
      getGlobalPermissions: (): null => {
        return null;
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

// What the dialog was handed, as the list opened it.
interface RecordedDialog {
  title: string;
  isTitleTranslated?: boolean | undefined;
  description?: string | undefined;
  submitButtonText?: string | undefined;
  modelAPI?: unknown;
  modelIdToEdit?: { toString: () => string } | undefined;
  // The table's: it reads the rows again before it hands back.
  onSuccess?: ((item: unknown) => Promise<void>) | undefined;
  onClose?: (() => void) | undefined;
  formProps: {
    id?: string | undefined;
    name?: string | undefined;
    formType: unknown;
    fields: Array<{
      field: Record<string, true>;
      title?: string | undefined;
      fieldType: unknown;
      required?: boolean | undefined;
      ownsServerError?: ((message: string) => boolean) | undefined;
    }>;
    steps?: Array<unknown> | undefined;
  };
}

let dialogs: Array<RecordedDialog> = [];

jest.mock("../../../../UI/Components/ModelFormModal/ModelFormModal", () => {
  return {
    __esModule: true,
    default: (props: RecordedDialog): React.ReactElement => {
      dialogs.push(props);
      return <div data-testid="model-form-modal">{props.title}</div>;
    },
  };
});

import ModelTable from "../../../../UI/Components/ModelTable/ModelTable";
import { getTwinRenameField } from "../../../../UI/Components/ModelTable/TwinMarks";
import { FormType } from "../../../../UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import FieldType from "../../../../UI/Components/Types/FieldType";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../../UI/Utils/Project";
import UniqueNamesApi from "../../../../UI/Utils/UniqueNamesApi";
import IncidentTemplate from "../../../../Models/DatabaseModels/IncidentTemplate";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import Team from "../../../../Models/DatabaseModels/Team";
import ListResult from "../../../../Types/BaseDatabase/ListResult";
import {
  getRequiredUniqueNameTakenRefusal,
  getTeamNameTakenRefusal,
} from "../../../../Types/Database/UniqueName";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import { getJestSpyOn } from "../../../Spy";

const PROJECT_ID: string = "9a9a9a9a-0000-4000-8000-000000011398";
const TWIN_A: string = "aaaaaaaa-0000-4000-8000-000000011398";
const TWIN_B: string = "bbbbbbbb-0000-4000-8000-000000011398";
const OTHER: string = "cccccccc-0000-4000-8000-000000011398";

const ROWS: Array<Record<string, string>> = [
  { _id: TWIN_A, name: "API Health Check" },
  { _id: TWIN_B, name: "api health check" },
  { _id: OTHER, name: "Checkout" },
];

let listReads: number = 0;
let readSharedNames: ReturnType<typeof getJestSpyOn>;

function makeModelAPI(): typeof ModelAPI {
  return {
    getList: async (data: {
      skip: number;
      limit: number;
    }): Promise<ListResult<Monitor>> => {
      listReads += 1;

      return {
        data: ROWS.map((row: Record<string, string>): Monitor => {
          return Object.assign(new Monitor(), row);
        }),
        count: ROWS.length,
        skip: data.skip,
        limit: data.limit,
      };
    },
    deleteItem: async (): Promise<void> => {
      return undefined;
    },
    updateById: async (): Promise<void> => {
      return undefined;
    },
    getItem: async (): Promise<null> => {
      return null;
    },
  } as unknown as typeof ModelAPI;
}

let modelAPI: typeof ModelAPI;

// The Monitors list as its page draws it: rows that open the monitor, no Edit.
function renderMonitors(): void {
  render(
    <ModelTable<Monitor>
      modelType={Monitor}
      modelAPI={modelAPI}
      id="monitors-twin-rename"
      name="Monitors"
      userPreferencesKey="monitors-twin-rename"
      isCreateable={false}
      isEditable={false}
      isDeleteable={false}
      isViewable={false}
      cardProps={{ title: "Monitors", description: "The project's monitors." }}
      filters={[]}
      columns={[
        {
          field: { name: true },
          title: "Name",
          type: FieldType.Text,
        },
      ]}
    />,
  );
}

function rowOf(id: string): HTMLElement {
  const name: string = ROWS.find((row: Record<string, string>) => {
    return row["_id"] === id;
  })!["name"]!;

  return screen.getAllByText(name)[0]!.closest("tr")!;
}

function renameButtonIn(id: string): HTMLElement | null {
  return within(rowOf(id)).queryByRole("button", { name: "Rename Monitor" });
}

async function openRename(id: string): Promise<RecordedDialog> {
  await waitFor(() => {
    expect(renameButtonIn(id)).not.toBeNull();
  });

  fireEvent.click(renameButtonIn(id)!);

  await waitFor(() => {
    expect(screen.getByTestId("model-form-modal")).toBeInTheDocument();
  });

  return dialogs[dialogs.length - 1]!;
}

beforeEach(() => {
  dialogs = [];
  listReads = 0;
  modelAPI = makeModelAPI();
  permissionsForTest = [Permission.ProjectOwner];
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
  readSharedNames = getJestSpyOn(
    UniqueNamesApi,
    "readSharedNames",
  ).mockResolvedValue({
    groups: [[TWIN_A, TWIN_B]],
    createdAt: {},
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a marked row's Rename, through the Monitors list", () => {
  test("its form is named and found by the table's name, whatever a minified build calls the class (#12419)", async () => {
    const name: PropertyDescriptor | undefined =
      Object.getOwnPropertyDescriptor(Monitor, "name");

    try {
      Object.defineProperty(Monitor, "name", {
        value: "e",
        configurable: true,
      });

      renderMonitors();

      const dialog: RecordedDialog = await openRename(TWIN_A);

      expect(dialog.formProps.id).toBe("rename-Monitor-form");
      expect(dialog.formProps.name).toBe("rename-Monitor-form");
    } finally {
      Object.defineProperty(Monitor, "name", name!);
    }
  });

  test("opens a dialog with the name alone, for the record it was pressed on, through the list's own API", async () => {
    renderMonitors();

    const dialog: RecordedDialog = await openRename(TWIN_A);

    expect(dialog.modelIdToEdit?.toString()).toBe(TWIN_A);
    expect(dialog.modelAPI).toBe(modelAPI);
    expect(dialog.formProps.formType).toBe(FormType.Update);
    expect(dialog.formProps.steps).toEqual([]);
    expect(
      dialog.formProps.fields.map(
        (field: RecordedDialog["formProps"]["fields"][number]) => {
          return {
            field: field.field,
            title: field.title,
            fieldType: field.fieldType,
            required: field.required,
          };
        },
      ),
    ).toEqual([
      {
        field: { name: true },
        title: "Name",
        fieldType: FormFieldSchemaType.Text,
        required: true,
      },
    ]);
  });

  test("its title and its one button say what it renames, and its line why", async () => {
    renderMonitors();

    const dialog: RecordedDialog = await openRename(TWIN_B);

    expect(dialog.title).toBe("Rename Monitor");
    expect(dialog.isTitleTranslated).toBe(true);
    expect(dialog.submitButtonText).toBe("Rename Monitor");
    expect(dialog.description).toBe(
      "Pickers show each monitor by its name alone. Give this one a name no other monitor in this project has.",
    );
  });

  test("a name another monitor has is said under the field; any other failure is not", async () => {
    renderMonitors();

    const dialog: RecordedDialog = await openRename(TWIN_A);
    const ownsServerError: (message: string) => boolean =
      dialog.formProps.fields[0]!.ownsServerError!;

    expect(
      ownsServerError(
        getRequiredUniqueNameTakenRefusal({
          kindLabel: "Monitor",
          name: "Checkout",
          isArchived: false,
        }),
      ),
    ).toBe(true);
    expect(
      ownsServerError(
        getRequiredUniqueNameTakenRefusal({
          kindLabel: "Monitor",
          name: "Checkout",
          isArchived: true,
        }),
      ),
    ).toBe(true);
    expect(
      ownsServerError("You do not have permission to edit this monitor."),
    ).toBe(false);
  });

  test("saved, the list reads its rows, and who shares a name, again; the dialog closes", async () => {
    renderMonitors();

    const dialog: RecordedDialog = await openRename(TWIN_A);
    const readsBefore: number = listReads;
    const sharedNamesBefore: number = readSharedNames.mock.calls.length;

    await act(async () => {
      await dialog.onSuccess!(Object.assign(new Monitor(), ROWS[0]));
    });

    await waitFor(() => {
      expect(listReads).toBeGreaterThan(readsBefore);
      expect(readSharedNames.mock.calls.length).toBeGreaterThan(
        sharedNamesBefore,
      );
    });
    expect(screen.queryByTestId("model-form-modal")).toBeNull();
  });

  test("closed, it renames nothing and reads nothing again", async () => {
    renderMonitors();

    const dialog: RecordedDialog = await openRename(TWIN_A);
    const readsBefore: number = listReads;

    await act(async () => {
      dialog.onClose!();
    });

    expect(screen.queryByTestId("model-form-modal")).toBeNull();
    expect(listReads).toBe(readsBefore);
  });

  test("only a marked row offers it, though the list has no Edit", async () => {
    renderMonitors();

    await waitFor(() => {
      expect(renameButtonIn(TWIN_A)).not.toBeNull();
    });
    expect(renameButtonIn(TWIN_B)).not.toBeNull();
    expect(renameButtonIn(OTHER)).toBeNull();
  });

  test("a reader who may only read monitors is offered nothing", async () => {
    const monitor: Monitor = new Monitor();
    const changes: Set<Permission> = new Set<Permission>(
      monitor.getUpdatePermissions(),
    );

    permissionsForTest = [
      monitor.getReadPermissions().find((permission: Permission): boolean => {
        return !changes.has(permission);
      })!,
    ];

    renderMonitors();

    await waitFor(() => {
      expect(readSharedNames).toHaveBeenCalled();
    });
    await act(async () => {
      await Promise.resolve();
    });

    for (const id of [TWIN_A, TWIN_B, OTHER]) {
      expect(renameButtonIn(id)).toBeNull();
    }
    expect(screen.queryByTestId("model-form-modal")).toBeNull();
  });
});

describe("the field a Rename asks for", () => {
  test("is the kind's own name column, required, a taken name said under it", () => {
    const field: ReturnType<typeof getTwinRenameField> = getTwinRenameField(
      new Monitor(),
    );

    expect(field).toMatchObject({
      field: { name: true },
      title: "Name",
      fieldType: FormFieldSchemaType.Text,
      required: true,
      hideColumnDescription: true,
    });
  });

  test("a template's is its templateName, titled as its model titles it", () => {
    const template: IncidentTemplate = new IncidentTemplate();

    expect(getTwinRenameField(template)).toMatchObject({
      field: { templateName: true },
      title: template.getTableColumnMetadata("templateName")!.title,
    });
  });

  test("a kind the setting does not hold has none", () => {
    expect(getTwinRenameField(new Team())).toBeNull();
  });

  test("a team's taken name is a taken name too, said under the field", () => {
    expect(
      getTwinRenameField(new Monitor())!.ownsServerError!(
        getTeamNameTakenRefusal("Platform"),
      ),
    ).toBe(true);
  });
});
