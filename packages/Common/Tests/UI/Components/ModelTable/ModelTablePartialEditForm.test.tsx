import "@testing-library/jest-dom";
import {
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
 * AN EDIT FORM OF A PART OF A ROW (ModelTable's getPartialEditForm, #20673).
 *
 * The server's environment sets the name of a global probe, and the rest of
 * the probe is the admin's. The Edit form of such a row offers the rest, all
 * of it in sight, and says over it why the others are not there. Every other
 * row's form is whole, and so is a new row's.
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

interface RecordedModalProps {
  description?: string | undefined;
  onClose?: (() => void) | undefined;
  formProps: {
    fields: Array<ModelField<Label>>;
    steps: Array<FormStep<Label>>;
    alsoReadColumns?: Array<string> | undefined;
  };
}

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
import { ModelField } from "../../../../UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import { FormStep } from "../../../../UI/Components/Forms/Types/FormStep";
import { getAdvancedFormSection } from "../../../../UI/Components/Forms/Utils/AdvancedFormSection";
import PartialEditForm from "../../../../UI/Components/ModelTable/PartialEditForm";
import FieldType from "../../../../UI/Components/Types/FieldType";
import TableFilterUrlState from "../../../../UI/Utils/TableFilterUrlState";
import PermissionGate from "../../../../UI/Utils/PermissionGate";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import Label from "../../../../Models/DatabaseModels/Label";
import ListResult from "../../../../Types/BaseDatabase/ListResult";

const HELD: string = "0c000000-0000-4000-8000-000000000001";

const ROWS: Array<Record<string, string>> = [
  { _id: HELD, name: "Held" },
  { _id: "0c000000-0000-4000-8000-000000000002", name: "Free" },
];

const WHY: string = "Named elsewhere.";

const MODEL_API: typeof ModelAPI = {
  getList: async (data: {
    skip: number;
    limit: number;
  }): Promise<ListResult<Label>> => {
    return {
      data: ROWS as unknown as Array<Label>,
      count: ROWS.length,
      skip: data.skip,
      limit: data.limit,
    };
  },
} as unknown as typeof ModelAPI;

const FORM_STEPS: Array<FormStep<Label>> = [
  { title: "Name", id: "name" },
  { title: "Look", id: "look" },
];

const FORM_FIELDS: Array<ModelField<Label>> = [
  {
    field: { name: true },
    title: "Name",
    stepId: "name",
    fieldType: FormFieldSchemaType.Text,
    required: true,
  },
  {
    field: { color: true },
    title: "Colour",
    stepId: "look",
    fieldType: FormFieldSchemaType.Color,
  },
  {
    field: { description: true },
    title: "Description",
    stepId: "look",
    fieldType: FormFieldSchemaType.LongText,
    collapsibleSection: getAdvancedFormSection<Label>(),
  },
];

const renderTable: () => void = (): void => {
  render(
    <ModelTable<Label>
      modelType={Label}
      modelAPI={MODEL_API}
      id="partial-edit-form"
      name="Settings > Labels"
      userPreferencesKey="partial-edit-form"
      isCreateable={true}
      isEditable={true}
      isDeleteable={false}
      isViewable={false}
      getPartialEditForm={(item: Label): PartialEditForm | undefined => {
        return item._id === HELD
          ? { columnsLeftOut: ["name", "color"], description: WHY }
          : undefined;
      }}
      cardProps={{ title: "Labels", description: "What things are." }}
      filters={[]}
      columns={[{ field: { name: true }, title: "Name", type: FieldType.Text }]}
      formSteps={FORM_STEPS}
      formFields={FORM_FIELDS}
    />,
  );
};

// What the dialog is given once a button is pressed.
const press: (button: HTMLElement) => Promise<RecordedModalProps> = async (
  button: HTMLElement,
): Promise<RecordedModalProps> => {
  fireEvent.click(button);
  await waitFor(() => {
    expect(recordedModalProps.length).toBeGreaterThan(0);
  });

  return recordedModalProps[recordedModalProps.length - 1]!;
};

const editOf: (name: string) => Promise<RecordedModalProps> = async (
  name: string,
): Promise<RecordedModalProps> => {
  const row: HTMLElement = (await screen.findByText(name)).closest("tr")!;

  return await press(within(row).getByRole("button", { name: /^Edit/ }));
};

const columnsOf: (dialog: RecordedModalProps) => Array<string> = (
  dialog: RecordedModalProps,
): Array<string> => {
  return dialog.formProps.fields.map((field: ModelField<Label>): string => {
    return Object.keys(field.field!)[0]!;
  });
};

describe("The Edit form of a row of which only a part is changed here", () => {
  beforeEach(() => {
    recordedModalProps = [];
    PermissionGate.clearPermissionPropsCache();
    TableFilterUrlState.resetClaimedKeys();
    window.localStorage.clear();
  });

  afterEach(() => {
    cleanup();
  });

  test("offers that part, all of it in sight, and says why the rest is not there", async () => {
    renderTable();

    const dialog: RecordedModalProps = await editOf("Held");

    expect(dialog.description).toBe(WHY);
    expect(columnsOf(dialog)).toEqual(["description"]);
    // Not under More fields: it is all there is to the form.
    expect(dialog.formProps.fields[0]!.collapsibleSection).toBeUndefined();
    expect(dialog.formProps.steps).toEqual([FORM_STEPS[1]]);
    // Read, so that a field that asks what they hold knows, and never sent.
    expect(dialog.formProps.alsoReadColumns).toEqual(["name", "color"]);
  });

  test("is whole for every other row, and for a new one", async () => {
    renderTable();

    const edit: RecordedModalProps = await editOf("Free");

    for (const dialog of [
      edit,
      await press(screen.getAllByRole("button", { name: /^Create/ })[0]!),
    ]) {
      expect(dialog.description).toBeUndefined();
      expect(dialog.formProps.fields).toEqual(FORM_FIELDS);
      expect(dialog.formProps.steps).toEqual(FORM_STEPS);
    }
  });
});
