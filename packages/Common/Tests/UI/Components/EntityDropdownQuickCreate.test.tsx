import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorGroup from "../../../Models/DatabaseModels/MonitorGroup";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import Team from "../../../Models/DatabaseModels/Team";
import Color from "../../../Types/Color";
import Permission, { UserPermission } from "../../../Types/Permission";
import EntityDropdown from "../../../UI/Components/EntityDropdown/EntityDropdown";
import { loadEntityDropdown } from "../../../UI/Components/EntityDropdown/LazyEntityDropdown";
import { shouldAutoEnableQuickCreate } from "../../../UI/Components/EntityDropdown/QuickCreateConfig";
import ModelForm, { FormType } from "../../../UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  afterEach,
  beforeAll,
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
  within,
} from "@testing-library/react";
import React from "react";

const getListMock: MockFunction = getJestMockFunction();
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
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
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
    },
  };
});

jest.mock("../../../UI/Utils/Toast", () => {
  return {
    __esModule: true,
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

const EXISTING_LABEL_ID: string = "11111111-1111-4111-8111-111111111111";
const NEW_LABEL_ID: string = "22222222-2222-4222-8222-222222222222";
const NEW_GROUP_ID: string = "33333333-3333-4333-8333-333333333333";

beforeAll(async () => {
  await loadEntityDropdown();
});

beforeEach(() => {
  activePermissions = [
    Permission.Public,
    Permission.User,
    Permission.CurrentUser,
    Permission.ProjectOwner,
  ];
  getListMock.mockReset();
  createOrUpdateMock.mockReset();
  toastSuccessMock.mockReset();

  const existingLabel: Label = new Label();
  existingLabel._id = EXISTING_LABEL_ID;
  existingLabel.name = "Existing";
  existingLabel.color = Color.fromString("#22c55e");

  getListMock.mockResolvedValue({
    data: [existingLabel],
    count: 1,
    skip: 0,
    limit: 50,
  });
});

afterEach(() => {
  cleanup();
});

describe("shouldAutoEnableQuickCreate", () => {
  it("auto-enables for Label, Team, MonitorGroup, and OnCallDutyPolicy only", () => {
    expect(shouldAutoEnableQuickCreate({ modelType: Label })).toBe(true);
    expect(shouldAutoEnableQuickCreate({ modelType: Team })).toBe(true);
    expect(shouldAutoEnableQuickCreate({ modelType: MonitorGroup })).toBe(true);
    expect(shouldAutoEnableQuickCreate({ modelType: OnCallDutyPolicy })).toBe(
      true,
    );
    expect(
      shouldAutoEnableQuickCreate({
        modelType: OnCallDutyPolicy,
        query: { isArchived: false },
      }),
    ).toBe(true);
    expect(
      shouldAutoEnableQuickCreate({
        modelType: OnCallDutyPolicy,
        query: { isArchived: true },
      }),
    ).toBe(false);
    expect(shouldAutoEnableQuickCreate({ modelType: Monitor })).toBe(false);
    expect(
      shouldAutoEnableQuickCreate({
        modelType: Label,
        query: { name: "filtered" },
      }),
    ).toBe(false);
    expect(
      shouldAutoEnableQuickCreate({
        modelType: Label,
        valueField: "slug",
      }),
    ).toBe(false);
  });
});

describe("EntityDropdown inline quick-create", () => {
  it("prefills typed search text, creates a Label inline, preserves existing selections, and selects the new option", async () => {
    createOrUpdateMock.mockResolvedValue({
      data: {
        _id: NEW_LABEL_ID,
        name: "Tier 1",
        color: { _type: "Color", value: "#3b82f6" },
      },
    });

    const onChange: MockFunction = getJestMockFunction();

    render(
      <EntityDropdown
        ariaLabel="Labels"
        modelType={Label}
        labelField="name"
        valueField="_id"
        isMultiSelect={true}
        allowQuickCreate={true}
        value={[EXISTING_LABEL_ID]}
        onChange={onChange}
      />,
    );

    const combobox: HTMLElement = screen.getByRole("combobox", {
      name: "Labels",
    });

    await act(async () => {
      fireEvent.click(combobox);
    });

    fireEvent.change(combobox, { target: { value: "Tier 1" } });

    const quickCreateBtn: HTMLElement = await screen.findByTestId(
      "entity-dropdown-quick-create-button",
    );
    expect(quickCreateBtn).toHaveTextContent("Create New Label");

    fireEvent.click(quickCreateBtn);

    const dialog: HTMLElement = await screen.findByTestId("modal");
    expect(within(dialog).getByTestId("modal-title")).toHaveTextContent(
      "Create Label",
    );
    expect(await within(dialog).findByDisplayValue("Tier 1")).toBeVisible();

    await act(async () => {
      fireEvent.click(within(dialog).getByTestId("modal-footer-submit-button"));
    });

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });

    await waitFor(() => {
      expect(screen.queryByTestId("modal")).toBeNull();
    });

    expect(toastSuccessMock).toHaveBeenCalledWith("Label created");
    expect(onChange).toHaveBeenLastCalledWith(
      [EXISTING_LABEL_ID, NEW_LABEL_ID],
      expect.objectContaining({
        selectedOptions: expect.arrayContaining([
          expect.objectContaining({
            value: NEW_LABEL_ID,
            label: "Tier 1",
          }),
        ]),
      }),
    );
  });

  it("auto-selects a newly created record in single-select mode", async () => {
    getListMock.mockResolvedValue({ data: [], count: 0, skip: 0, limit: 50 });
    createOrUpdateMock.mockResolvedValue({
      data: {
        _id: NEW_GROUP_ID,
        name: "Core Payments",
      },
    });

    const onChange: MockFunction = getJestMockFunction();

    render(
      <EntityDropdown
        ariaLabel="Monitor Group"
        modelType={MonitorGroup}
        labelField="name"
        valueField="_id"
        isMultiSelect={false}
        allowQuickCreate={true}
        onChange={onChange}
      />,
    );

    await act(async () => {
      fireEvent.click(screen.getByRole("combobox", { name: "Monitor Group" }));
    });

    fireEvent.click(
      await screen.findByTestId("entity-dropdown-quick-create-button"),
    );

    const dialog: HTMLElement = await screen.findByTestId("modal");
    const nameInput: HTMLElement =
      await within(dialog).findByPlaceholderText("Name");
    fireEvent.change(nameInput, { target: { value: "Core Payments" } });

    await act(async () => {
      fireEvent.click(within(dialog).getByTestId("modal-footer-submit-button"));
    });

    await waitFor(() => {
      expect(onChange).toHaveBeenLastCalledWith(
        NEW_GROUP_ID,
        expect.objectContaining({
          selectedOptions: [
            expect.objectContaining({
              value: NEW_GROUP_ID,
              label: "Core Payments",
            }),
          ],
        }),
      );
    });

    expect(toastSuccessMock).toHaveBeenCalledWith("Monitor Group created");
  });

  it("hides the quick-create button when the user cannot create the related model", async () => {
    activePermissions = [
      Permission.Public,
      Permission.User,
      Permission.CurrentUser,
      Permission.ReadProjectLabel,
    ];

    render(
      <EntityDropdown
        ariaLabel="Labels"
        modelType={Label}
        labelField="name"
        valueField="_id"
        allowQuickCreate={true}
      />,
    );

    await act(async () => {
      fireEvent.click(screen.getByRole("combobox", { name: "Labels" }));
    });

    expect(
      screen.queryByTestId("entity-dropdown-quick-create-button"),
    ).toBeNull();
  });

  it("auto-enables quick-create in ModelForm for Label pickers and preserves outer form progress", async () => {
    createOrUpdateMock.mockResolvedValue({
      data: {
        _id: NEW_LABEL_ID,
        name: "Critical",
        color: { _type: "Color", value: "#3b82f6" },
      },
    });

    render(
      <ModelForm<Monitor>
        id="monitor-quick-create-form"
        modelType={Monitor}
        formType={FormType.Create}
        fields={[
          {
            field: { name: true },
            title: "Monitor Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            dataTestId: "outer-monitor-name",
          },
          {
            field: { labels: true },
            title: "Labels",
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            dropdownModal: {
              type: Label,
              labelField: "name",
              valueField: "_id",
            },
          },
        ]}
      />,
    );

    const monitorNameInput: HTMLInputElement = (await screen.findByTestId(
      "outer-monitor-name",
    )) as HTMLInputElement;
    fireEvent.change(monitorNameInput, {
      target: { value: "Checkout Service" },
    });

    const labelsCombobox: HTMLElement = await screen.findByRole("combobox", {
      name: /Labels/i,
    });

    await act(async () => {
      fireEvent.click(labelsCombobox);
    });

    const quickCreateBtn: HTMLElement = await screen.findByTestId(
      "entity-dropdown-quick-create-button",
    );
    fireEvent.click(quickCreateBtn);

    const dialog: HTMLElement = await screen.findByTestId("modal");
    const labelNameInput: HTMLElement =
      await within(dialog).findByPlaceholderText("Name");
    fireEvent.change(labelNameInput, { target: { value: "Critical" } });

    await act(async () => {
      fireEvent.click(within(dialog).getByTestId("modal-footer-submit-button"));
    });

    await waitFor(() => {
      expect(screen.queryByTestId("modal")).toBeNull();
    });

    // Outer form progress is completely intact AND the new label is now selected.
    expect(monitorNameInput.value).toBe("Checkout Service");
    expect(screen.getByText("Critical")).toBeVisible();
  });

  it("honors allowQuickCreate: false to suppress auto-enabled quick-create in ModelForm", async () => {
    render(
      <ModelForm<Monitor>
        id="monitor-no-quick-create-form"
        modelType={Monitor}
        formType={FormType.Create}
        fields={[
          {
            field: { labels: true },
            title: "Labels",
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            dropdownModal: {
              type: Label,
              labelField: "name",
              valueField: "_id",
              allowQuickCreate: false,
            },
          },
        ]}
      />,
    );

    const labelsCombobox: HTMLElement = await screen.findByRole("combobox", {
      name: /Labels/i,
    });

    await act(async () => {
      fireEvent.click(labelsCombobox);
    });

    expect(
      screen.queryByTestId("entity-dropdown-quick-create-button"),
    ).toBeNull();
  });
});
