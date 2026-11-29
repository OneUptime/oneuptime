import { ButtonStyleType } from "../../Button/Button";
import type { ModalSecondaryButton } from "../../Modal/Modal";

/*
 * A stepped form's footer:
 * - On a create wizard: a plain Next on every step except the last, a plain
 *   Back on steps 2+, and the form's action - its one primary button - on the
 *   last step only.
 * - On an edit form (FormType.Update, editing an existing record): every step
 *   is prefilled already, so Save Changes (the primary button) is offered on
 *   every step while keeping plain Next on steps before the last and plain
 *   Back on steps 2+ so users editing Step 1 can save right away without
 *   clicking through every remaining step.
 * - Next and Back commit nothing, so they are never primary: they are drawn
 *   plain, like Cancel, on every step they show on.
 * - The action checks every step, not only the one on screen
 *   (BasicFormHandle.submitAllSteps): a step with a problem is opened, with
 *   its error showing.
 * - Next never submits (BasicFormHandle.goToNextStep), and pressing Enter in
 *   a field on a step that is not the last walks on too.
 */

export const NEXT_BUTTON_TEXT: string = "Next";

/*
 * Next walks on and commits nothing, so it is never primary: it is drawn
 * plain, like Cancel, on every step it shows on.
 */
export const NEXT_BUTTON_STYLE: ButtonStyleType = ButtonStyleType.NORMAL;

export const BACK_BUTTON_TEXT: string = "Back";

/*
 * Back returns to the previous step without submitting or validating, so it
 * is drawn plain, like Cancel and Next.
 */
export const BACK_BUTTON_STYLE: ButtonStyleType = ButtonStyleType.NORMAL;

// Next in a dialog's footer (Modal's secondaryButton).
export const MODAL_NEXT_BUTTON_TEST_ID: string = "modal-footer-next-button";

// Back in a dialog's footer (Modal's backButton).
export const MODAL_BACK_BUTTON_TEST_ID: string = "modal-footer-back-button";

// Next under a form that draws its own buttons (a page's form).
export const FORM_NEXT_BUTTON_TEST_ID: string = "form-next-button";

// Back under a form that draws its own buttons (a page's form).
export const FORM_BACK_BUTTON_TEST_ID: string = "form-back-button";

/*
 * What a stepped form's footer offers on the step on screen.
 */
export interface SteppedFormFooter {
  /*
   * The form's action ("Declare Incident", "Save Changes"), its one primary
   * button: on the last step of a create wizard, on every step when editing
   * an existing record, and on any form without steps.
   */
  showActionButton: boolean;
  // A plain Next: on every step but the last.
  showNextButton: boolean;
  // A plain Back: on steps 2+.
  showBackButton: boolean;
}

export type GetSteppedFormFooterFunction = (data: {
  hasSteps: boolean;
  isOnLastStep: boolean;
  isOnFirstStep?: boolean | undefined;
  /*
   * Editing an existing record (FormType.Update): every step already holds
   * saved values, so Save Changes is offered on every step alongside Next.
   */
  isEditingExistingRecord?: boolean | undefined;
}) => SteppedFormFooter;

export const getSteppedFormFooter: GetSteppedFormFooterFunction = (data: {
  hasSteps: boolean;
  isOnLastStep: boolean;
  isOnFirstStep?: boolean | undefined;
  isEditingExistingRecord?: boolean | undefined;
}): SteppedFormFooter => {
  if (!data.hasSteps) {
    return {
      showActionButton: true,
      showNextButton: false,
      showBackButton: false,
    };
  }

  return {
    showActionButton:
      data.isOnLastStep || Boolean(data.isEditingExistingRecord),
    showNextButton: !data.isOnLastStep,
    showBackButton: data.isOnFirstStep === false,
  };
};

/*
 * The footer of a dialog (Modal) that hosts a stepped form, as the props the
 * dialog takes. Every dialog that draws the buttons of a stepped form -
 * ModelFormModal, BasicFormModal, and the few hosts that draw their own -
 * builds its footer here, so the rule holds in one place
 * (PrimaryActionLastStepGuard).
 */
export interface SteppedModalFooter {
  // Modal's onSubmit: undefined leaves the submit button out.
  onSubmit: (() => void) | undefined;
  // Modal's backButton: the plain Back on steps 2+, or nothing.
  backButton: ModalSecondaryButton | undefined;
  // Modal's secondaryButton: the plain Next, or nothing.
  secondaryButton: ModalSecondaryButton | undefined;
}

export type GetSteppedModalFooterFunction = (data: {
  hasSteps: boolean;
  isOnLastStep: boolean;
  isOnFirstStep?: boolean | undefined;
  isEditingExistingRecord?: boolean | undefined;
  /*
   * The form's action: BasicFormHandle's submitAllSteps, which checks every
   * step and opens the first one with a problem. Undefined while there is
   * nothing to do it with yet.
   */
  onAction: (() => void) | undefined;
  /*
   * Walks on from the step on screen: BasicFormHandle's goToNextStep, which
   * checks the step and never submits. Undefined while the step has no way
   * on yet (nothing picked to go on with).
   */
  onNext: (() => void) | undefined;
  /*
   * Returns to the previous step: BasicFormHandle's goToPreviousStep.
   */
  onBack?: (() => void) | undefined;
  /*
   * What Next says, when the step names its way on - "Use this template".
   * It is a Next all the same, and drawn as plainly.
   */
  nextButtonText?: string | undefined;
  nextButtonDataTestId?: string | undefined;
  // Next waits for something on the step (a file to read, say).
  isNextButtonDisabled?: boolean | undefined;
  backButtonText?: string | undefined;
  backButtonDataTestId?: string | undefined;
}) => SteppedModalFooter;

export const getSteppedModalFooter: GetSteppedModalFooterFunction = (data: {
  hasSteps: boolean;
  isOnLastStep: boolean;
  isOnFirstStep?: boolean | undefined;
  isEditingExistingRecord?: boolean | undefined;
  onAction: (() => void) | undefined;
  onNext: (() => void) | undefined;
  onBack?: (() => void) | undefined;
  nextButtonText?: string | undefined;
  nextButtonDataTestId?: string | undefined;
  isNextButtonDisabled?: boolean | undefined;
  backButtonText?: string | undefined;
  backButtonDataTestId?: string | undefined;
}): SteppedModalFooter => {
  const footer: SteppedFormFooter = getSteppedFormFooter({
    hasSteps: data.hasSteps,
    isOnLastStep: data.isOnLastStep,
    isOnFirstStep: data.isOnFirstStep,
    isEditingExistingRecord: data.isEditingExistingRecord,
  });

  const onNext: (() => void) | undefined = data.onNext;
  const onBack: (() => void) | undefined = data.onBack;

  return {
    onSubmit: footer.showActionButton ? data.onAction : undefined,
    backButton:
      footer.showBackButton && onBack
        ? {
            title: data.backButtonText || BACK_BUTTON_TEXT,
            dataTestId: data.backButtonDataTestId || MODAL_BACK_BUTTON_TEST_ID,
            onClick: () => {
              onBack();
            },
          }
        : undefined,
    secondaryButton:
      footer.showNextButton && onNext
        ? {
            title: data.nextButtonText || NEXT_BUTTON_TEXT,
            dataTestId: data.nextButtonDataTestId || MODAL_NEXT_BUTTON_TEST_ID,
            disabled: data.isNextButtonDisabled || undefined,
            onClick: () => {
              onNext();
            },
          }
        : undefined,
  };
};
