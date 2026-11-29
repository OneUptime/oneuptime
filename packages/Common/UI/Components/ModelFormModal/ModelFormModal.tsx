import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import { getLoadWhatFailed } from "../../Utils/DialogWhatFailed";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import { ButtonStyleType } from "../Button/Button";
import ButtonType from "../Button/ButtonTypes";
import { BasicFormHandle, FormProps } from "../Forms/BasicForm";
import ModelForm, {
  ComponentProps as ModelFormComponentProps,
  FormType,
  ModelFormOnBeforeCreate,
  ModelFormOnBeforeUpdate,
} from "../Forms/ModelForm";
import FormValues from "../Forms/Types/FormValues";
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
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ObjectID from "../../../Types/ObjectID";
import React, { MutableRefObject, ReactElement, useRef, useState } from "react";

export interface ComponentProps<TBaseModel extends BaseModel> {
  title: string;
  // The title is in the reader's words already, drawn as given (Modal's own prop).
  isTitleTranslated?: boolean | undefined;
  // A line under the title; an element can carry a link (Modal).
  description?: string | ReactElement | undefined;
  modelAPI?: typeof ModelAPI | undefined;
  name?: string | undefined;
  modelType: { new (): TBaseModel };
  initialValues?: FormValues<TBaseModel> | undefined;
  onClose?: undefined | (() => void);
  submitButtonText?: undefined | string;
  modalWidth?: ModalWidth | undefined;
  onSuccess?: undefined | ((data: TBaseModel) => void);
  submitButtonStyleType?: undefined | ButtonStyleType;
  formProps: ModelFormComponentProps<TBaseModel>;
  modelIdToEdit?: ObjectID | undefined;
  onBeforeCreate?: ModelFormOnBeforeCreate<TBaseModel> | undefined;
  onBeforeUpdate?: ModelFormOnBeforeUpdate<TBaseModel> | undefined;
  footer?: ReactElement | undefined;
  /*
   * Drawn under the description, above the fields, as wide as they are:
   * what the form is about - the search Save as Hunt saves - as
   * BasicFormModal's beforeFormElement draws the rows a form is about.
   */
  beforeFormElement?: ReactElement | undefined;
  formRef?: undefined | MutableRefObject<FormProps<FormValues<TBaseModel>>>;
  /*
   * Override whether dirty dialogs ask before discarding edits (Modal).
   * Defaults to true.
   */
  confirmCloseWhenDirty?: boolean | undefined;
}

const ModelFormModal: <TBaseModel extends BaseModel>(
  props: ComponentProps<TBaseModel>,
) => ReactElement = <TBaseModel extends BaseModel>(
  props: ComponentProps<TBaseModel>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isFormLoading, setIsFormLoading] = useState<boolean>(false);
  const [isFormDirty, setIsFormDirty] = useState<boolean>(false);

  const hasSteps: boolean = Boolean(
    props.formProps.steps && props.formProps.steps.length > 0,
  );

  /*
   * A stepped create form walks with a plain Next (and a plain Back on steps
   * 2+) and offers its action - Create, Declare Incident - on the last step
   * only, as its one primary button (Forms/Utils/SteppedFormFooter.ts).
   *
   * An edit form (FormType.Update) has every step prefilled already, so once
   * the record has loaded it exposes Save Changes on every step while keeping
   * plain Next and Back available to walk through remaining steps. The action
   * checks every step first and opens the first one with a problem.
   */
  const isEditFormWithSteps: boolean =
    hasSteps && props.formProps.formType === FormType.Update;

  // Starts on Next: the form reports where it is once its first step opens.
  const [isOnLastFormStep, setIsOnLastFormStep] = useState<boolean>(!hasSteps);
  const [isOnFirstFormStep, setIsOnFirstFormStep] = useState<boolean>(true);
  const [hasReportedFormStep, setHasReportedFormStep] =
    useState<boolean>(!hasSteps);

  /*
   * Made on every render and used when the caller passes no ref of its own.
   * Calling useRef only when props.formRef was missing made the number of
   * hooks depend on a prop, which React cannot survive changing.
   */
  const ownFormRef: MutableRefObject<FormProps<FormValues<TBaseModel>>> =
    useRef<FormProps<FormValues<TBaseModel>>>(null) as MutableRefObject<
      FormProps<FormValues<TBaseModel>>
    >;

  const formRef: MutableRefObject<FormProps<FormValues<TBaseModel>>> =
    props.formRef || ownFormRef;

  /*
   * Why the record the form edits could not be read (ModelForm's onError):
   * the form is put away, and the dialog says so - once, in its own alert,
   * where it was said twice, a second alert under the first with the same
   * words - starting with what failed when nobody explained it: "The
   * monitor could not be loaded." (#7680).
   */
  const [error, setError] = useState<string>("");
  const singularName: string =
    new props.modelType().singularName?.trim() || "Item";

  const footer: SteppedModalFooter = getSteppedModalFooter({
    hasSteps: hasSteps,
    isOnLastStep: isOnLastFormStep,
    isOnFirstStep: isOnFirstFormStep,
    isEditingExistingRecord:
      isEditFormWithSteps && hasReportedFormStep && !error,
    onAction: () => {
      (formRef.current as unknown as BasicFormHandle | null)?.submitAllSteps();
    },
    onNext: () => {
      (formRef.current as unknown as BasicFormHandle | null)?.goToNextStep();
    },
    onBack: () => {
      (
        formRef.current as unknown as BasicFormHandle | null
      )?.goToPreviousStep();
    },
  });

  // Which folded sections are open: an editor in one widens the dialog.
  const openFormSections: OpenFormSections = useOpenFormSections();

  let modalWidth: ModalWidth = props.modalWidth || ModalWidth.Normal;

  if (hasSteps) {
    modalWidth = props.modalWidth || ModalWidth.Medium;
  }

  /*
   * A form with a Markdown editor opens wide, its toolbar on one line - or
   * grows wide when a folded section with one is opened.
   */
  modalWidth =
    getFormModalWidth({
      fields: props.formProps.fields,
      width: modalWidth,
      openSectionIds: openFormSections.openSectionIds,
    }) ?? modalWidth;

  return (
    <Modal
      {...props}
      submitButtonText={props.submitButtonText || "Save"}
      modalWidth={modalWidth}
      submitButtonType={ButtonType.Submit}
      isLoading={isFormLoading}
      isDirty={isFormDirty}
      confirmCloseWhenDirty={props.confirmCloseWhenDirty}
      description={props.description}
      disableSubmitButton={isFormLoading}
      onSubmit={footer.onSubmit}
      backButton={footer.backButton}
      secondaryButton={footer.secondaryButton}
      error={error}
      errorWhatFailed={getLoadWhatFailed(translator, singularName)}
    >
      {!error ? (
        <OpenFormSectionsContext.Provider
          value={openFormSections.reportSectionOpen}
        >
          {props.beforeFormElement ? (
            <div className="mb-4" data-testid="form-modal-before-form">
              {props.beforeFormElement}
            </div>
          ) : (
            <></>
          )}
          <ModelForm<TBaseModel>
            {...props.formProps}
            name={FormAnalyticsName.resolve(
              props.name,
              props.formProps.name,
              props.title,
            )}
            modelAPI={props.modelAPI}
            modelType={props.modelType}
            onIsLastFormStep={(isLastFormStep: boolean) => {
              setHasReportedFormStep(true);
              setIsOnLastFormStep(isLastFormStep);
              props.formProps.onIsLastFormStep?.(isLastFormStep);
            }}
            onIsFirstFormStep={(isFirstFormStep: boolean) => {
              setIsOnFirstFormStep(isFirstFormStep);
              props.formProps.onIsFirstFormStep?.(isFirstFormStep);
            }}
            onDirtyChange={(isDirty: boolean) => {
              setIsFormDirty(isDirty);
              props.formProps.onDirtyChange?.(isDirty);
            }}
            allowAnyStepNavigation={isEditFormWithSteps}
            modelIdToEdit={props.modelIdToEdit}
            hideSubmitButton={true}
            formRef={formRef}
            onLoadingChange={(isFormLoading: boolean) => {
              setIsFormLoading(isFormLoading);
            }}
            initialValues={props.initialValues}
            onSuccess={(data: TBaseModel) => {
              if (props.onSuccess) {
                props.onSuccess(
                  BaseModel.fromJSONObject(data as TBaseModel, props.modelType),
                );
              }
            }}
            onError={(error: string) => {
              setError(error);
            }}
            onBeforeCreate={props.onBeforeCreate}
            onBeforeUpdate={props.onBeforeUpdate}
          />

          {props.footer}
        </OpenFormSectionsContext.Provider>
      ) : (
        <></>
      )}
    </Modal>
  );
};

export default ModelFormModal;
