import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  waitFor,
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
 * A CREATE DIALOG NAMED FOR WHAT IT ADDS (ModelTable createFormTitle /
 * createFormSubmitButtonText).
 *
 * A custom role's Permissions card adds through two buttons - Add Role and
 * Add Permission - and both opened the table's own dialog, "Add New
 * Permission" with an "Add Permission" button, even behind Add Role. The
 * table now takes the dialog's title and button from the page when it has
 * them: "Add a Role to Incident Responder" / "Add Role". A table that names
 * neither keeps "<verb> New <singular name>", and Edit keeps "Edit <singular
 * name>" / "Save Changes" whatever the create dialog is called.
 *
 * The real ModelTable is rendered with its API layer injected, and the form
 * modal recorded rather than mounted (it fetches the row on an edit).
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

jest.mock("../../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

type RecordedModalProps = {
  title: string;
  description?: string | undefined;
  submitButtonText?: string | undefined;
  submitButtonStyleType?: ButtonStyleType | undefined;
  onClose?: (() => void) | undefined;
  onSuccess: (item: CustomRolePermission) => Promise<void>;
  formProps?: { id?: string | undefined; name?: string | undefined };
};

let recordedModalProps: Array<RecordedModalProps> = [];

jest.mock("../../../../UI/Components/ModelFormModal/ModelFormModal", () => {
  return {
    __esModule: true,
    default: (props: RecordedModalProps): React.ReactElement => {
      recordedModalProps.push(props);
      return <div data-testid="model-form-modal" />;
    },
  };
});

import ModelTable from "../../../../UI/Components/ModelTable/ModelTable";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import FieldType from "../../../../UI/Components/Types/FieldType";
import TableFilterUrlState from "../../../../UI/Utils/TableFilterUrlState";
import PermissionGate from "../../../../UI/Utils/PermissionGate";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import CustomRolePermission from "../../../../Models/DatabaseModels/CustomRolePermission";
import ListResult from "../../../../Types/BaseDatabase/ListResult";
import Toast, { ToastItem } from "../../../../UI/Utils/Toast";
import { ButtonStyleType } from "../../../../UI/Components/Button/Button";

const ROWS: Array<Record<string, string>> = [
  { _id: "0c000000-0000-4000-8000-000000000001", permission: "AlertMember" },
];

function makeModelAPI(): typeof ModelAPI {
  return {
    getList: async (data: {
      skip: number;
      limit: number;
    }): Promise<ListResult<CustomRolePermission>> => {
      return {
        data: ROWS as unknown as Array<CustomRolePermission>,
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

function renderTable(options: {
  createFormTitle?: string | undefined;
  createFormSubmitButtonText?: string | undefined;
  createFormDescription?: string | undefined;
  createFormSubmitButtonStyle?: ButtonStyleType | undefined;
  createVerb?: string | undefined;
  createdVerb?: string | undefined;
}): void {
  render(
    <ModelTable<CustomRolePermission>
      modelType={CustomRolePermission}
      modelAPI={makeModelAPI()}
      id="custom-role-permissions-create-title"
      name="Teams > Role > Permissions"
      singularName="Permission"
      pluralName="Permissions"
      createVerb={options.createVerb || "Add"}
      createdVerb={options.createdVerb}
      userPreferencesKey="custom-role-permissions-create-title"
      isCreateable={true}
      isEditable={true}
      isDeleteable={false}
      isViewable={false}
      createFormTitle={options.createFormTitle}
      createFormSubmitButtonText={options.createFormSubmitButtonText}
      createFormDescription={options.createFormDescription}
      createFormSubmitButtonStyle={options.createFormSubmitButtonStyle}
      cardProps={{ title: "Permissions", description: "What this role gives." }}
      filters={[]}
      columns={[
        {
          field: { permission: true },
          title: "Permission",
          type: FieldType.Text,
        },
      ]}
      formFields={[
        {
          field: { permission: true },
          title: "Permission",
          fieldType: FormFieldSchemaType.Text,
          required: true,
        },
      ]}
    />,
  );
}

function buttonsStartingWith(label: string): Array<HTMLButtonElement> {
  return Array.from(
    document.querySelectorAll<HTMLButtonElement>("button"),
  ).filter((button: HTMLButtonElement) => {
    return (button.textContent || "").trim().startsWith(label);
  });
}

async function openCreate(): Promise<RecordedModalProps> {
  await waitFor(() => {
    expect(buttonsStartingWith("Add Permission").length).toBeGreaterThan(0);
  });

  fireEvent.click(buttonsStartingWith("Add Permission")[0]!);

  await waitFor(() => {
    expect(recordedModalProps.length).toBeGreaterThan(0);
  });

  return recordedModalProps[recordedModalProps.length - 1]!;
}

async function openEdit(): Promise<RecordedModalProps> {
  await waitFor(() => {
    expect(buttonsStartingWith("Edit").length).toBeGreaterThan(0);
  });

  fireEvent.click(buttonsStartingWith("Edit")[0]!);

  await waitFor(() => {
    expect(recordedModalProps.length).toBeGreaterThan(0);
  });

  return recordedModalProps[recordedModalProps.length - 1]!;
}

describe("a table's create dialog title and button", () => {
  beforeEach(() => {
    recordedModalProps = [];
    PermissionGate.clearPermissionPropsCache();
    window.history.replaceState(
      window.history.state,
      "",
      "/dashboard/teams/roles/role",
    );
    TableFilterUrlState.resetClaimedKeys();
    window.localStorage.clear();
  });

  afterEach(() => {
    cleanup();
    Toast.dismissAll();
    jest.restoreAllMocks();
  });

  test("are the page's own when it names them", async () => {
    renderTable({
      createFormTitle: "Add a Role to Incident Responder",
      createFormSubmitButtonText: "Add Role",
    });

    const modal: RecordedModalProps = await openCreate();

    expect(modal.title).toBe("Add a Role to Incident Responder");
    expect(modal.submitButtonText).toBe("Add Role");
  });

  /*
   * Invite New User on a server that adds people without an invitation
   * (#14611): the button is Invite, and what was done is not.
   */
  test.each([
    { createdVerb: undefined, said: "Permission invited" },
    { createdVerb: "Add", said: "Permission added" },
  ])(
    "with createdVerb $createdVerb the button still invites, and the toast says '$said'",
    async ({
      createdVerb,
      said,
    }: {
      createdVerb: string | undefined;
      said: string;
    }) => {
      renderTable({ createVerb: "Invite", createdVerb: createdVerb });

      await waitFor(() => {
        expect(buttonsStartingWith("Invite Permission").length).toBeGreaterThan(
          0,
        );
      });

      fireEvent.click(buttonsStartingWith("Invite Permission")[0]!);

      await waitFor(() => {
        expect(recordedModalProps.length).toBeGreaterThan(0);
      });

      const modal: RecordedModalProps =
        recordedModalProps[recordedModalProps.length - 1]!;

      expect(modal.title).toBe("Invite New Permission");
      expect(modal.submitButtonText).toBe("Invite Permission");

      await act(async (): Promise<void> => {
        await modal.onSuccess(ROWS[0] as unknown as CustomRolePermission);
      });

      expect(
        Toast.getToasts().map((toast: ToastItem): string => {
          return toast.title;
        }),
      ).toEqual([said]);
    },
  );

  test("read '<verb> New <singular name>' and '<verb> <singular name>' otherwise", async () => {
    renderTable({});

    const modal: RecordedModalProps = await openCreate();

    expect(modal.title).toBe("Add New Permission");
    expect(modal.submitButtonText).toBe("Add Permission");
  });

  test("the form is named and found by the table's name, whatever a minified build calls the class (#12419)", async () => {
    const name: PropertyDescriptor | undefined =
      Object.getOwnPropertyDescriptor(CustomRolePermission, "name");

    try {
      Object.defineProperty(CustomRolePermission, "name", {
        value: "e",
        configurable: true,
      });

      renderTable({});

      const modal: RecordedModalProps = await openCreate();

      expect(modal.formProps?.id).toBe("create-CustomRolePermission-from");
      expect(modal.formProps?.name).toBe("create-CustomRolePermission-from");
    } finally {
      Object.defineProperty(CustomRolePermission, "name", name!);
    }
  });

  test("never rename the Edit dialog", async () => {
    renderTable({
      createFormTitle: "Add a Role to Incident Responder",
      createFormSubmitButtonText: "Add Role",
    });

    const edit: RecordedModalProps = await openEdit();

    expect(edit.title).toBe("Edit Permission");
    expect(edit.submitButtonText).toBe("Save Changes");

    act(() => {
      edit.onClose?.();
    });

    recordedModalProps = [];

    // And a Create after it is named for what it adds again.
    const create: RecordedModalProps = await openCreate();

    expect(create.title).toBe("Add a Role to Incident Responder");
    expect(create.submitButtonText).toBe("Add Role");
  });

  /*
   * A create that can't be undone, such as erasing a person from Security
   * Events (#10908), says what it does under its title and makes its button
   * read as the serious action it is. Its Edit dialog stays as it was.
   */
  test("can say what it does, and style its button, on Create only", async () => {
    renderTable({
      createFormTitle: "Erase a Person",
      createFormSubmitButtonText: "Erase Person",
      createFormDescription: "This can't be undone.",
      createFormSubmitButtonStyle: ButtonStyleType.DANGER,
    });

    const create: RecordedModalProps = await openCreate();

    expect(create.description).toBe("This can't be undone.");
    expect(create.submitButtonStyleType).toBe(ButtonStyleType.DANGER);

    act(() => {
      create.onClose?.();
    });

    recordedModalProps = [];

    const edit: RecordedModalProps = await openEdit();

    expect(edit.description).toBeUndefined();
    expect(edit.submitButtonStyleType).toBeUndefined();
  });

  test("say nothing more, with the usual button, unless the page asks", async () => {
    renderTable({});

    const create: RecordedModalProps = await openCreate();

    expect(create.description).toBeUndefined();
    expect(create.submitButtonStyleType).toBeUndefined();
  });
});
