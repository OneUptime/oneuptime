import { ButtonStyleType } from "../../../UI/Components/Button/Button";
import BasicFormModal from "../../../UI/Components/FormModal/BasicFormModal";
import BasicForm from "../../../UI/Components/Forms/BasicForm";
import FormFieldSchemaType from "../../../UI/Components/Forms/Types/FormFieldSchemaType";
import Modal from "../../../UI/Components/Modal/Modal";
import TextArea from "../../../UI/Components/TextArea/TextArea";
import {
  getSubmitShortcutAriaKeyShortcuts,
  getSubmitShortcutHint,
  isDestructiveButtonStyle,
  isSubmitShortcutEvent,
} from "../../../UI/Utils/SubmitShortcut";
import { JSONObject } from "../../../Types/JSON";
import getJestMockFunction, { MockFunction } from "../../MockType";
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
import { afterEach, describe, expect, test } from "@jest/globals";

describe("SubmitShortcut utilities", () => {
  test("recognizes Cmd+Enter and Ctrl+Enter and rejects composing, prevented, or extra-modifier chords", () => {
    expect(isSubmitShortcutEvent({ key: "Enter", metaKey: true })).toBe(true);
    expect(isSubmitShortcutEvent({ key: "Enter", ctrlKey: true })).toBe(true);
    expect(isSubmitShortcutEvent({ key: "Enter" })).toBe(false);
    expect(isSubmitShortcutEvent({ key: "a", metaKey: true })).toBe(false);
    expect(
      isSubmitShortcutEvent({ key: "Enter", metaKey: true, shiftKey: true }),
    ).toBe(false);
    expect(
      isSubmitShortcutEvent({ key: "Enter", ctrlKey: true, altKey: true }),
    ).toBe(false);
    expect(
      isSubmitShortcutEvent({
        key: "Enter",
        metaKey: true,
        isComposing: true,
      }),
    ).toBe(false);
    expect(
      isSubmitShortcutEvent({
        key: "Enter",
        metaKey: true,
        defaultPrevented: true,
      }),
    ).toBe(false);
  });

  test("identifies destructive button styles", () => {
    expect(isDestructiveButtonStyle(ButtonStyleType.DANGER)).toBe(true);
    expect(isDestructiveButtonStyle(ButtonStyleType.DANGER_OUTLINE)).toBe(true);
    expect(isDestructiveButtonStyle(ButtonStyleType.PRIMARY)).toBe(false);
    expect(isDestructiveButtonStyle(ButtonStyleType.NORMAL)).toBe(false);
    expect(isDestructiveButtonStyle(undefined)).toBe(false);
  });

  test("formats platform-appropriate keycap hints and aria-keyshortcuts", () => {
    expect(getSubmitShortcutHint(true)).toBe("⌘↵");
    expect(getSubmitShortcutHint(false)).toBe("Ctrl↵");
    expect(getSubmitShortcutAriaKeyShortcuts(true)).toBe("Meta+Enter");
    expect(getSubmitShortcutAriaKeyShortcuts(false)).toBe("Control+Enter");
  });
});

describe("TextArea Cmd/Ctrl+Enter", () => {
  afterEach(() => {
    cleanup();
  });

  test("fires onSubmitShortcut on Cmd+Enter / Ctrl+Enter and leaves plain Enter for newlines", () => {
    const onSubmitShortcut: MockFunction = getJestMockFunction();

    render(
      <TextArea dataTestId="notes-area" onSubmitShortcut={onSubmitShortcut} />,
    );

    const textarea: HTMLElement = screen.getByTestId("notes-area");

    fireEvent.keyDown(textarea, { key: "Enter" });
    expect(onSubmitShortcut).not.toHaveBeenCalled();

    fireEvent.keyDown(textarea, { key: "Enter", metaKey: true });
    expect(onSubmitShortcut).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(textarea, { key: "Enter", ctrlKey: true });
    expect(onSubmitShortcut).toHaveBeenCalledTimes(2);
  });

  test("respects defaultPrevented from onKeyDown and IME composition", () => {
    const onSubmitShortcut: MockFunction = getJestMockFunction();

    render(
      <TextArea
        dataTestId="notes-area"
        onKeyDown={(event: React.KeyboardEvent<HTMLTextAreaElement>) => {
          if (event.ctrlKey) {
            event.preventDefault();
          }
        }}
        onSubmitShortcut={onSubmitShortcut}
      />,
    );

    const textarea: HTMLElement = screen.getByTestId("notes-area");

    fireEvent.keyDown(textarea, { key: "Enter", ctrlKey: true });
    expect(onSubmitShortcut).not.toHaveBeenCalled();

    const composing: KeyboardEvent = new KeyboardEvent("keydown", {
      key: "Enter",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    Object.defineProperty(composing, "isComposing", { value: true });
    textarea.dispatchEvent(composing);
    expect(onSubmitShortcut).not.toHaveBeenCalled();
  });
});

describe("BasicForm Cmd/Ctrl+Enter", () => {
  afterEach(() => {
    cleanup();
  });

  test("submits a single-step form once from Input or TextArea and shows a visual-only keycap hint", async () => {
    const onSubmit: MockFunction = getJestMockFunction();

    render(
      <BasicForm
        id="single-form"
        fields={[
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
          },
        ]}
        onSubmit={onSubmit}
        submitButtonText="Save"
        disableAutofocus={true}
      />,
    );

    const nameInput: HTMLElement = await screen.findByRole("textbox", {
      name: "Name",
    });
    const descriptionArea: HTMLElement = screen.getByRole("textbox", {
      name: /^Description/,
    });
    const submitButton: HTMLElement = screen.getByRole("button", {
      name: "Save",
    });

    expect(submitButton.textContent).toBe("Save");
    expect(submitButton.querySelector("kbd")).toHaveAttribute(
      "data-shortcut-hint",
    );

    fireEvent.change(nameInput, { target: { value: "API Monitor" } });
    fireEvent.change(descriptionArea, { target: { value: "Line 1\nLine 2" } });

    // Cmd+Enter in TextArea submits cleanly.
    fireEvent.keyDown(descriptionArea, { key: "Enter", metaKey: true });
    await waitFor(() => {
      expect(onSubmit).toHaveBeenCalledTimes(1);
    });

    // Ctrl+Enter in Input submits exactly once (no double-submit with Input.onEnterPress).
    fireEvent.keyDown(nameInput, { key: "Enter", ctrlKey: true });
    await waitFor(() => {
      expect(onSubmit).toHaveBeenCalledTimes(2);
    });
  });

  test("advances Next on non-final wizard steps and submits on the final step", async () => {
    const onSubmit: MockFunction = getJestMockFunction();

    render(
      <BasicForm
        id="wizard-shortcut"
        steps={[
          { id: "details", title: "Details" },
          { id: "notes", title: "Notes" },
        ]}
        fields={[
          {
            field: { name: true },
            title: "Name",
            stepId: "details",
            fieldType: FormFieldSchemaType.Text,
            required: true,
          },
          {
            field: { notes: true },
            title: "Notes",
            stepId: "notes",
            fieldType: FormFieldSchemaType.LongText,
          },
        ]}
        onSubmit={onSubmit}
        submitButtonText="Create"
        disableAutofocus={true}
      />,
    );

    const nameInput: HTMLElement = await screen.findByRole("textbox", {
      name: "Name",
    });
    fireEvent.change(nameInput, { target: { value: "Checkout" } });
    fireEvent.keyDown(nameInput, { key: "Enter", metaKey: true });

    const notesArea: HTMLElement = await screen.findByRole("textbox", {
      name: /^Notes/,
    });
    expect(onSubmit).not.toHaveBeenCalled();

    fireEvent.keyDown(notesArea, { key: "Enter", ctrlKey: true });
    await waitFor(() => {
      expect(onSubmit).toHaveBeenCalledTimes(1);
    });
  });

  test("never submits on Cmd/Ctrl+Enter when loading or destructive", async () => {
    const onSubmit: MockFunction = getJestMockFunction();

    const { rerender } = render(
      <BasicForm
        id="destructive-form"
        fields={[
          {
            field: { confirm: true },
            title: "Confirm",
            fieldType: FormFieldSchemaType.Text,
          },
        ]}
        onSubmit={onSubmit}
        submitButtonText="Delete"
        submitButtonStyleType={ButtonStyleType.DANGER}
        disableAutofocus={true}
      />,
    );

    const input: HTMLElement = await screen.findByRole("textbox", {
      name: /^Confirm/,
    });
    expect(
      screen.getByRole("button", { name: "Delete" }).querySelector("kbd"),
    ).toBeNull();
    fireEvent.keyDown(input, { key: "Enter", metaKey: true });
    expect(onSubmit).not.toHaveBeenCalled();

    rerender(
      <BasicForm
        id="destructive-form"
        fields={[
          {
            field: { confirm: true },
            title: "Confirm",
            fieldType: FormFieldSchemaType.Text,
          },
        ]}
        onSubmit={onSubmit}
        submitButtonText="Save"
        submitButtonStyleType={ButtonStyleType.PRIMARY}
        isLoading={true}
        disableAutofocus={true}
      />,
    );

    fireEvent.keyDown(input, { key: "Enter", ctrlKey: true });
    expect(onSubmit).not.toHaveBeenCalled();
  });
});

describe("Modal and BasicFormModal Cmd/Ctrl+Enter", () => {
  afterEach(() => {
    cleanup();
  });

  test("submits a non-destructive Modal on Cmd+Enter / Ctrl+Enter and renders a visual-only keycap hint", () => {
    const onSubmit: MockFunction = getJestMockFunction();

    render(
      <Modal
        title="Edit monitor"
        submitButtonText="Save Changes"
        onSubmit={onSubmit}
        onClose={getJestMockFunction()}
      >
        <textarea aria-label="Summary" />
      </Modal>,
    );

    const submitButton: HTMLElement = screen.getByTestId(
      "modal-footer-submit-button",
    );
    expect(submitButton.textContent).toBe("Save Changes");
    expect(submitButton.querySelector("kbd")).toHaveAttribute(
      "data-shortcut-hint",
    );

    fireEvent.keyDown(screen.getByLabelText("Summary"), {
      key: "Enter",
      metaKey: true,
    });
    fireEvent.keyDown(screen.getByLabelText("Summary"), {
      key: "Enter",
      ctrlKey: true,
    });

    expect(onSubmit).toHaveBeenCalledTimes(2);
  });

  test.each([
    ["DANGER", { submitButtonStyleType: ButtonStyleType.DANGER }],
    [
      "DANGER_OUTLINE",
      { submitButtonStyleType: ButtonStyleType.DANGER_OUTLINE },
    ],
    ["isInitialFocusOnCloseButton", { isInitialFocusOnCloseButton: true }],
    ["isInitialFocusOnDialog", { isInitialFocusOnDialog: true }],
    ["isLoading", { isLoading: true }],
    ["isBodyLoading", { isBodyLoading: true }],
    ["disableSubmitButton", { disableSubmitButton: true }],
  ])(
    "never submits or shows a shortcut keycap on Modal when %s is set",
    (_label: string, extraProps: Record<string, unknown>) => {
      const onSubmit: MockFunction = getJestMockFunction();

      render(
        <Modal
          title="Confirm action"
          submitButtonText="Confirm"
          onSubmit={onSubmit}
          onClose={getJestMockFunction()}
          {...extraProps}
        >
          <p>Are you sure?</p>
        </Modal>,
      );

      expect(
        screen.getByTestId("modal-footer-submit-button").querySelector("kbd"),
      ).toBeNull();

      fireEvent.keyDown(document, { key: "Enter", metaKey: true });
      fireEvent.keyDown(document, { key: "Enter", ctrlKey: true });

      expect(onSubmit).not.toHaveBeenCalled();
    },
  );

  test("ignores Cmd/Ctrl+Enter while IME is composing or event is defaultPrevented", () => {
    const onSubmit: MockFunction = getJestMockFunction();

    render(
      <Modal
        title="Edit monitor"
        onSubmit={onSubmit}
        onClose={getJestMockFunction()}
      >
        <div>Body</div>
      </Modal>,
    );

    const composing: KeyboardEvent = new KeyboardEvent("keydown", {
      key: "Enter",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    Object.defineProperty(composing, "isComposing", { value: true });
    document.dispatchEvent(composing);

    const prevented: KeyboardEvent = new KeyboardEvent("keydown", {
      key: "Enter",
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    prevented.preventDefault();
    document.dispatchEvent(prevented);

    expect(onSubmit).not.toHaveBeenCalled();
  });

  test("walks stepped BasicFormModal via Cmd/Ctrl+Enter and submits once on the final step", async () => {
    const onSubmit: MockFunction = getJestMockFunction();

    render(
      <BasicFormModal<JSONObject>
        title="Change State"
        submitButtonText="Change State"
        onClose={getJestMockFunction()}
        onSubmit={onSubmit}
        formProps={{
          id: "modal-wizard-shortcut",
          disableAutofocus: true,
          steps: [
            { id: "state", title: "State" },
            { id: "note", title: "Note" },
          ],
          fields: [
            {
              field: { state: true },
              title: "State",
              stepId: "state",
              fieldType: FormFieldSchemaType.Text,
              required: true,
            },
            {
              field: { note: true },
              title: "Note",
              stepId: "note",
              fieldType: FormFieldSchemaType.LongText,
            },
          ],
        }}
      />,
    );

    const stateInput: HTMLElement = await screen.findByRole("textbox", {
      name: "State",
    });
    await act(async () => {});

    fireEvent.change(stateInput, { target: { value: "Resolved" } });
    fireEvent.keyDown(stateInput, { key: "Enter", metaKey: true });

    const noteArea: HTMLElement = await screen.findByRole("textbox", {
      name: /^Note/,
    });
    expect(onSubmit).not.toHaveBeenCalled();

    fireEvent.change(noteArea, { target: { value: "Mitigated" } });
    fireEvent.keyDown(noteArea, { key: "Enter", ctrlKey: true });

    await waitFor(() => {
      expect(onSubmit).toHaveBeenCalledTimes(1);
    });
    expect(onSubmit.mock.calls[0]?.[0]).toEqual(
      expect.objectContaining({ state: "Resolved", note: "Mitigated" }),
    );
  });
});
