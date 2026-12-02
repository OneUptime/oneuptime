import BasicForm from "../../../../UI/Components/Forms/BasicForm";
import Fields from "../../../../UI/Components/Forms/Types/Fields";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "../../../../UI/Components/Forms/Types/FormValues";
import { FormStep } from "../../../../UI/Components/Forms/Types/FormStep";
import { JSONObject, JSONValue } from "../../../../Types/JSON";
import getJestMockFunction, { MockFunction } from "../../../MockType";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { UserEvent } from "@testing-library/user-event/dist/types/setup/setup";
import React, { createRef, ReactElement, RefObject } from "react";
import { afterEach, describe, expect, test } from "@jest/globals";

function isBrowser(values: FormValues<JSONObject>): boolean {
  return values["kind"] === "browser";
}

const STEPS: Array<FormStep<JSONObject>> = [
  { title: "Details", id: "details" },
  { title: "Browser Settings", id: "browser", showIf: isBrowser },
  { title: "Confirmation", id: "confirmation" },
];

const FIELDS: Fields<JSONObject> = [
  {
    field: { name: true },
    title: "Name",
    fieldType: FormFieldSchemaType.Text,
    stepId: "details",
    required: true,
  },
  {
    field: { kind: true },
    title: "Kind",
    fieldType: FormFieldSchemaType.Text,
    stepId: "details",
    defaultValue: "server",
  },
  {
    field: { origin: true },
    title: "Origin",
    fieldType: FormFieldSchemaType.Text,
    stepId: "browser",
    showIf: isBrowser,
    required: true,
  },
  {
    field: { confirmation: true },
    title: "Confirmation Text",
    fieldType: FormFieldSchemaType.Text,
    stepId: "confirmation",
    required: true,
  },
];

interface FormHandle {
  setFieldValue: (name: string, value: JSONValue) => void;
  submitForm: () => void;
}

interface WizardOptions {
  hideSubmitButton?: boolean;
  isLoading?: boolean;
  summary?: boolean;
  onFormStepChange?: (stepId: string) => void;
}

interface RenderWizardResult extends RenderResult {
  user: UserEvent;
  handleSubmit: MockFunction;
  formRef: RefObject<FormHandle>;
  view: (options?: WizardOptions) => ReactElement;
}

function renderWizard(options: WizardOptions = {}): RenderWizardResult {
  const handleSubmit: MockFunction = getJestMockFunction();
  const formRef: RefObject<FormHandle> = createRef<FormHandle>();
  const view: (overrides?: WizardOptions) => ReactElement = (
    overrides: WizardOptions = options,
  ): ReactElement => {
    return (
      <BasicForm
        id="step-navigation-wizard"
        ref={formRef}
        fields={FIELDS}
        steps={STEPS}
        onSubmit={handleSubmit}
        onFormStepChange={overrides.onFormStepChange}
        submitButtonText="Create"
        hideSubmitButton={overrides.hideSubmitButton}
        isLoading={overrides.isLoading}
        summary={{ enabled: overrides.summary || false }}
        disableAutofocus={true}
      />
    );
  };

  return {
    ...render(view()),
    handleSubmit,
    formRef,
    view,
    user: userEvent.setup({ delay: null }),
  };
}

async function enterName(): Promise<void> {
  fireEvent.change(await screen.findByRole("textbox", { name: "Name" }), {
    target: { value: "Production" },
  });
}

async function goNext(user: UserEvent): Promise<void> {
  await user.click(screen.getByRole("button", { name: "Next" }));
}

function progress(): HTMLElement {
  return screen.getByRole("navigation", { name: "Progress" });
}

async function goToStep(user: UserEvent, title: string): Promise<void> {
  await user.click(within(progress()).getByText(title));
}

async function expectInputValue(name: string, value: string): Promise<void> {
  await waitFor(() => {
    expect(screen.getByRole("textbox", { name })).toHaveValue(value);
  });
}

describe("BasicForm step navigation", () => {
  afterEach(() => {
    cleanup();
  });

  test("shows the mobile step title and visible count without a Back button on the first step", async () => {
    renderWizard();
    await screen.findByRole("textbox", { name: "Name" });

    expect(
      screen.queryByRole("button", { name: "Back" }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Step 1 of 2");
    expect(screen.getByRole("status")).toHaveTextContent("Details");
    expect(screen.getByRole("status")).toHaveClass("lg:hidden");
  });

  test("returns through a completed sidebar step and preserves edits without a Back button or submission", async () => {
    const { user, handleSubmit }: RenderWizardResult = renderWizard();
    await enterName();
    await goNext(user);
    await screen.findByRole("textbox", { name: "Confirmation Text" });

    expect(
      screen.queryByRole("button", { name: "Back" }),
    ).not.toBeInTheDocument();
    await goToStep(user, "Details");

    await expectInputValue("Name", "Production");
    expect(handleSubmit).not.toHaveBeenCalled();
  });

  test("does not skip to an unfinished sidebar step", async () => {
    const { user, handleSubmit }: RenderWizardResult = renderWizard();
    await screen.findByRole("textbox", { name: "Name" });

    await goToStep(user, "Confirmation");

    expect(screen.getByRole("textbox", { name: "Name" })).toBeVisible();
    expect(
      screen.queryByRole("textbox", { name: "Confirmation Text" }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Step 1 of 2");
    expect(handleSubmit).not.toHaveBeenCalled();
  });

  test("skips a hidden conditional step in both directions and updates the progress count", async () => {
    const { user }: RenderWizardResult = renderWizard();
    await enterName();
    await goNext(user);

    expect(
      await screen.findByRole("textbox", { name: "Confirmation Text" }),
    ).toBeVisible();
    expect(screen.getByRole("status")).toHaveTextContent("Step 2 of 2");
    await goToStep(user, "Details");
    await expectInputValue("Name", "Production");

    fireEvent.change(screen.getByRole("textbox", { name: /^Kind/ }), {
      target: { value: "browser" },
    });
    await goNext(user);
    expect(
      await screen.findByRole("textbox", { name: "Origin" }),
    ).toBeVisible();
    expect(screen.getByRole("status")).toHaveTextContent("Step 2 of 3");
    fireEvent.change(screen.getByRole("textbox", { name: "Origin" }), {
      target: { value: "https://example.com" },
    });
    await goNext(user);
    await screen.findByRole("textbox", { name: "Confirmation Text" });
    await goToStep(user, "Browser Settings");
    await expectInputValue("Origin", "https://example.com");
  });

  test("lets users leave an invalid current step and still validates it when they return", async () => {
    const { user, handleSubmit }: RenderWizardResult = renderWizard();
    await enterName();
    await goNext(user);
    await user.click(screen.getByRole("button", { name: "Create" }));
    expect(
      await screen.findByText("Confirmation Text is required."),
    ).toBeVisible();

    await goToStep(user, "Details");
    await expectInputValue("Name", "Production");
    await goNext(user);
    await user.click(screen.getByRole("button", { name: "Create" }));
    expect(
      await screen.findByText("Confirmation Text is required."),
    ).toBeVisible();
    expect(handleSubmit).not.toHaveBeenCalled();
  });

  test("uses live eligible steps for imperative Next and immediate sidebar navigation after changing a condition", async () => {
    let recordNavigation: boolean = false;
    let returnedFromConfirmation: boolean = false;
    const visitedSteps: Array<string> = [];
    const { formRef, user, handleSubmit }: RenderWizardResult = renderWizard({
      hideSubmitButton: true,
      onFormStepChange: (stepId: string): void => {
        if (!recordNavigation) {
          return;
        }
        if (visitedSteps[visitedSteps.length - 1] !== stepId) {
          visitedSteps.push(stepId);
        }
        if (stepId === "confirmation" && !returnedFromConfirmation) {
          returnedFromConfirmation = true;
          // Navigate before the passive effect refreshes the stored step list.
          within(progress()).getByText("Details").click();
        }
      },
    });
    await enterName();
    fireEvent.change(screen.getByRole("textbox", { name: /^Kind/ }), {
      target: { value: "browser" },
    });
    act(() => {
      formRef.current?.submitForm();
    });
    await screen.findByRole("textbox", { name: "Origin" });
    await goToStep(user, "Details");
    await expectInputValue("Name", "Production");

    recordNavigation = true;
    act(() => {
      // A modal footer can submit before React commits the filtered step list.
      formRef.current?.setFieldValue("kind", "server");
      formRef.current?.submitForm();
    });

    await waitFor(() => {
      expect(visitedSteps).toEqual(["confirmation", "details"]);
    });
    await expectInputValue("Name", "Production");
    expect(
      screen.queryByRole("textbox", { name: "Origin" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Back" }),
    ).not.toBeInTheDocument();
    expect(handleSubmit).not.toHaveBeenCalled();
  });

  test("keeps completed sidebar steps available without a Back button when a modal owns submission", async () => {
    const { formRef, user, handleSubmit }: RenderWizardResult = renderWizard({
      hideSubmitButton: true,
    });
    await enterName();
    act(() => {
      formRef.current?.submitForm();
    });
    await screen.findByRole("textbox", { name: "Confirmation Text" });

    expect(
      screen.queryByRole("button", { name: "Create" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Next" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Back" }),
    ).not.toBeInTheDocument();
    await goToStep(user, "Details");
    await expectInputValue("Name", "Production");
    expect(handleSubmit).not.toHaveBeenCalled();
  });

  test("preserves progress and values through loading without adding a Back button", async () => {
    const { user, rerender, view }: RenderWizardResult = renderWizard();
    await enterName();
    await goNext(user);
    await screen.findByRole("textbox", { name: "Confirmation Text" });
    rerender(view({ isLoading: true }));

    expect(screen.getByRole("status")).toHaveTextContent("Step 2 of 2");
    expect(
      screen.queryByRole("button", { name: "Back" }),
    ).not.toBeInTheDocument();
    rerender(view({ isLoading: false }));
    await goToStep(user, "Details");
    await expectInputValue("Name", "Production");
  });

  test("returns from summary to the last visible step and preserves its value", async () => {
    const { user, handleSubmit }: RenderWizardResult = renderWizard({
      summary: true,
    });
    await enterName();
    await goNext(user);
    fireEvent.change(
      await screen.findByRole("textbox", { name: "Confirmation Text" }),
      {
        target: { value: "Ready" },
      },
    );
    await goNext(user);
    await waitFor(() => {
      expect(screen.getByRole("status")).toHaveTextContent("Summary");
    });
    expect(screen.getByRole("status")).toHaveTextContent("Step 3 of 3");

    expect(
      screen.queryByRole("button", { name: "Back" }),
    ).not.toBeInTheDocument();
    await goToStep(user, "Confirmation");
    await expectInputValue("Confirmation Text", "Ready");
    expect(handleSubmit).not.toHaveBeenCalled();
  });

  test("opens on the first step its values show, never on a first step its showIf hides", async () => {
    /*
     * An edit form whose first step has nothing to ask of this record (a
     * Cloudflare connection's Connection step: its settings all come after
     * its credentials) opens on the step after it, not on an empty page.
     */
    const handleSubmit: MockFunction = getJestMockFunction();
    const user: UserEvent = userEvent.setup({ delay: null });

    render(
      <BasicForm
        id="hidden-first-step"
        fields={FIELDS}
        steps={[
          { title: "Browser Settings", id: "browser", showIf: isBrowser },
          { title: "Details", id: "details" },
          { title: "Confirmation", id: "confirmation" },
        ]}
        initialValues={{ kind: "server" }}
        onSubmit={handleSubmit}
        submitButtonText="Create"
        disableAutofocus={true}
      />,
    );

    expect(await screen.findByRole("textbox", { name: "Name" })).toBeVisible();
    expect(
      screen.queryByRole("textbox", { name: "Origin" }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Step 1 of 2");
    expect(screen.getByRole("status")).toHaveTextContent("Details");

    // And the steps after it follow as before.
    await enterName();
    await goNext(user);
    expect(
      await screen.findByRole("textbox", { name: "Confirmation Text" }),
    ).toBeVisible();
    expect(handleSubmit).not.toHaveBeenCalled();
  });

  test("a first step its values show is where the form opens, as it always was", async () => {
    render(
      <BasicForm
        id="shown-first-step"
        fields={FIELDS}
        steps={[
          { title: "Browser Settings", id: "browser", showIf: isBrowser },
          { title: "Details", id: "details" },
          { title: "Confirmation", id: "confirmation" },
        ]}
        initialValues={{ kind: "browser" }}
        onSubmit={getJestMockFunction()}
        submitButtonText="Create"
        disableAutofocus={true}
      />,
    );

    expect(
      await screen.findByRole("textbox", { name: "Origin" }),
    ).toBeVisible();
    expect(screen.getByRole("status")).toHaveTextContent("Step 1 of 3");
  });

  test("does not add navigation to a form without steps", async () => {
    render(
      <BasicForm
        id="single-page-form"
        fields={[{ ...FIELDS[0], stepId: undefined }]}
        onSubmit={getJestMockFunction()}
        submitButtonText="Save"
      />,
    );
    await screen.findByRole("textbox", { name: "Name" });
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    expect(screen.queryByTestId("form-compact-steps")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Back" }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeVisible();
  });

  test("renders a single responsive stepper (compact horizontal pills + progress bar below lg, vertical sidebar at lg+) with unique DOM step labels and aria-current", async () => {
    const { user, handleSubmit, container }: RenderWizardResult =
      renderWizard();
    await screen.findByRole("textbox", { name: "Name" });

    const compact: HTMLElement = screen.getByTestId("form-compact-steps");
    expect(compact).toHaveClass("lg:hidden");

    const progressTrack: HTMLElement = screen.getByTestId(
      "form-compact-steps-progress",
    );
    expect((progressTrack.firstElementChild as HTMLElement).style.width).toBe(
      "50%",
    );

    // Only one [aria-current="step"] and one exact label per step (active or inactive) exist in the DOM.
    expect(container.querySelectorAll('[aria-current="step"]')).toHaveLength(1);
    expect(screen.getAllByText("Details", { exact: true })).toHaveLength(1);
    expect(screen.getAllByText("Confirmation", { exact: true })).toHaveLength(
      1,
    );

    // On Step 1: Details is active (aria-current="step"), Confirmation is not a button.
    const activePill: HTMLElement = screen.getByTestId("form-step-details");
    expect(activePill.tagName).toBe("SPAN");
    expect(activePill).toHaveAttribute("aria-current", "step");

    const unreachedPill: HTMLElement = screen.getByTestId(
      "form-step-confirmation",
    );
    expect(unreachedPill.tagName).toBe("SPAN");

    // Advance to Step 2.
    await enterName();
    await goNext(user);
    await screen.findByRole("textbox", { name: "Confirmation Text" });

    expect(container.querySelectorAll('[aria-current="step"]')).toHaveLength(1);
    expect(screen.getAllByText("Details")).toHaveLength(1);

    expect(
      (
        screen.getByTestId("form-compact-steps-progress")
          .firstElementChild as HTMLElement
      ).style.width,
    ).toBe("100%");

    // Completed Step 1 is now a touch-friendly <button type="button"> step.
    const completedPill: HTMLElement = screen.getByTestId("form-step-details");
    expect(completedPill.tagName).toBe("BUTTON");
    expect(completedPill).toHaveAttribute("type", "button");
    expect(completedPill).toHaveClass("[@media(pointer:coarse)]:min-h-11");
    expect(completedPill.querySelector("svg")).not.toBeNull();
    expect(
      screen.queryByRole("button", { name: "Back" }),
    ).not.toBeInTheDocument();

    // Tapping the completed step returns to Step 1 and preserves edits.
    await user.click(completedPill);
    await expectInputValue("Name", "Production");
    expect(handleSubmit).not.toHaveBeenCalled();
  });

  test("stepper lets users jump to any step by label when allowAnyStepNavigation is enabled", async () => {
    const user: UserEvent = userEvent.setup({ delay: null });

    const { container } = render(
      <BasicForm
        id="compact-any-step"
        fields={FIELDS}
        steps={STEPS}
        initialValues={{ name: "Production", kind: "server" }}
        allowAnyStepNavigation={true}
        onSubmit={getJestMockFunction()}
        submitButtonText="Save"
        disableAutofocus={true}
      />,
    );

    await screen.findByRole("textbox", { name: "Name" });

    expect(container.querySelectorAll('[aria-current="step"]')).toHaveLength(1);
    const futurePill: HTMLElement = screen.getByTestId(
      "form-step-confirmation",
    );
    expect(futurePill.tagName).toBe("BUTTON");
    expect(futurePill).toHaveAttribute("type", "button");

    // Clicking by visible step text resolves unambiguously to the single step.
    await user.click(screen.getByText("Confirmation"));
    expect(
      await screen.findByRole("textbox", { name: "Confirmation Text" }),
    ).toBeVisible();
  });

  test("keeps the step sidebar non-shrinking on desktop while constraining width below lg", async () => {
    renderWizard();
    await screen.findByRole("textbox", { name: "Name" });

    const nav: HTMLElement = screen.getByRole("navigation", {
      name: "Progress",
    });
    const stepsWrapper: HTMLElement | null = nav.parentElement;
    const sidebarColumn: HTMLElement | null =
      stepsWrapper?.parentElement ?? null;

    expect(nav).toHaveClass("max-lg:min-w-0", "max-lg:max-w-full");
    expect(nav).not.toHaveClass("min-w-0");

    expect(stepsWrapper).toHaveClass("max-lg:min-w-0", "max-lg:max-w-full");
    expect(stepsWrapper).not.toHaveClass("min-w-0");

    expect(sidebarColumn).toHaveClass(
      "flex-none",
      "max-lg:min-w-0",
      "max-lg:max-w-full",
    );
    expect(sidebarColumn).not.toHaveClass("min-w-0");
    expect(sidebarColumn?.style.flex).toBe("");
  });
});
