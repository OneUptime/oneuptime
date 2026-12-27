import { ButtonStyleType } from "../Button/Button";
import DetailListSkeleton from "../Skeleton/DetailListSkeleton";
import ButtonType from "../Button/ButtonTypes";
import BasicForm, {
  BaseComponentProps as BasicFormComponentProps,
  BasicFormHandle,
} from "../Forms/BasicForm";
import FormAnalyticsName from "../Forms/Utils/FormAnalyticsName";
import {
  SteppedModalFooter,
  getSteppedModalFooter,
} from "../Forms/Utils/SteppedFormFooter";
import { getFormModalWidth } from "../Forms/Utils/FormModalWidth";
import {
  OpenFormSections,
  OpenFormSectionsContext,
  useOpenFormSections,
} from "../Forms/Utils/OpenFormSections";
import Modal, { ModalWidth } from "../Modal/Modal";
import GenericObject from "../../../Types/GenericObject";
import React, { ReactElement, useEffect, useRef, useState } from "react";

export interface ComponentProps<T extends GenericObject> {
  title: string;
  // The title is in the reader's words already, drawn as given (Modal's own prop).
  isTitleTranslated?: boolean | undefined;
  /*
   * Identifies this form in the "FORM SUBMIT" analytics event. Falls back to
   * formProps.name and then to the modal title, so every modal reports a
   * distinguishable conversion without each caller having to name it.
   */
  name?: string | undefined;
  isLoading?: boolean | undefined;
  error?: string | undefined;
  // What the dialog was doing, said first for an error nobody explained (Modal).
  errorWhatFailed?: string | undefined;
  onClose?: undefined | (() => void);
  submitButtonText?: undefined | string;
  onSubmit?: undefined | ((data: T) => void);
  submitButtonStyleType?: undefined | ButtonStyleType;
  formProps: BasicFormComponentProps<T>;
  /*
   * A line under the title. An element for a sentence with a name in bold
   * (NamedSentence): the record the dialog is about, read apart from the
   * question.
   */
  description?: string | ReactElement | undefined;
  modalWidth?: ModalWidth | undefined;
  /*
   * Drawn under the description, above the fields: which records the form
   * is about - the row a ⋯ action was taken on, or the rows selected for a
   * bulk one (DeleteItemNames).
   */
  beforeFormElement?: ReactElement | undefined;
  /*
   * Set while the dialog's action runs, for a dialog that stays open until
   * it is done (a row's Acknowledge, Change Severity, Add Owner): the form
   * stays as it was filled in and the button turns busy, so it is seen to
   * work and is pressed once. isLoading is for a dialog still reading what
   * it shows: its fields wait for it.
   */
  isSubmitting?: boolean | undefined;
  // The way out waits while that action runs: closing would not stop it (Modal).
  isCloseDisabled?: boolean | undefined;
  /*
   * Override whether dirty dialogs ask before discarding edits (Modal).
   * Defaults to true.
   */
  confirmCloseWhenDirty?: boolean | undefined;
  /*
   * The form, for a dialog that changes what it holds once its action has
   * run: Execute On-Call Policy keeps only the policies that could not be
   * started picked, so trying again starts only those. ModelFormModal takes
   * one too.
   */
  formRef?: React.MutableRefObject<BasicFormHandle | null> | undefined;
}

const BasicFormModal: <T extends GenericObject>(
  props: ComponentProps<T>,
) => ReactElement = <T extends GenericObject>(
  props: ComponentProps<T>,
): ReactElement => {
  const [isLoading, setIsLoading] = useState<boolean>(Boolean(props.isLoading));
  const [isFormDirty, setIsFormDirty] = useState<boolean>(false);
  const ownFormRef: React.MutableRefObject<BasicFormHandle | null> =
    useRef<BasicFormHandle | null>(null);
  const formRef: React.MutableRefObject<BasicFormHandle | null> =
    props.formRef || ownFormRef;

  /*
   * A stepped form walks with a plain Next and offers the dialog's action
   * ("Change State", "Add Subscribers") on its last step only, as its one
   * primary button (Forms/Utils/SteppedFormFooter.ts). Like ModelFormModal,
   * a stepped dialog is also widened to fit the step list beside the
   * fields.
   */
  const hasSteps: boolean = Boolean(
    props.formProps.steps && props.formProps.steps.length > 0,
  );

  // Starts on Next: the form reports where it is once its first step opens.
  const [isOnLastFormStep, setIsOnLastFormStep] = useState<boolean>(!hasSteps);

  /*
   * Without a submitButtonText the dialog's own default ("Save") is the
   * action: Modal draws it when handed none.
   */
  const footer: SteppedModalFooter = getSteppedModalFooter({
    hasSteps: hasSteps,
    isOnLastStep: isOnLastFormStep,
    onAction: () => {
      formRef.current?.submitAllSteps();
    },
    onNext: () => {
      formRef.current?.goToNextStep();
    },
  });

  useEffect(() => {
    setIsLoading(Boolean(props.isLoading));
  }, [props.isLoading]);

  // Which folded sections are open: an editor in one widens the dialog.
  const openFormSections: OpenFormSections = useOpenFormSections();

  return (
    <Modal
      {...props}
      submitButtonText={props.submitButtonText}
      /*
       * A form with a Markdown editor opens wide, its toolbar on one line -
       * or grows wide when a folded section with one is opened.
       */
      modalWidth={getFormModalWidth({
        fields: props.formProps.fields,
        width: props.modalWidth ?? (hasSteps ? ModalWidth.Medium : undefined),
        openSectionIds: openFormSections.openSectionIds,
      })}
      submitButtonType={ButtonType.Submit}
      isLoading={isLoading || Boolean(props.isSubmitting)}
      isDirty={isFormDirty}
      confirmCloseWhenDirty={props.confirmCloseWhenDirty}
      onSubmit={footer.onSubmit}
      secondaryButton={footer.secondaryButton}
    >
      <OpenFormSectionsContext.Provider
        value={openFormSections.reportSectionOpen}
      >
        {isLoading && <DetailListSkeleton fields={3} columns={1} />}

        {/*
         * props.error is drawn once, by the Modal (it is among the props
         * handed to it above): a red alert at the top of the body. It used
         * to be drawn a second time here, as grey text under the alert.
         */}

        {!isLoading && props.beforeFormElement ? (
          <div className="mb-4" data-testid="form-modal-before-form">
            {props.beforeFormElement}
          </div>
        ) : (
          <></>
        )}

        {!isLoading && (
          <BasicForm
            {...props.formProps}
            name={FormAnalyticsName.resolve(
              props.name,
              props.formProps.name,
              props.title,
            )}
            hideSubmitButton={true}
            onIsLastFormStep={(isLastFormStep: boolean) => {
              setIsOnLastFormStep(isLastFormStep);
              props.formProps.onIsLastFormStep?.(isLastFormStep);
            }}
            onDirtyChange={(isDirty: boolean) => {
              setIsFormDirty(isDirty);
              props.formProps.onDirtyChange?.(isDirty);
            }}
            ref={formRef}
            onLoadingChange={(isFormLoading: boolean) => {
              setIsLoading(isFormLoading);
            }}
            onSubmit={(data: T) => {
              props.onSubmit?.(data);
            }}
          />
        )}
      </OpenFormSectionsContext.Provider>
    </Modal>
  );
};

export default BasicFormModal;
