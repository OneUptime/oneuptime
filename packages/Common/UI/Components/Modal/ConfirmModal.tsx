import readAsWritten from "../IsolatedText/ReadAsWritten";
import useTranslator from "../../Utils/UseTranslator";
import { Translator } from "../../Utils/TranslateTemplate";
import { ButtonStyleType } from "../Button/Button";
import ErrorExplanation, {
  isUnexplainedErrorMessage,
} from "../ErrorMessage/ErrorExplanation";
import Modal, { ModalSecondaryButton } from "./Modal";
import useTranslateValue from "../../Utils/Translation";
import { sayRefusalWithValues } from "../../Utils/ErrorInSentence";
import React, { FunctionComponent, ReactElement, useId } from "react";

export interface ComponentProps {
  title: string;
  // The title is in the reader's words already, drawn as given (Modal's own prop).
  isTitleTranslated?: boolean | undefined;
  description: string | ReactElement;
  /*
   * Gives the dialog a way out: the footer's Cancel button, the header's X and
   * the Escape key. Without it the dialog is a notice - its one button is the
   * only way out - and that button is drawn plain unless submitButtonType says
   * otherwise.
   */
  onClose?: undefined | (() => void);
  submitButtonText?: undefined | string;
  onSubmit: () => void;
  /*
   * Defaults to PRIMARY when there is a Cancel (the submit is the action the
   * dialog asks about) and to NORMAL when there is not (the submit only
   * acknowledges). Pass DANGER for an action that destroys something.
   */
  submitButtonType?: undefined | ButtonStyleType;
  closeButtonType?: undefined | ButtonStyleType;
  closeButtonText?: undefined | string;
  isLoading?: boolean;
  error?: string | undefined;
  /*
   * What the dialog was doing, said first for an error nobody explained:
   * the error's (Modal, which names the dialog by its title without it),
   * or the description's, when the description is the error - an Error
   * dialog's.
   */
  errorWhatFailed?: string | undefined;
  /*
   * The title says what failed already - "Could not start runbook" - so an
   * error nobody explained in the description says why and what to do next
   * under it, and not what failed a second time (#7680).
   */
  titleSaysWhatFailed?: boolean | undefined;
  disableSubmitButton?: boolean | undefined;
  // Rendered under the description - for confirmations that also ask something.
  children?: ReactElement | undefined;
  /*
   * A plain button between Cancel and the submit button: another way to the
   * same end, gentler than the one the dialog asks about - "Archive instead"
   * beside Delete. Never primary.
   */
  secondaryButton?: ModalSecondaryButton | undefined;
  // The focus starts on the dialog, not its button (Modal's own prop).
  isInitialFocusOnDialog?: boolean | undefined;
  /*
   * The focus starts on Cancel though the submit is not destructive
   * (Modal's own prop): the leave question, whose Save Changes saves what
   * others see.
   */
  isInitialFocusOnCloseButton?: boolean | undefined;
  /*
   * At the footer's start, apart from Cancel and the submit button: the
   * leave question's Discard Changes, beside its Keep Editing and Save
   * Changes (Modal's own prop). Never a filled button: the submit is the
   * dialog's one.
   */
  leftFooterElement?: ReactElement | undefined;
  // Cancel, the X, Escape and a press outside wait (Modal's own prop).
  isCloseDisabled?: boolean | undefined;
  // Wrapper attributes inside Modal's portal (Modal's own props).
  portalWrapperTestId?: string | undefined;
  portalWrapperClassName?: string | undefined;
}

/*
 * The style a ConfirmModal's submit button gets when the caller does not say.
 *
 * A dialog has one primary button, and it is the thing the dialog exists to
 * do. With a Cancel beside it, the submit is that thing ("Run this step",
 * "Archive") and is PRIMARY. Without one, the dialog is a notice ("Code sent",
 * "Something went wrong") and its single button only closes it, which is no
 * more an action than Cancel is - so it is drawn the way Cancel and Close are.
 */
export const getDefaultConfirmSubmitButtonType: (
  hasCancel: boolean,
) => ButtonStyleType = (hasCancel: boolean): ButtonStyleType => {
  return hasCancel ? ButtonStyleType.PRIMARY : ButtonStyleType.NORMAL;
};

const ConfirmModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateValue } = useTranslateValue();
  const translator: Translator = useTranslator();
  /*
   * The dialog's sentence describes it (aria-describedby): a screen reader
   * reads "Leave without saving?" together with what is lost, not only the
   * title and the button the focus starts on.
   */
  const descriptionId: string = useId();
  /*
   * The Error dialogs a failed row action or a failed delete opens hand
   * their message here: one nobody explained says what to do next, with
   * its reference (ErrorExplanation, #6836).
   */
  /*
   * A refusal with values in it - a monitor's type beside a template's - in
   * the reader's language around its values (#7711): looked up whole, it is
   * no key once its values are in, and read English in every Error dialog.
   */
  const refusal: string | null = sayRefusalWithValues(
    props.description,
    translator,
  );
  /*
   * An Error dialog's failure says what failed first, as the page words it
   * (errorWhatFailed): its title - "Error", "Test Failed" - names no
   * action, so it is never named by it (#7680).
   */
  const translatedDescription: string | ReactElement | undefined =
    isUnexplainedErrorMessage(props.description) ? (
      <ErrorExplanation
        message={props.description as string}
        whatFailed={props.errorWhatFailed}
        hideWhatFailed={props.titleSaysWhatFailed}
      />
    ) : refusal !== null ? (
      refusal
    ) : (
      translateValue(props.description)
    );

  /*
   * Compared with undefined, not by truthiness: ButtonStyleType.PRIMARY is the
   * enum's first member, 0, so `props.submitButtonType ? ... : default` read an
   * explicit PRIMARY as "not given".
   */
  const submitButtonType: ButtonStyleType =
    props.submitButtonType !== undefined
      ? props.submitButtonType
      : getDefaultConfirmSubmitButtonType(Boolean(props.onClose));

  return (
    <Modal
      title={props.title}
      isTitleTranslated={props.isTitleTranslated}
      isLoading={props.isLoading}
      onSubmit={props.onSubmit}
      onClose={props.onClose ? props.onClose : undefined}
      submitButtonText={
        props.submitButtonText ? props.submitButtonText : "Confirm"
      }
      closeButtonText={props.closeButtonText ? props.closeButtonText : "Cancel"}
      closeButtonStyleType={props.closeButtonType ?? ButtonStyleType.NORMAL}
      disableSubmitButton={
        props.disableSubmitButton ? props.disableSubmitButton : false
      }
      submitButtonStyleType={submitButtonType}
      error={props.error}
      errorWhatFailed={props.errorWhatFailed}
      secondaryButton={props.secondaryButton}
      isInitialFocusOnDialog={props.isInitialFocusOnDialog}
      isInitialFocusOnCloseButton={props.isInitialFocusOnCloseButton}
      leftFooterElement={props.leftFooterElement}
      isCloseDisabled={props.isCloseDisabled}
      describedById={descriptionId}
      portalWrapperTestId={props.portalWrapperTestId}
      portalWrapperClassName={props.portalWrapperClassName}
    >
      {/*
       * The modal body is already the scroll container. A second one here gave
       * a long confirmation two nested scrollbars, and the inner one clipped
       * the text well short of the space the modal had spare.
       */}
      <div>
        <div
          id={descriptionId}
          data-testid="confirm-modal-description"
          className="whitespace-pre-wrap break-words text-sm leading-6 text-gray-600"
        >
          {readAsWritten(translatedDescription, translator.language)}
        </div>
        {props.children ? <div className="mt-4">{props.children}</div> : <></>}
      </div>
    </Modal>
  );
};

export default ConfirmModal;
