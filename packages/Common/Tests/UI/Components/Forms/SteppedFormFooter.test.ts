import { ButtonStyleType } from "../../../../UI/Components/Button/Button";
import {
  BACK_BUTTON_STYLE,
  BACK_BUTTON_TEXT,
  FORM_BACK_BUTTON_TEST_ID,
  FORM_NEXT_BUTTON_TEST_ID,
  MODAL_BACK_BUTTON_TEST_ID,
  MODAL_NEXT_BUTTON_TEST_ID,
  NEXT_BUTTON_STYLE,
  NEXT_BUTTON_TEXT,
  SteppedFormFooter,
  SteppedModalFooter,
  getSteppedFormFooter,
  getSteppedModalFooter,
} from "../../../../UI/Components/Forms/Utils/SteppedFormFooter";
import getJestMockFunction, { MockFunction } from "../../../MockType";
import { describe, expect, test } from "@jest/globals";

/*
 * Stepped form footer rules:
 * - On a create wizard: a plain Next on every step except the last, a plain
 *   Back on steps 2+, and the form's action - its one primary button - on the
 *   last step only.
 * - On an edit form (isEditingExistingRecord: true): Save Changes is offered
 *   on every step alongside plain Next (before the last step) and plain Back
 *   (on steps 2+).
 * - A form without steps shows its action alone.
 */

describe("getSteppedFormFooter", () => {
  test("a form without steps: the action, no Next, no Back", () => {
    expect(
      getSteppedFormFooter({ hasSteps: false, isOnLastStep: false }),
    ).toEqual({
      showActionButton: true,
      showNextButton: false,
      showBackButton: false,
    });

    expect(
      getSteppedFormFooter({ hasSteps: false, isOnLastStep: true }),
    ).toEqual({
      showActionButton: true,
      showNextButton: false,
      showBackButton: false,
    });
  });

  test("a create step that is not the last: Next only, never the action", () => {
    expect(
      getSteppedFormFooter({
        hasSteps: true,
        isOnLastStep: false,
        isOnFirstStep: true,
      }),
    ).toEqual({
      showActionButton: false,
      showNextButton: true,
      showBackButton: false,
    });

    expect(
      getSteppedFormFooter({
        hasSteps: true,
        isOnLastStep: false,
        isOnFirstStep: false,
      }),
    ).toEqual({
      showActionButton: false,
      showNextButton: true,
      showBackButton: true,
    });
  });

  test("the last step of a create wizard: the action and Back (when not first step)", () => {
    expect(
      getSteppedFormFooter({
        hasSteps: true,
        isOnLastStep: true,
        isOnFirstStep: false,
      }),
    ).toEqual({
      showActionButton: true,
      showNextButton: false,
      showBackButton: true,
    });

    expect(
      getSteppedFormFooter({
        hasSteps: true,
        isOnLastStep: true,
        isOnFirstStep: true,
      }),
    ).toEqual({
      showActionButton: true,
      showNextButton: false,
      showBackButton: false,
    });
  });

  test("editing an existing record exposes Save Changes on every step while keeping Next and Back", () => {
    // Step 1 of edit: Next + Save Changes, no Back.
    expect(
      getSteppedFormFooter({
        hasSteps: true,
        isOnFirstStep: true,
        isOnLastStep: false,
        isEditingExistingRecord: true,
      }),
    ).toEqual({
      showActionButton: true,
      showNextButton: true,
      showBackButton: false,
    });

    // Middle step of edit: Back + Next + Save Changes.
    expect(
      getSteppedFormFooter({
        hasSteps: true,
        isOnFirstStep: false,
        isOnLastStep: false,
        isEditingExistingRecord: true,
      }),
    ).toEqual({
      showActionButton: true,
      showNextButton: true,
      showBackButton: true,
    });

    // Last step of edit: Back + Save Changes, no Next.
    expect(
      getSteppedFormFooter({
        hasSteps: true,
        isOnFirstStep: false,
        isOnLastStep: true,
        isEditingExistingRecord: true,
      }),
    ).toEqual({
      showActionButton: true,
      showNextButton: false,
      showBackButton: true,
    });
  });

  test("on a create form, never offers both action and Next, and never neither", () => {
    for (const hasSteps of [true, false]) {
      for (const isOnLastStep of [true, false]) {
        const footer: SteppedFormFooter = getSteppedFormFooter({
          hasSteps,
          isOnLastStep,
        });

        expect(footer.showActionButton).not.toBe(footer.showNextButton);
        expect(Object.keys(footer).sort()).toEqual([
          "showActionButton",
          "showBackButton",
          "showNextButton",
        ]);
      }
    }
  });

  test("Next and Back are drawn plain, never primary", () => {
    expect(NEXT_BUTTON_TEXT).toBe("Next");
    expect(NEXT_BUTTON_STYLE).toBe(ButtonStyleType.NORMAL);
    expect(NEXT_BUTTON_STYLE).not.toBe(ButtonStyleType.PRIMARY);
    expect(MODAL_NEXT_BUTTON_TEST_ID).toBe("modal-footer-next-button");
    expect(FORM_NEXT_BUTTON_TEST_ID).toBe("form-next-button");

    expect(BACK_BUTTON_TEXT).toBe("Back");
    expect(BACK_BUTTON_STYLE).toBe(ButtonStyleType.NORMAL);
    expect(BACK_BUTTON_STYLE).not.toBe(ButtonStyleType.PRIMARY);
    expect(MODAL_BACK_BUTTON_TEST_ID).toBe("modal-footer-back-button");
    expect(FORM_BACK_BUTTON_TEST_ID).toBe("form-back-button");
  });
});

describe("getSteppedModalFooter", () => {
  interface Handlers {
    onAction: MockFunction;
    onNext: MockFunction;
  }

  const handlers: () => Handlers = (): Handlers => {
    return { onAction: getJestMockFunction(), onNext: getJestMockFunction() };
  };

  test("a step that is not the last: no submit button, a plain Next that walks on", () => {
    const { onAction, onNext }: Handlers = handlers();

    const footer: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: true,
      isOnLastStep: false,
      onAction,
      onNext,
    });

    expect(footer.onSubmit).toBeUndefined();
    expect(footer.secondaryButton).toEqual(
      expect.objectContaining({
        title: NEXT_BUTTON_TEXT,
        dataTestId: MODAL_NEXT_BUTTON_TEST_ID,
      }),
    );

    footer.secondaryButton!.onClick();

    expect(onNext).toHaveBeenCalledTimes(1);
    expect(onAction).not.toHaveBeenCalled();
  });

  test("the last step: the action as the submit button, and no Next", () => {
    const { onAction, onNext }: Handlers = handlers();

    const footer: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: true,
      isOnLastStep: true,
      onAction,
      onNext,
    });

    expect(footer.secondaryButton).toBeUndefined();
    expect(footer.onSubmit).toBe(onAction);

    footer.onSubmit!();

    expect(onAction).toHaveBeenCalledTimes(1);
    expect(onNext).not.toHaveBeenCalled();
  });

  test("a form without steps: the action, and no Next", () => {
    const { onAction, onNext }: Handlers = handlers();

    const footer: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: false,
      isOnLastStep: false,
      onAction,
      onNext,
    });

    expect(footer.onSubmit).toBe(onAction);
    expect(footer.secondaryButton).toBeUndefined();
  });

  test("a step with no way on yet draws no Next, and still no action", () => {
    const footer: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: true,
      isOnLastStep: false,
      onAction: getJestMockFunction(),
      onNext: undefined,
    });

    expect(footer.onSubmit).toBeUndefined();
    expect(footer.secondaryButton).toBeUndefined();
  });

  test("a last step with nothing to do it with yet draws no action", () => {
    const footer: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: true,
      isOnLastStep: true,
      onAction: undefined,
      onNext: getJestMockFunction(),
    });

    expect(footer.onSubmit).toBeUndefined();
    expect(footer.secondaryButton).toBeUndefined();
  });

  test("a step that names its way on keeps the name, and is a Next all the same", () => {
    const { onAction, onNext }: Handlers = handlers();

    const footer: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: true,
      isOnLastStep: false,
      onAction,
      onNext,
      nextButtonText: "Use this template",
      nextButtonDataTestId: "use-template",
    });

    expect(footer.onSubmit).toBeUndefined();
    expect(footer.secondaryButton?.title).toBe("Use this template");
    expect(footer.secondaryButton?.dataTestId).toBe("use-template");

    footer.secondaryButton!.onClick();
    expect(onNext).toHaveBeenCalledTimes(1);
  });

  test("a Next that waits for something is drawn disabled, and still plain", () => {
    const footer: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: true,
      isOnLastStep: false,
      onAction: undefined,
      onNext: getJestMockFunction(),
      nextButtonText: "Validate and preview",
      isNextButtonDisabled: true,
    });

    expect(footer.onSubmit).toBeUndefined();
    expect(footer.secondaryButton?.title).toBe("Validate and preview");
    expect(footer.secondaryButton?.disabled).toBe(true);

    expect(
      getSteppedModalFooter({
        hasSteps: true,
        isOnLastStep: false,
        onAction: undefined,
        onNext: getJestMockFunction(),
      }).secondaryButton?.disabled,
    ).toBeUndefined();
  });

  test("Next calls whatever walks on at the time it is pressed", () => {
    const first: MockFunction = getJestMockFunction();

    const footer: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: true,
      isOnLastStep: false,
      onAction: getJestMockFunction(),
      onNext: first,
    });

    footer.secondaryButton!.onClick();
    footer.secondaryButton!.onClick();

    expect(first).toHaveBeenCalledTimes(2);
  });

  test("offers a plain Back button on steps 2+ when onBack is given", () => {
    const onBack: MockFunction = getJestMockFunction();
    const onNext: MockFunction = getJestMockFunction();
    const onAction: MockFunction = getJestMockFunction();

    const firstStep: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: true,
      isOnFirstStep: true,
      isOnLastStep: false,
      onAction,
      onNext,
      onBack,
    });

    expect(firstStep.backButton).toBeUndefined();

    const secondStep: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: true,
      isOnFirstStep: false,
      isOnLastStep: false,
      onAction,
      onNext,
      onBack,
    });

    expect(secondStep.backButton).toEqual(
      expect.objectContaining({
        title: BACK_BUTTON_TEXT,
        dataTestId: MODAL_BACK_BUTTON_TEST_ID,
      }),
    );
    secondStep.backButton!.onClick();
    expect(onBack).toHaveBeenCalledTimes(1);
    expect(onNext).not.toHaveBeenCalled();
    expect(onAction).not.toHaveBeenCalled();
  });

  test("editing an existing record exposes onSubmit on every step alongside Next and Back", () => {
    const onAction: MockFunction = getJestMockFunction();
    const onNext: MockFunction = getJestMockFunction();
    const onBack: MockFunction = getJestMockFunction();

    const step1: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: true,
      isOnFirstStep: true,
      isOnLastStep: false,
      isEditingExistingRecord: true,
      onAction,
      onNext,
      onBack,
    });

    expect(step1.onSubmit).toBe(onAction);
    expect(step1.secondaryButton?.title).toBe(NEXT_BUTTON_TEXT);
    expect(step1.backButton).toBeUndefined();

    const step2: SteppedModalFooter = getSteppedModalFooter({
      hasSteps: true,
      isOnFirstStep: false,
      isOnLastStep: false,
      isEditingExistingRecord: true,
      onAction,
      onNext,
      onBack,
    });

    expect(step2.onSubmit).toBe(onAction);
    expect(step2.secondaryButton?.title).toBe(NEXT_BUTTON_TEXT);
    expect(step2.backButton?.title).toBe(BACK_BUTTON_TEXT);
  });
});
