import Button, { ButtonStyleType } from "../Button/Button";
import ButtonType from "../Button/ButtonTypes";
import Icon from "../Icon/Icon";
import IconProp from "../../../Types/Icon/IconProp";
import type { ModalSecondaryButton } from "./Modal";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
} from "react";

export interface ComponentProps {
  onClose?: undefined | (() => void) | undefined;
  submitButtonText?: undefined | string;
  onSubmit?: (() => void) | undefined;
  submitButtonStyleType?: undefined | ButtonStyleType;
  closeButtonStyleType?: undefined | ButtonStyleType;
  submitButtonType?: undefined | ButtonType;
  isLoading?: undefined | boolean;
  disableSubmitButton?: undefined | boolean;
  closeButtonText?: undefined | string;
  leftFooterElement?: ReactElement | undefined;
  hasContentHiddenBelow?: boolean | undefined;
  backButton?: ModalSecondaryButton | undefined;
  secondaryButton?: ModalSecondaryButton | undefined;
  // The close button is locked while what the dialog started runs (Modal's isCloseDisabled).
  isCloseDisabled?: boolean | undefined;
  // Inline unsaved-changes discard confirmation bar.
  showDiscardConfirm?: boolean | undefined;
  onKeepEditing?: (() => void) | undefined;
  onConfirmDiscard?: (() => void) | undefined;
  discardConfirmMessage?: string | undefined;
  keepEditingButtonText?: string | undefined;
  discardButtonText?: string | undefined;
}

/*
 * The footer lays its buttons out, not the buttons: a column as wide as the
 * dialog on a phone, a row with an 8px gap from sm up. A Button has no width
 * or margin of its own (BOXED_BUTTON_CLASS_NAME, #9128); a locked one with a
 * reason takes the phone's width onto the wrapper it sits in.
 */
export const MODAL_FOOTER_BUTTON_CLASS_NAME: string = "max-sm:w-full";

const ModalFooter: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const discardBarRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!props.showDiscardConfirm || !discardBarRef.current) {
      return;
    }

    const keepEditingButton: HTMLButtonElement | null =
      discardBarRef.current.querySelector<HTMLButtonElement>(
        '[data-testid="modal-discard-keep-editing-button"]',
      );

    keepEditingButton?.focus({ preventScroll: true });
  }, [props.showDiscardConfirm]);

  if (props.showDiscardConfirm) {
    return (
      <div
        ref={discardBarRef}
        role="alert"
        aria-live="assertive"
        data-testid="modal-discard-confirm-bar"
        className={`relative z-10 flex shrink-0 flex-col gap-3 rounded-b-2xl border-t border-amber-200 bg-amber-50 px-5 pb-[max(0.75rem,env(safe-area-inset-bottom))] pt-3 transition-shadow duration-200 sm:flex-row sm:items-center sm:justify-between sm:rounded-b-xl sm:px-6 sm:pb-3 ${
          props.hasContentHiddenBelow
            ? "shadow-[0_-6px_10px_-10px_var(--ou-modal-scroll-shadow,rgb(15_23_42_/_0.35))]"
            : ""
        }`}
      >
        <div className="flex items-center gap-2 text-sm font-medium text-amber-900">
          <Icon
            icon={IconProp.Alert}
            className="h-4 w-4 shrink-0 text-amber-600"
          />
          <span>
            {props.discardConfirmMessage || "Discard unsaved changes?"}
          </span>
        </div>
        <div className="flex w-full flex-col gap-2 sm:w-auto sm:flex-row sm:items-center">
          <Button
            buttonStyle={ButtonStyleType.NORMAL}
            title={props.keepEditingButtonText || "Keep Editing"}
            isTitleTranslated={Boolean(props.keepEditingButtonText)}
            type={ButtonType.Button}
            onClick={() => {
              props.onKeepEditing?.();
            }}
            dataTestId="modal-discard-keep-editing-button"
            className={MODAL_FOOTER_BUTTON_CLASS_NAME}
          />
          <Button
            buttonStyle={ButtonStyleType.DANGER}
            title={props.discardButtonText || "Discard"}
            isTitleTranslated={Boolean(props.discardButtonText)}
            type={ButtonType.Button}
            onClick={() => {
              props.onConfirmDiscard?.();
            }}
            dataTestId="modal-discard-confirm-button"
            className={MODAL_FOOTER_BUTTON_CLASS_NAME}
          />
        </div>
      </div>
    );
  }

  /*
   * A stepped form's footer on a step that is not the last has no submit
   * button - only its Next, the secondary button - so that counts too.
   */
  if (
    !props.onClose &&
    !props.onSubmit &&
    !props.leftFooterElement &&
    !props.backButton &&
    !props.secondaryButton
  ) {
    return <></>;
  }

  return (
    <div
      className={`relative z-10 flex shrink-0 flex-col gap-3 rounded-b-2xl border-t border-gray-100 bg-gray-50/70 px-5 pb-[max(0.75rem,env(safe-area-inset-bottom))] pt-3 transition-shadow duration-200 sm:flex-row sm:items-center sm:justify-between sm:rounded-b-xl sm:px-6 sm:pb-3 ${
        props.hasContentHiddenBelow
          ? "shadow-[0_-6px_10px_-10px_var(--ou-modal-scroll-shadow,rgb(15_23_42_/_0.35))]"
          : ""
      }`}
      data-testid="modal-footer"
    >
      {props.leftFooterElement ? (
        <div className="flex w-full flex-col gap-2 sm:w-auto sm:flex-row sm:flex-wrap sm:items-center [&>div]:w-full [&>div]:flex-col max-sm:[&_button]:w-full sm:[&>div]:w-auto sm:[&>div]:flex-row">
          {props.leftFooterElement}
        </div>
      ) : (
        <div className="max-sm:hidden sm:block" />
      )}
      <div className="flex w-full flex-col gap-2 sm:w-auto sm:flex-row sm:items-center">
        {props.onClose ? (
          <Button
            /*
             * `??`, not a truthiness test: ButtonStyleType.PRIMARY is the
             * enum's 0, which a truthiness test reads as "not given".
             */
            buttonStyle={props.closeButtonStyleType ?? ButtonStyleType.NORMAL}
            title={props.closeButtonText ? props.closeButtonText : "Cancel"}
            // Modal hands its buttons over in the reader's words already.
            isTitleTranslated={Boolean(props.closeButtonText)}
            data-dismiss="modal"
            onClick={() => {
              props.onClose?.();
            }}
            disabled={Boolean(props.isCloseDisabled)}
            dataTestId="modal-footer-close-button"
            className={MODAL_FOOTER_BUTTON_CLASS_NAME}
          />
        ) : (
          <></>
        )}

        {props.backButton ? (
          <Button
            // Plain, like Cancel and Next: Back moves to the previous step.
            buttonStyle={ButtonStyleType.NORMAL}
            title={props.backButton.title}
            isTitleTranslated={true}
            onClick={() => {
              props.backButton?.onClick();
            }}
            disabled={props.backButton.disabled || false}
            type={ButtonType.Button}
            dataTestId={
              props.backButton.dataTestId || "modal-footer-back-button"
            }
            className={MODAL_FOOTER_BUTTON_CLASS_NAME}
          />
        ) : (
          <></>
        )}

        {props.secondaryButton ? (
          <Button
            // Plain, like Cancel: the submit button stays the one action.
            buttonStyle={ButtonStyleType.NORMAL}
            title={props.secondaryButton.title}
            onClick={() => {
              props.secondaryButton?.onClick();
            }}
            disabled={props.secondaryButton.disabled || false}
            type={ButtonType.Button}
            dataTestId={
              props.secondaryButton.dataTestId ||
              "modal-footer-secondary-button"
            }
            /*
             * A Next that cannot be pressed yet (nothing chosen) is dimmed,
             * with the not-allowed cursor: Button's own disabled look.
             */
            className={MODAL_FOOTER_BUTTON_CLASS_NAME}
          />
        ) : (
          <></>
        )}

        {props.onSubmit ? (
          <Button
            buttonStyle={props.submitButtonStyleType ?? ButtonStyleType.PRIMARY}
            title={
              props.submitButtonText ? props.submitButtonText : "Save Changes"
            }
            isTitleTranslated={Boolean(props.submitButtonText)}
            onClick={() => {
              props.onSubmit?.();
            }}
            disabled={props.disableSubmitButton || false}
            isLoading={props.isLoading || false}
            type={
              props.submitButtonType
                ? props.submitButtonType
                : ButtonType.Button
            }
            dataTestId="modal-footer-submit-button"
            className={MODAL_FOOTER_BUTTON_CLASS_NAME}
          />
        ) : (
          <></>
        )}
      </div>
    </div>
  );
};

export default ModalFooter;
