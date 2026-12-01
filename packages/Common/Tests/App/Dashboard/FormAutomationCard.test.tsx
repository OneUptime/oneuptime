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
import React, { ReactElement } from "react";
import FormAutomationCard from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/OnSubmit/FormAutomationCard";
import Alert from "../../../Models/DatabaseModels/Alert";
import Form from "../../../Models/DatabaseModels/Form";
import Incident from "../../../Models/DatabaseModels/Incident";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import FormTargetType from "../../../Types/Form/FormTargetType";
import ObjectID from "../../../Types/ObjectID";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

const mockUpdateById: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      updateById: (...args: Array<unknown>): unknown => {
        return mockUpdateById(...args);
      },
    },
  };
});

jest.mock("../../../UI/Components/EntityDropdown/EntityDropdown", () => {
  return {
    __esModule: true,
    default: (props: {
      disabled?: boolean;
      dataTestId?: string;
    }): ReactElement => {
      return React.createElement("button", {
        type: "button",
        disabled: Boolean(props.disabled),
        "data-testid": props.dataTestId || "entity-dropdown",
      });
    },
  };
});

const FORM_ID: string = "f0f0f0f0-0000-4000-8000-0000000000aa";

let onSaved: MockFunction;

beforeEach(() => {
  onSaved = getJestMockFunction();
  mockUpdateById.mockReset();
  mockUpdateById.mockResolvedValue({} as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function renderCard(
  targetType: FormTargetType = FormTargetType.Incident,
): Promise<void> {
  await act(async (): Promise<void> => {
    render(
      <FormAutomationCard
        formId={new ObjectID(FORM_ID)}
        targetType={targetType}
        targetSettings={{}}
        onSaved={() => {
          onSaved();
        }}
      />,
    );
  });
}

describe("FormAutomationCard permissions", () => {
  test("someone who may edit forms and create the target can edit and save automation settings", async () => {
    getJestSpyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });

    await renderCard(FormTargetType.Incident);

    const urlInput: HTMLElement = screen.getByTestId(
      "form-automation-webhook-url",
    );
    expect(urlInput).not.toBeDisabled();

    fireEvent.change(urlInput, {
      target: { value: "https://hooks.example.com/forms" },
    });

    const saveButton: HTMLElement = screen.getByTestId("form-automation-save");
    expect(saveButton).not.toBeDisabled();

    await act(async () => {
      fireEvent.click(saveButton);
    });

    await waitFor(() => {
      expect(mockUpdateById).toHaveBeenCalledTimes(1);
    });
    expect(mockUpdateById.mock.calls[0]![0]).toMatchObject({
      modelType: Form,
      data: {
        targetSettings: {
          webhookUrl: "https://hooks.example.com/forms",
        },
      },
    });
    expect(onSaved).toHaveBeenCalledTimes(1);
  });

  test("someone who may not edit forms finds inputs and save locked", async () => {
    getJestSpyOn(PermissionGate, "check").mockImplementation(((
      model: unknown,
    ): PermissionGateResult => {
      return model instanceof Form
        ? {
            isAllowed: false,
            disabledReason: "You need the Edit Form permission.",
          }
        : { isAllowed: true };
    }) as never);

    await renderCard(FormTargetType.Incident);

    expect(screen.getByTestId("form-automation-webhook-url")).toHaveAttribute(
      "readonly",
    );
    expect(
      screen.getByTestId("form-automation-trigger-workflow"),
    ).toBeDisabled();
    expect(screen.getByTestId("form-automation-save")).toBeDisabled();
    expect(mockUpdateById).not.toHaveBeenCalled();
  });

  test.each([
    [
      FormTargetType.Incident,
      Incident,
      "You need the Create Incident permission.",
    ],
    [FormTargetType.Alert, Alert, "You need the Create Alert permission."],
    [
      FormTargetType.ScheduledMaintenance,
      ScheduledMaintenance,
      "You need the Create Scheduled Maintenance permission.",
    ],
  ])(
    "someone who may edit forms but may not create %s finds automation inputs and save locked",
    async (
      targetType: FormTargetType,
      targetModel: new () => unknown,
      reason: string,
    ) => {
      getJestSpyOn(PermissionGate, "check").mockImplementation(((
        model: unknown,
      ): PermissionGateResult => {
        return model instanceof targetModel
          ? { isAllowed: false, disabledReason: reason }
          : { isAllowed: true };
      }) as never);

      await renderCard(targetType);

      expect(screen.getByTestId("form-automation-webhook-url")).toHaveAttribute(
        "readonly",
      );
      expect(
        screen.getByTestId("form-automation-trigger-workflow"),
      ).toBeDisabled();
      expect(screen.getByTestId("form-automation-save")).toBeDisabled();
      expect(mockUpdateById).not.toHaveBeenCalled();
    },
  );
});
