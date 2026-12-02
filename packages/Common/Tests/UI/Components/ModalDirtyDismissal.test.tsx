import Monitor from "../../../Models/DatabaseModels/Monitor";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import BasicFormModal from "../../../UI/Components/FormModal/BasicFormModal";
import { FormType } from "../../../UI/Components/Forms/ModelForm";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import Modal from "../../../UI/Components/Modal/Modal";
import ModelFormModal from "../../../UI/Components/ModelFormModal/ModelFormModal";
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

const OWNER_PERMISSIONS: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
  Permission.ProjectOwner,
];

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return OWNER_PERMISSIONS;
      },
      getProjectPermissions: () => {
        return {
          permissions: OWNER_PERMISSIONS.map((permission: Permission) => {
            return {
              permission,
              labelIds: [],
              _type: "UserPermission",
            } as UserPermission;
          }),
        };
      },
      getGlobalPermissions: () => {
        return { globalPermissions: OWNER_PERMISSIONS };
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

interface SimpleFormValues {
  title: string;
  notes?: string;
}

const getBackdropLayer: (modal: HTMLElement) => HTMLElement = (
  modal: HTMLElement,
): HTMLElement => {
  return modal.parentElement!;
};

beforeEach(() => {
  getItemMock.mockReset();
  createOrUpdateMock.mockReset();
  createOrUpdateMock.mockResolvedValue({ data: {} });
});

afterEach(() => {
  cleanup();
});

describe("Modal dirty-state dismissal guard", () => {
  it("closes immediately on backdrop, Escape, X, and Cancel when clean", () => {
    const onClose: MockFunction = getJestMockFunction();
    const { rerender } = render(
      <Modal
        title="Clean Dialog"
        isDirty={false}
        onClose={onClose}
        onSubmit={getJestMockFunction()}
      >
        <input aria-label="Title" />
      </Modal>,
    );

    fireEvent.mouseDown(getBackdropLayer(screen.getByTestId("modal")));
    fireEvent.click(getBackdropLayer(screen.getByTestId("modal")));
    expect(onClose).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(document, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByTestId("close-button"));
    expect(onClose).toHaveBeenCalledTimes(3);

    fireEvent.click(screen.getByTestId("modal-footer-close-button"));
    expect(onClose).toHaveBeenCalledTimes(4);
    expect(screen.queryByTestId("modal-discard-confirm-bar")).toBeNull();

    // Explicit opt-out closes immediately on backdrop click even when dirty.
    rerender(
      <Modal
        title="Clean Dialog"
        isDirty={true}
        confirmCloseWhenDirty={false}
        onClose={onClose}
        onSubmit={getJestMockFunction()}
      >
        <input aria-label="Title" />
      </Modal>,
    );

    const optOutBackdrop: HTMLElement = getBackdropLayer(
      screen.getByTestId("modal"),
    );
    fireEvent.mouseDown(optOutBackdrop);
    fireEvent.click(optOutBackdrop);
    expect(onClose).toHaveBeenCalledTimes(5);
    expect(screen.queryByTestId("modal-discard-confirm-bar")).toBeNull();
  });

  it("intercepts accidental backdrop clicks when dirty, restores editing on Keep Editing or Escape, and lets explicit Cancel, X, and Escape close immediately", () => {
    const onClose: MockFunction = getJestMockFunction();

    render(
      <Modal
        title="Dirty Dialog"
        isDirty={true}
        onClose={onClose}
        onSubmit={getJestMockFunction()}
      >
        <input aria-label="Title" defaultValue="Draft" />
      </Modal>,
    );

    // 1. Accidental backdrop click opens inline discard confirmation bar without closing.
    const backdrop: HTMLElement = getBackdropLayer(screen.getByTestId("modal"));
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);

    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByTestId("modal-discard-confirm-bar")).toHaveTextContent(
      "Discard unsaved changes?",
    );
    expect(document.activeElement).toBe(
      screen.getByTestId("modal-discard-keep-editing-button"),
    );

    // Clicking Keep Editing returns to the normal footer.
    fireEvent.click(screen.getByTestId("modal-discard-keep-editing-button"));
    expect(screen.queryByTestId("modal-discard-confirm-bar")).toBeNull();
    expect(screen.getByTestId("modal-footer-submit-button")).toBeVisible();
    expect(onClose).not.toHaveBeenCalled();

    // 2. Escape while the discard confirmation bar is open dismisses the bar without closing.
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(screen.getByTestId("modal-discard-confirm-bar")).toBeVisible();
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByTestId("modal-discard-confirm-bar")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();

    // 3. Clicking Discard in the confirmation bar closes the dialog.
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(screen.getByTestId("modal-discard-confirm-bar")).toBeVisible();
    fireEvent.click(screen.getByTestId("modal-discard-confirm-button"));
    expect(onClose).toHaveBeenCalledTimes(1);

    // 4. Explicit Escape, header X, and footer Cancel close immediately without trapping.
    fireEvent.keyDown(document, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByTestId("close-button"));
    expect(onClose).toHaveBeenCalledTimes(3);

    fireEvent.click(screen.getByTestId("modal-footer-close-button"));
    expect(onClose).toHaveBeenCalledTimes(4);
    expect(screen.queryByTestId("modal-discard-confirm-bar")).toBeNull();
  });

  it("clears the confirmation bar if the modal becomes clean again", () => {
    const onClose: MockFunction = getJestMockFunction();
    const { rerender } = render(
      <Modal
        title="Dirty Dialog"
        isDirty={true}
        onClose={onClose}
        onSubmit={getJestMockFunction()}
      >
        <div>Body</div>
      </Modal>,
    );

    const backdrop: HTMLElement = getBackdropLayer(screen.getByTestId("modal"));
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(screen.getByTestId("modal-discard-confirm-bar")).toBeVisible();

    rerender(
      <Modal
        title="Dirty Dialog"
        isDirty={false}
        onClose={onClose}
        onSubmit={getJestMockFunction()}
      >
        <div>Body</div>
      </Modal>,
    );

    expect(screen.queryByTestId("modal-discard-confirm-bar")).toBeNull();
  });
});

describe("BasicFormModal dirty-state dismissal guard", () => {
  it("closes immediately on backdrop click when untouched even with initialValues, and guards backdrop clicks once the user edits a field", async () => {
    const onClose: MockFunction = getJestMockFunction();

    render(
      <BasicFormModal<SimpleFormValues>
        title="New Note"
        onClose={onClose}
        onSubmit={getJestMockFunction()}
        formProps={{
          id: "dirty-basic-form",
          initialValues: { title: "Prefilled Title" },
          fields: [
            {
              field: { title: true },
              title: "Title",
              fieldType: FormFieldSchemaType.Text,
              required: true,
              dataTestId: "title-input",
            },
          ],
        }}
      />,
    );

    // Untouched form with prefilled initialValues closes immediately on backdrop click.
    const backdrop: HTMLElement = getBackdropLayer(screen.getByTestId("modal"));
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("modal-discard-confirm-bar")).toBeNull();

    // User edits the input: accidental backdrop click asks to confirm and preserves the value on Keep Editing.
    const input: HTMLInputElement = screen.getByTestId(
      "title-input",
    ) as HTMLInputElement;

    fireEvent.change(input, { target: { value: "Edited Title" } });
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("modal-discard-confirm-bar")).toBeVisible();

    fireEvent.click(screen.getByTestId("modal-discard-keep-editing-button"));
    expect(screen.queryByTestId("modal-discard-confirm-bar")).toBeNull();
    expect(input.value).toBe("Edited Title");

    // Confirming Discard calls onClose.
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(screen.getByTestId("modal-discard-confirm-bar")).toBeVisible();
    fireEvent.click(screen.getByTestId("modal-discard-confirm-button"));
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  it("clears dirty state when isLoading unmounts and remounts BasicForm", () => {
    const onClose: MockFunction = getJestMockFunction();

    const modalProps: React.ComponentProps<
      typeof BasicFormModal<SimpleFormValues>
    > = {
      title: "Require Password",
      onClose: onClose,
      onSubmit: getJestMockFunction(),
      formProps: {
        id: "dirty-loading-reset-form",
        fields: [
          {
            field: { title: true },
            title: "Title",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            dataTestId: "title-input",
          },
        ],
      },
    };

    const { rerender } = render(
      <BasicFormModal<SimpleFormValues> {...modalProps} isLoading={false} />,
    );

    fireEvent.change(screen.getByTestId("title-input"), {
      target: { value: "Draft" },
    });

    // Toggling isLoading unmounts BasicForm and discards its local edits.
    rerender(
      <BasicFormModal<SimpleFormValues> {...modalProps} isLoading={true} />,
    );
    rerender(
      <BasicFormModal<SimpleFormValues>
        {...modalProps}
        isLoading={false}
        error="Permission denied"
      />,
    );

    // The remounted form is clean again, so backdrop click closes immediately.
    const backdrop: HTMLElement = getBackdropLayer(screen.getByTestId("modal"));
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("modal-discard-confirm-bar")).toBeNull();
  });
});

describe("ModelFormModal dirty-state dismissal guard", () => {
  it("closes immediately on an untouched edit form and guards backdrop dismissal after a field changes", async () => {
    const monitorId: ObjectID = new ObjectID(
      "11111111-1111-4111-8111-111111111111",
    );
    const existing: Monitor = new Monitor();
    existing.id = monitorId;
    existing.name = "Checkout API";

    getItemMock.mockResolvedValue(existing);

    const onClose: MockFunction = getJestMockFunction();

    render(
      <ModelFormModal<Monitor>
        title="Edit Monitor"
        modelType={Monitor}
        modelIdToEdit={monitorId}
        onClose={onClose}
        formProps={{
          id: "dirty-model-form",
          modelType: Monitor,
          formType: FormType.Update,
          fields: [
            {
              field: { name: true },
              title: "Name",
              fieldType: FormFieldSchemaType.Text,
              required: true,
              dataTestId: "monitor-name-input",
            },
          ],
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByDisplayValue("Checkout API")).toBeVisible();
    });

    // Loaded edit record has not been modified by the user yet -> backdrop closes directly.
    const backdrop: HTMLElement = getBackdropLayer(screen.getByTestId("modal"));
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("modal-discard-confirm-bar")).toBeNull();

    // User modifies the name -> accidental backdrop click triggers the inline discard confirmation.
    const nameInput: HTMLInputElement = screen.getByTestId(
      "monitor-name-input",
    ) as HTMLInputElement;

    await act(async () => {
      fireEvent.change(nameInput, { target: { value: "Checkout API v2" } });
    });

    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("modal-discard-confirm-bar")).toBeVisible();

    fireEvent.click(screen.getByTestId("modal-discard-confirm-button"));
    expect(onClose).toHaveBeenCalledTimes(2);
  });
});
