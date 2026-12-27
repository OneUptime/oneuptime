import Probe from "../../../Models/DatabaseModels/Probe";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import Card from "../../../UI/Components/Card/Card";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail, {
  CARD_MODEL_DETAIL_SECTION_BODY_CLASS_NAME,
} from "../../../UI/Components/ModelDetail/CardModelDetail";
import { isFieldEligibleForInlineEdit } from "../../../UI/Components/ModelDetail/InlineEditableField";
import FieldType from "../../../UI/Components/Types/FieldType";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";

const getItemMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();
const toastSuccessMock: MockFunction = getJestMockFunction();

let activePermissions: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
  Permission.ProjectOwner,
];

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      createOrUpdate: (...args: Array<unknown>) => {
        return createOrUpdateMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return activePermissions;
      },
      getProjectPermissions: () => {
        return {
          permissions: activePermissions.map((permission: Permission) => {
            return {
              permission,
              labelIds: [],
              _type: "UserPermission",
            } as UserPermission;
          }),
        };
      },
      getGlobalPermissions: () => {
        return { globalPermissions: activePermissions };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return false;
      },
      getUserId: () => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Toast", () => {
  return {
    __esModule: true,
    CHANGES_SAVED: "Changes saved",
    default: {
      success: (...args: Array<unknown>) => {
        return toastSuccessMock(...args);
      },
      error: jest.fn(),
      info: jest.fn(),
      warning: jest.fn(),
    },
  };
});

const PROBE_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");

const makeProbe: (name?: string, description?: string) => Probe = (
  name: string = "EU West Probe",
  description: string = "Primary Frankfurt probe",
): Probe => {
  const probe: Probe = new Probe();
  probe.id = PROBE_ID;
  probe.name = name;
  probe.description = description;
  return probe;
};

beforeEach(() => {
  activePermissions = [
    Permission.Public,
    Permission.User,
    Permission.CurrentUser,
    Permission.ProjectOwner,
  ];
  getItemMock.mockReset();
  createOrUpdateMock.mockReset();
  toastSuccessMock.mockReset();
  getItemMock.mockResolvedValue(makeProbe());
  createOrUpdateMock.mockResolvedValue({ data: {} });
});

afterEach(() => {
  cleanup();
});

describe("Card and CardModelDetail section variant", () => {
  it("renders Card with lightweight hairline divider styling when variant='section'", () => {
    const { container } = render(
      <Card
        title="General Settings"
        description="Core probe configuration."
        variant="section"
      >
        <div>Section body</div>
      </Card>,
    );

    const card: HTMLElement = container.querySelector(
      '[data-card-variant="section"]',
    ) as HTMLElement;

    expect(card).not.toBeNull();
    expect(card).toHaveAttribute("data-card-surface", "section");
    expect(card.className).toContain("border-t");
    expect(card.className).toContain("first:border-t-0");
    expect(card.className).not.toContain("shadow-sm");
    expect(card.className).not.toContain("rounded-xl");
    expect(card.className).not.toContain("bg-white");
  });

  it("keeps the default card shell unchanged when variant is omitted", () => {
    render(
      <Card title="Default Card">
        <div>Card body</div>
      </Card>,
    );

    const card: HTMLElement = screen.getByTestId("card");
    const frame: HTMLElement = card.firstElementChild as HTMLElement;

    expect(card).not.toHaveAttribute("data-card-variant", "section");
    expect(frame.className).toContain("bg-white");
    expect(frame.className).toContain("rounded-xl");
    expect(frame.className).toContain("shadow-sm");
  });

  it("renders CardModelDetail with variant='section' using the section body layout", async () => {
    const { container } = render(
      <CardModelDetail<Probe>
        name="Probe Details"
        variant="section"
        cardProps={{
          title: "Probe Details",
          description: "Where the probe runs.",
        }}
        isEditable={true}
        formFields={[
          {
            field: { name: true },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
          },
        ]}
        modelDetailProps={{
          modelType: Probe,
          id: "probe-section-detail",
          modelId: PROBE_ID,
          fields: [{ field: { name: true }, title: "Name" }],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("EU West Probe")).toBeVisible();
    });

    const sectionCard: HTMLElement = container.querySelector(
      '[data-card-variant="section"]',
    ) as HTMLElement;
    expect(sectionCard).not.toBeNull();
    expect(
      sectionCard.querySelector(
        `.${CARD_MODEL_DETAIL_SECTION_BODY_CLASS_NAME.split(" ")[0]}`,
      ),
    ).not.toBeNull();
  });
});

describe("CardModelDetail opt-in inline field editing", () => {
  it("keeps inline triggers hidden by default when enableInlineEdit is not enabled", async () => {
    render(
      <CardModelDetail<Probe>
        name="Probe Details"
        cardProps={{ title: "Probe Details" }}
        isEditable={true}
        formFields={[
          {
            field: { name: true },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
          },
        ]}
        modelDetailProps={{
          modelType: Probe,
          id: "probe-default-detail",
          modelId: PROBE_ID,
          fields: [{ field: { name: true }, title: "Name" }],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("EU West Probe")).toBeVisible();
    });

    expect(screen.queryByTestId("inline-edit-trigger-name")).toBeNull();
  });

  it("supports inline edit, validation, Escape cancel, and Save with toast and refresh", async () => {
    const onSaveSuccess: MockFunction = getJestMockFunction();

    getItemMock
      .mockResolvedValueOnce(makeProbe("EU West Probe", "Old description"))
      .mockResolvedValueOnce(makeProbe("US East Probe", "Old description"));

    render(
      <CardModelDetail<Probe>
        name="Probe Details"
        cardProps={{ title: "Probe Details" }}
        isEditable={true}
        enableInlineEdit={true}
        onSaveSuccess={onSaveSuccess}
        formFields={[
          {
            field: { name: true },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
          },
          {
            field: { description: true },
            title: "Description",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
          },
        ]}
        modelDetailProps={{
          modelType: Probe,
          id: "probe-inline-detail",
          modelId: PROBE_ID,
          fields: [
            { field: { name: true }, title: "Name" },
            {
              field: { description: true },
              title: "Description",
              fieldType: FieldType.Text,
            },
          ],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("EU West Probe")).toBeVisible();
    });

    // Open inline edit for Name.
    fireEvent.click(screen.getByTestId("inline-edit-trigger-name"));
    const input: HTMLInputElement = screen.getByTestId(
      "inline-edit-input-name",
    ) as HTMLInputElement;
    expect(input.value).toBe("EU West Probe");

    // Clearing a required field blocks save with a validation error.
    fireEvent.change(input, { target: { value: "" } });
    await act(async () => {
      fireEvent.click(screen.getByTestId("inline-edit-save-button"));
    });
    expect(createOrUpdateMock).not.toHaveBeenCalled();
    expect(screen.getByText(/required/i)).toBeVisible();

    // Pressing Escape cancels without saving.
    fireEvent.keyDown(screen.getByTestId("inline-edit-editor-name"), {
      key: "Escape",
    });
    expect(screen.queryByTestId("inline-edit-editor-name")).toBeNull();
    expect(screen.getByText("EU West Probe")).toBeVisible();

    // Re-open, edit, and save via Enter key.
    fireEvent.click(screen.getByTestId("inline-edit-trigger-name"));
    const inputAgain: HTMLInputElement = screen.getByTestId(
      "inline-edit-input-name",
    ) as HTMLInputElement;
    fireEvent.change(inputAgain, { target: { value: "US East Probe" } });

    await act(async () => {
      fireEvent.keyDown(inputAgain, { key: "Enter" });
    });

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    expect(toastSuccessMock).toHaveBeenCalledWith("Changes saved");
    expect(onSaveSuccess).toHaveBeenCalledTimes(1);

    await waitFor(() => {
      expect(screen.getByText("US East Probe")).toBeVisible();
    });

    expect(screen.queryByTestId("inline-edit-editor-name")).toBeNull();
  });

  it("takes a stored secret away once its box is emptied", async () => {
    const probe: Probe = makeProbe();
    probe.key = "stored-key";
    getItemMock.mockResolvedValue(probe);

    render(
      <CardModelDetail<Probe>
        name="Probe Details"
        cardProps={{ title: "Probe Details" }}
        isEditable={true}
        enableInlineEdit={true}
        formFields={[
          {
            field: { key: true },
            title: "Probe Key",
            fieldType: FormFieldSchemaType.Text,
            required: false,
          },
        ]}
        modelDetailProps={{
          modelType: Probe,
          id: "probe-secret-detail",
          modelId: PROBE_ID,
          fields: [{ field: { key: true }, title: "Probe Key" }],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("stored-key")).toBeVisible();
    });

    fireEvent.click(screen.getByTestId("inline-edit-trigger-key"));
    fireEvent.change(screen.getByTestId("inline-edit-input-key"), {
      target: { value: "" },
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("inline-edit-save-button"));
    });

    expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    const { model } = createOrUpdateMock.mock.calls[0]![0] as { model: Probe };
    expect(model.key).toBeNull();
  });

  it("keeps the inline editor open and displays the error if saving fails", async () => {
    createOrUpdateMock.mockRejectedValueOnce(new Error("Name already taken"));

    render(
      <CardModelDetail<Probe>
        name="Probe Details"
        cardProps={{ title: "Probe Details" }}
        isEditable={true}
        enableInlineEdit={true}
        formFields={[
          {
            field: { name: true },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
          },
        ]}
        modelDetailProps={{
          modelType: Probe,
          id: "probe-error-detail",
          modelId: PROBE_ID,
          fields: [{ field: { name: true }, title: "Name" }],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("EU West Probe")).toBeVisible();
    });

    fireEvent.click(screen.getByTestId("inline-edit-trigger-name"));
    fireEvent.change(screen.getByTestId("inline-edit-input-name"), {
      target: { value: "Duplicate Name" },
    });

    await act(async () => {
      fireEvent.click(screen.getByTestId("inline-edit-save-button"));
    });

    await waitFor(() => {
      expect(screen.getByText("Name already taken")).toBeVisible();
    });
    expect(screen.getByTestId("inline-edit-editor-name")).toBeVisible();
    expect(toastSuccessMock).not.toHaveBeenCalled();
  });

  it("hides inline edit triggers when the user lacks update permission", async () => {
    activePermissions = [
      Permission.Public,
      Permission.User,
      Permission.CurrentUser,
      Permission.ReadProjectProbe,
    ];

    render(
      <CardModelDetail<Probe>
        name="Probe Details"
        cardProps={{ title: "Probe Details" }}
        isEditable={true}
        enableInlineEdit={true}
        formFields={[
          {
            field: { name: true },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
          },
        ]}
        modelDetailProps={{
          modelType: Probe,
          id: "probe-readonly-detail",
          modelId: PROBE_ID,
          fields: [{ field: { name: true }, title: "Name" }],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("EU West Probe")).toBeVisible();
    });

    expect(screen.queryByTestId("inline-edit-trigger-name")).toBeNull();
  });

  it("filters ineligible form fields out of inline editing", () => {
    expect(
      isFieldEligibleForInlineEdit<Probe>({
        field: { name: true },
        fieldType: FormFieldSchemaType.Text,
      }),
    ).toBe(true);

    expect(
      isFieldEligibleForInlineEdit<Probe>({
        field: { name: true },
        fieldType: FormFieldSchemaType.Text,
        disabled: true,
      }),
    ).toBe(false);

    expect(
      isFieldEligibleForInlineEdit<Probe>({
        field: { name: true },
        fieldType: FormFieldSchemaType.JSON,
      }),
    ).toBe(false);

    expect(
      isFieldEligibleForInlineEdit<Probe>({
        field: { name: true },
        fieldType: FormFieldSchemaType.Text,
        showIf: () => {
          return true;
        },
      }),
    ).toBe(false);
  });
});
