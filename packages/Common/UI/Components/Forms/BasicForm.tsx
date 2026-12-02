import readAsWritten from "../IsolatedText/ReadAsWritten";
import API from "../../Utils/API/API";
import FormRefusals, { FormRefusalKind } from "../../Utils/FormRefusals";
import UiAnalytics from "../../Utils/Analytics";
import DropdownUtil from "../../Utils/Dropdown";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import useTranslateValue from "../../Utils/Translation";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import UnsavedChanges from "../../Utils/NewVersion/UnsavedChanges";
import {
  getSubmitShortcutAriaKeyShortcuts,
  getSubmitShortcutHint,
  isDestructiveButtonStyle,
  isSubmitShortcutEvent,
} from "../../Utils/SubmitShortcut";
import {
  bringFieldInErrorIntoView,
  focusInvalidControl,
} from "../../Utils/BringIntoView";
import Alert, { AlertType } from "../Alerts/Alert";
import Button, { ButtonStyleType } from "../Button/Button";
import ButtonTypes from "../Button/ButtonTypes";

import {
  DropdownOption,
  DropdownOptionGroup,
  DropdownValue,
} from "../Dropdown/Dropdown";
import { getDropdownChange } from "../Dropdown/DropdownChange";
import ErrorMessage from "../ErrorMessage/ErrorMessage";
import ErrorExplanation, {
  isUnexplainedErrorMessage,
} from "../ErrorMessage/ErrorExplanation";
import CollapsibleFormSection from "./CollapsibleFormSection";
import FormField from "./Fields/FormField";
import { loadFormFieldControls } from "./Fields/FormFieldControls";
import type FormSummary from "./FormSummary";
import Steps from "./Steps/Steps";
import Field, { FormFieldCollapsibleSection } from "./Types/Field";
import Fields from "./Types/Fields";
import FormFieldSchemaType from "./Types/FormFieldSchemaType";
import { FormStep, FormStepState } from "./Types/FormStep";
import FormValues from "./Types/FormValues";
import Validation from "./Validation";
import { isFormSectionConfigured } from "./Utils/AdvancedFormSection";
import { getFoldedFormFieldItems } from "./Utils/FoldedFormFields";
import FormAnalyticsName from "./Utils/FormAnalyticsName";
import {
  FORM_NEXT_BUTTON_TEST_ID,
  NEXT_BUTTON_STYLE,
  NEXT_BUTTON_TEXT,
  SteppedFormFooter,
  getSteppedFormFooter,
} from "./Utils/SteppedFormFooter";
import {
  getPeoplePickerValueKeys,
  PeoplePickerFormValue,
  PeoplePickerValue,
  toPeoplePickerFormValue,
  toPeoplePickerFormValues,
} from "../PeoplePicker/PeoplePickerTypes";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import { VoidFunction } from "../../../Types/FunctionTypes";
import GenericObject from "../../../Types/GenericObject";
import HashedString from "../../../Types/HashedString";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Typeof from "../../../Types/Typeof";
import { FormikErrors, FormikProps } from "formik";
import React, {
  ForwardRefExoticComponent,
  Fragment,
  MutableRefObject,
  ReactElement,
  Ref,
  forwardRef,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import useAsyncEffect from "use-async-effect";
import { LazyLibrary, useLazyLibrary } from "../../Utils/LazyLibrary";

/*
 * The summary step (FormSummary): every value the form holds, drawn as a
 * detail card. Only a form with a summary step draws it, and what it draws
 * with - Detail, and through it a table, the code view and the code
 * grammars - is a good part of what every page would otherwise download
 * before it could draw: the sign-in page's form among them (issue #5619).
 * So it is a file of its own, loaded as soon as a form with a summary step
 * is drawn - there by the time its last step is reached.
 */
const formSummary: LazyLibrary<typeof FormSummary> = new LazyLibrary<
  typeof FormSummary
>(async (): Promise<typeof FormSummary> => {
  return (await import("./FormSummary")).default;
});

export type FormProps<T> = FormikProps<T>;
export type FormErrors<T> = FormikErrors<T>;

type DefaultValidateFunctionType = (
  values: FormValues<JSONObject>,
) => JSONObject;

export const DefaultValidateFunction: DefaultValidateFunctionType = (
  _values: FormValues<JSONObject>,
): JSONObject => {
  return {};
};

export interface FormSummaryConfig {
  enabled: boolean;
  defaultStepName?: string | undefined;
}

/*
 * What a form's ref offers beyond Formik's shape. A dialog that owns the
 * buttons (hideSubmitButton) drives the form through it.
 */
export interface BasicFormHandle {
  setFieldTouched: (fieldName: string, value: boolean) => void;
  setFieldValue: (fieldName: string, value: JSONValue) => void;
  /*
   * What Enter in a field does: validates the current step, then moves on -
   * or, on the last step, submits as submitAllSteps does.
   */
  submitForm: () => void;
  /*
   * Validates the current step, then moves on. Never submits: on the last
   * step it does nothing. What Next calls, so a second click that lands
   * after the last step opened cannot submit.
   */
  goToNextStep: () => void;
  /*
   * The form's action: validates every step and submits. A field that fails
   * sends the user to the first step it is on, with its error showing. On a
   * form without steps it validates the form and submits.
   */
  submitAllSteps: () => void;
}

export interface BaseComponentProps<T> {
  submitButtonStyleType?: ButtonStyleType | undefined;
  initialValues?: FormValues<T> | undefined;
  values?: FormValues<T> | undefined;
  onValidate?: undefined | ((values: FormValues<T>) => JSONObject);
  onChange?:
    | undefined
    | ((
        values: FormValues<T>,
        setNewFormValues: (newValues: FormValues<T>) => void,
      ) => void);
  fields: Fields<T>;
  steps?: undefined | Array<FormStep<T>>;
  submitButtonText?: undefined | string;
  title?: undefined | string;
  description?: undefined | string;
  showAsColumns?: undefined | number;
  isLoading?: undefined | boolean;
  id?: string | undefined;
  name?: string | undefined;
  onCancel?: undefined | (() => void) | null;
  cancelButtonText?: undefined | string | null;
  maxPrimaryButtonWidth?: undefined | boolean;
  disableAutofocus?: undefined | boolean;
  hideSubmitButton?: undefined | boolean;
  error?: string | undefined;
  /*
   * What the form was doing, in the reader's language - "The monitor was
   * not saved." - said first when the error is one nobody explained
   * (ErrorExplanation).
   */
  whatFailed?: string | undefined;
  onFormStepChange?: undefined | ((stepId: string) => void);
  /*
   * Whether the step on screen is the last one. A host that draws its own
   * buttons (hideSubmitButton) offers the form's action on the last step only,
   * and a plain Next on every other step (Utils/SteppedFormFooter.ts).
   */
  onIsLastFormStep?: undefined | ((isLastFormStep: boolean) => void);
  /*
   * Reported when the reader modifies a field value (true) or after a save
   * completes cleanly (false). Modal hosts use this to confirm before
   * discarding unsaved edits.
   */
  onDirtyChange?: undefined | ((isDirty: boolean) => void);
  onFormValidationErrorChanged?: ((hasError: boolean) => void) | undefined;
  showSubmitButtonOnlyIfSomethingChanged?: boolean | undefined;
  summary?: FormSummaryConfig | undefined;
  /*
   * Every step can be opened from the step list, not only the ones already
   * walked through. For a form whose steps are all filled in already - an
   * edit form - so a change on the third step does not mean clicking Next
   * twice to reach it, and the last step, where Save is, is one click away.
   * The action validates the steps the user skipped (submitAllSteps).
   */
  allowAnyStepNavigation?: boolean | undefined;
  /*
   * What the form's entity dropdowns search through (EntityDropdown's
   * modelAPI). ModelForm hands the API it reads its model with; an Admin
   * Dashboard form hands AdminModelAPI, which names no project. Unset, the
   * shared ModelAPI.
   */
  modelAPI?: typeof ModelAPI | undefined;
  /*
   * Show a field's error as soon as the field is left, changed or not. For
   * a form with no action of its own that checks it: a panel whose host
   * turns its Save off while a field fails (a workflow step's settings, a
   * dashboard widget's) has no press that would say what is wrong. Every
   * other form says nothing about a field the reader has not changed until
   * its action is pressed (see changedFieldNames).
   */
  showErrorsWhenLeftUnchanged?: boolean | undefined;
}

export interface ComponentProps<T extends GenericObject>
  extends BaseComponentProps<T> {
  onSubmit: (values: FormValues<T>, onSubmitSuccessful?: () => void) => void;
  footer: ReactElement;
}

const BasicForm: ForwardRefExoticComponent<any> = forwardRef(
  <T extends GenericObject>(
    props: ComponentProps<T>,
    ref: Ref<any>,
  ): ReactElement => {
    const { translateString } = useTranslateValue();
    const translator: Translator = useTranslator();
    const isSubmitting: MutableRefObject<boolean> = useRef(false);

    // The summary step, for a form that has one (formSummary above).
    const LoadedFormSummary: typeof FormSummary | null = useLazyLibrary(
      formSummary,
      Boolean(props.summary?.enabled),
    );

    /*
     * The controls its fields draw with that are files of their own (a code
     * editor, a Markdown editor, a file picker), loaded as the form is drawn:
     * there by the time their field is, on a later step or hidden until
     * another answer shows it.
     */
    useEffect(() => {
      loadFormFieldControls(props.fields);
    }, [props.fields]);

    /*
     * The form's root, marked as one scope of unsaved changes: what the
     * reader changes in it counts as unsaved until the form is saved, so
     * nothing reloads the page under it (Utils/NewVersion/UnsavedChanges).
     */
    const formRootRef: MutableRefObject<HTMLDivElement | null> =
      useRef<HTMLDivElement | null>(null);

    /*
     * Whether the reader has done anything in the form since it opened or
     * was last saved: pressed, clicked or typed in it - a dropdown's menu
     * drawn elsewhere on the page included, as React's events go through
     * the component tree. Until then a value the form is handed is its own
     * doing - a field reporting what it holds as it is drawn (a monitor's
     * criteria do), defaults filled in once something loads - and no
     * change the reader would lose to a reload.
     */
    const hasReaderActed: MutableRefObject<boolean> = useRef<boolean>(false);

    const isDirtyRef: MutableRefObject<boolean> = useRef<boolean>(false);
    const onDirtyChangeRef: MutableRefObject<
      ((isDirty: boolean) => void) | undefined
    > = useRef<((isDirty: boolean) => void) | undefined>(props.onDirtyChange);
    onDirtyChangeRef.current = props.onDirtyChange;

    const setDirtyState: (nextDirty: boolean) => void = (
      nextDirty: boolean,
    ): void => {
      if (isDirtyRef.current === nextDirty) {
        return;
      }

      isDirtyRef.current = nextDirty;
      onDirtyChangeRef.current?.(nextDirty);
    };

    /*
     * When the form unmounts while its host modal stays open (for example when
     * BasicFormModal swaps the form out for a loading skeleton or ModelFormModal
     * replaces it with a load error), its unsaved edits are gone; clear dirty
     * state so the host modal does not prompt to discard changes from an
     * unmounted form.
     */
    useEffect(() => {
      return () => {
        if (isDirtyRef.current) {
          isDirtyRef.current = false;
          onDirtyChangeRef.current?.(false);
        }
      };
    }, []);

    const noteReaderActed: () => void = (): void => {
      hasReaderActed.current = true;
    };

    const [didSomethingChange, setDidSomethingChange] =
      useState<boolean>(false);

    /*
     * Read straight from the prop, never copied into state: a copy kept in
     * step by an effect lagged one render behind it, so a failed save drew
     * its error (props.error) while the fields were still disabled, and a
     * save that had just started still left the form enabled for that
     * render.
     */
    const isLoading: boolean | undefined = props.isLoading;

    const [formError, setFormError] = useState<string | null>(null);

    const [isDropdownOptionsLoading, setIsDropdownOptionsLoading] =
      useState<boolean>(false);

    const getFormSteps: () => Array<FormStep<T>> | undefined = () => {
      if (props.summary && props.summary.enabled) {
        // add to last step
        return [
          ...(props.steps || [
            {
              id: props.summary.defaultStepName || "basic",
              title: props.summary.defaultStepName || "Basic",
              isSummaryStep: false,
            },
          ]),
          {
            id: "summary",
            title: "Summary",
            isSummaryStep: true,
          },
        ];
      }
      return props.steps;
    };

    const [formSteps, setFormSteps] = useState<Array<FormStep<T>> | undefined>(
      getFormSteps(),
    );

    const isInitialValuesSet: MutableRefObject<boolean> = useRef(false);

    /*
     * Nothing may re-seed a form the user has already typed into. The guard
     * above latches once, which is enough on its own, but "the value the user
     * entered survives" is the one property of a form that must never quietly
     * regress - so it is asserted directly rather than inferred from the order
     * two effects happen to run in.
     */
    const hasUserEdited: MutableRefObject<boolean> = useRef(false);

    const refCurrentValue: React.MutableRefObject<FormValues<T>> = useRef(
      props.initialValues || {},
    );

    const getVisibleFormSteps: () => Array<FormStep<T>> | undefined = () => {
      return getFormSteps()?.filter((step: FormStep<T>): boolean => {
        return !step.showIf || step.showIf(refCurrentValue.current);
      });
    };

    const [currentFormStepId, setCurrentFormStepId] = useState<string | null>(
      null,
    );

    const activeStepIndex: number =
      formSteps?.findIndex((step: FormStep<T>) => {
        return step.id === currentFormStepId;
      }) ?? -1;
    const activeStep: FormStep<T> | undefined = formSteps?.[activeStepIndex];

    /*
     * Whether the step on screen is the last one, worked out on every render
     * from the values as they are now - not from the step list, which an
     * effect updates a frame later: an answer that brings a later step into
     * view takes the form's action away in the same pass, and one that hides
     * the steps after this one brings it in.
     *
     * Before the first step opens (a mount effect opens it) the form is about
     * to show its first step, so a form of several steps is not on its last
     * one yet: a host's footer starts on Next, never on the form's action.
     */
    const visibleFormSteps: Array<FormStep<T>> = getVisibleFormSteps() || [];

    const isOnLastFormStep: boolean =
      visibleFormSteps.length === 0 ||
      (currentFormStepId
        ? (visibleFormSteps[visibleFormSteps.length - 1] as FormStep<T>).id ===
          currentFormStepId
        : visibleFormSteps.length === 1);

    useEffect(() => {
      if (props.values) {
        refCurrentValue.current = props.values || {};
      }
    }, [props.values]);

    useEffect(() => {
      /*
       * The form opens on the first step its values show. A first step its
       * showIf hides (the Connection step of a product whose settings all
       * come after its credentials, edited) is skipped, as Next and the
       * progress list skip it, rather than opened empty.
       */
      const firstStep: FormStep<T> | undefined =
        getVisibleFormSteps()?.[0] || formSteps?.[0];

      if (firstStep) {
        setCurrentFormStepId(firstStep.id);
      }
    }, []);

    /*
     * A layout effect: a host that draws the buttons (a dialog's footer)
     * learns where the form is in the same pass that moved it, before
     * anything is painted. With a plain effect the footer said what the step
     * before wanted for a frame - long enough for a quick second click meant
     * as Next to land on the form's action, which the last step had just
     * brought in.
     */
    useLayoutEffect(() => {
      if (props.onIsLastFormStep) {
        props.onIsLastFormStep(isOnLastFormStep);
      }

      if (props.onFormStepChange && currentFormStepId) {
        props.onFormStepChange(currentFormStepId);
      }
    }, [currentFormStepId, formSteps, isOnLastFormStep]);

    const [currentValue, setCurrentValue] = useState<FormValues<T>>(
      props.initialValues || {},
    );

    const [errors, setErrors] = useState<Dictionary<string>>({});
    const [touched, setTouched] = useState<Dictionary<boolean>>({});
    const [validationAttempt, setValidationAttempt] = useState<number>(0);

    /*
     * The fields the reader has changed since the form opened. Leaving a
     * field shows what is wrong with it only once it has been changed:
     * moving through a form - tabbing past a field, picking a plan before
     * typing a project's name, opening More fields - says nothing yet, and
     * an empty required field is first called out when the form's action
     * (or Next) is pressed, which checks every field on the step. A field
     * changed and left says what is wrong at once, a required one emptied
     * included.
     */
    const changedFieldNames: MutableRefObject<Set<string>> = useRef<
      Set<string>
    >(new Set<string>());

    /*
     * Where each field is drawn, by name: after a failed press the first
     * field in error is brought into view.
     */
    const fieldElements: MutableRefObject<Map<string, HTMLElement>> = useRef<
      Map<string, HTMLElement>
    >(new Map<string, HTMLElement>());

    /*
     * The field whose server error the reader has put away by changing the
     * field since (see serverErrorFieldName). Reset with every new error.
     */
    const [serverErrorPutAwayFor, setServerErrorPutAwayFor] = useState<
      string | null
    >(null);

    useEffect(() => {
      setServerErrorPutAwayFor(null);
    }, [props.error]);

    useEffect(() => {
      setFormSteps(getVisibleFormSteps());
    }, [refCurrentValue.current]);

    const [formFields, setFormFields] = useState<Fields<T>>([]);

    /*
     * Next on every step but the last; the form's action - its one primary
     * button - on the last step only (Utils/SteppedFormFooter.ts).
     */
    const footer: SteppedFormFooter = getSteppedFormFooter({
      hasSteps: visibleFormSteps.length > 0,
      isOnLastStep: isOnLastFormStep,
    });

    const actionText: string = props.submitButtonText || "Submit";

    const submitButtonText: string = translateString(actionText) as string;

    const nextButtonText: string =
      translateString(NEXT_BUTTON_TEXT) ?? NEXT_BUTTON_TEXT;

    const setFieldTouched: (fieldName: string, value: boolean) => void = (
      fieldName: string,
      value: boolean,
    ): void => {
      setTouched({ ...touched, [fieldName]: value });
    };

    const validate: (values: FormValues<T>) => Dictionary<string> = (
      values: FormValues<T>,
    ): Dictionary<string> => {
      const totalValidationErrors: Dictionary<string> = Validation.validate({
        values,
        formFields,
        currentFormStepId,
        onValidate: props.onValidate || undefined,
      });

      if (props.onFormValidationErrorChanged) {
        props.onFormValidationErrorChanged(
          Object.keys(totalValidationErrors).length !== 0,
        );
      }

      setErrors(totalValidationErrors);

      return totalValidationErrors;
    };

    useEffect(() => {
      setDidSomethingChange(true);
      validate(currentValue);
    }, [currentValue]);

    useImperativeHandle(ref, (): BasicFormHandle => {
      return {
        setFieldTouched,
        setFieldValue,
        submitForm,
        goToNextStep,
        submitAllSteps,
      };
    }, [
      currentValue,
      errors,
      touched,
      formFields,
      currentFormStepId,
      formSteps,
    ]);

    useAsyncEffect(async () => {
      const fields: Fields<T> = [
        ...props.fields.map((field: Field<T>) => {
          return {
            name: getFieldName(field),
            ...field,
          };
        }),
      ];

      for (const item of fields) {
        // if this field is not the current step.

        let shouldSkip: boolean = false;
        if (
          currentFormStepId &&
          item.stepId &&
          item.stepId !== currentFormStepId
        ) {
          shouldSkip = true;
        }

        if (
          props.summary?.enabled &&
          (!props.steps || props.steps.length === 0)
        ) {
          // if summary is enabled and no steps are provided, then all fields belong to the same step and should not be skipped.
          shouldSkip = false;
          item.stepId = props.summary.defaultStepName || "basic";
        }

        if (shouldSkip) {
          continue;
        }

        if (item.fetchDropdownOptions) {
          setIsDropdownOptionsLoading(true);
          // If a dropdown has fetch optiosn then we need to fetch them
          try {
            const options: Array<DropdownOption | DropdownOptionGroup> =
              await item.fetchDropdownOptions(refCurrentValue.current);
            /*
             * The field's own list replaces the one the form fetched for its
             * dropdown model, but never the colours that list carried: a
             * state picked from a re-sorted list still shows its colour.
             */
            item.dropdownOptions = DropdownUtil.keepKnownOptionColors(
              options,
              item.dropdownOptions,
            );
          } catch (err) {
            setFormError(API.getFriendlyMessage(err));
          }
        }
      }

      setIsDropdownOptionsLoading(false);

      setFormFields(fields);
    }, [props.fields, currentFormStepId]);

    /*
     * A field is only worth disabling while options are being fetched if it is
     * one of the fields those options belong to. Disabling everything meant a
     * Text or Email field went read-only because some unrelated dropdown was
     * refreshing - and Input renders `disabled` as `readOnly`, so it stays
     * focusable and simply swallows the keystrokes with no visible reason.
     */
    type IsDropdownFieldFunction = (field: Field<T>) => boolean;

    const isDropdownField: IsDropdownFieldFunction = (
      field: Field<T>,
    ): boolean => {
      return (
        field.fieldType === FormFieldSchemaType.Dropdown ||
        field.fieldType === FormFieldSchemaType.MultiSelectDropdown
      );
    };

    type GetFieldNameFunction = (field: Field<T>) => string;

    const getFieldName: GetFieldNameFunction = (field: Field<T>): string => {
      const fieldName: string = field.overrideFieldKey
        ? field.overrideFieldKey
        : (Object.keys(field.field || {})[0] as string);

      return fieldName;
    };

    /*
     * Whether a field names the value it starts with. Any value but
     * undefined and null does: 0 and false are values like any other. A
     * truthiness check skipped them, so a field starting on 0 or off started
     * empty - and a required one refused the form, though it said what it
     * started on.
     */
    type HasDefaultValueFunction = (field: Field<T>) => boolean;

    const hasDefaultValue: HasDefaultValueFunction = (
      field: Field<T>,
    ): boolean => {
      return field.defaultValue !== undefined && field.defaultValue !== null;
    };

    /*
     * Whether a field the record holds nothing for (null, or text of only
     * spaces) starts on its default: only where it says its default stands
     * in for nothing (startsOnDefaultWhenEmpty), and only while it is shown
     * - a hidden field is sent as it was, so an untouched form saves the
     * record as it holds it (a Microsoft Graph server keeps its empty
     * port). A fresh server's SMTP From Name is "", not null (#8183).
     */
    type StartsOnDefaultForEmptyFunction = (
      field: Field<T>,
      values: FormValues<T>,
    ) => boolean;

    const startsOnDefaultForEmpty: StartsOnDefaultForEmptyFunction = (
      field: Field<T>,
      values: FormValues<T>,
    ): boolean => {
      const held: unknown = (values as any)[field.name!];
      const holdsNothing: boolean =
        held === null || (typeof held === "string" && held.trim() === "");

      if (!field.startsOnDefaultWhenEmpty || !holdsNothing) {
        return false;
      }

      return !field.showIf || field.showIf(values);
    };

    /*
     * Whether the reader has changed the field since the form opened (see
     * changedFieldNames). A people picker keeps its picks under a form
     * value per kind - an owner field's ownerUsers and ownerTeams - and
     * none under its own name.
     */
    const hasFieldChanged: (fieldName: string) => boolean = (
      fieldName: string,
    ): boolean => {
      if (changedFieldNames.current.has(fieldName)) {
        return true;
      }

      const field: Field<T> | undefined = formFields.find(
        (formField: Field<T>): boolean => {
          return getFieldName(formField) === fieldName;
        },
      );

      if (
        field?.fieldType === FormFieldSchemaType.PeoplePicker &&
        field.peoplePicker
      ) {
        return getPeoplePickerValueKeys(field.peoplePicker).some(
          (valueKey: string): boolean => {
            return changedFieldNames.current.has(valueKey);
          },
        );
      }

      return false;
    };

    /*
     * What a field calls when the reader leaves it, and a picker once a
     * pick is made: the field counts as touched - its error shows - once
     * it has been changed, or straight away on a form that asks for that
     * (showErrorsWhenLeftUnchanged).
     */
    const touchFieldWhenLeft: (fieldName: string, value: boolean) => void = (
      fieldName: string,
      value: boolean,
    ): void => {
      if (
        value &&
        !props.showErrorsWhenLeftUnchanged &&
        !hasFieldChanged(fieldName)
      ) {
        return;
      }

      setFieldTouched(fieldName, value);
    };

    /*
     * Whether the reader can reach the field now: on a step the form shows
     * (a step hidden by its showIf is not one), and not hidden by its own
     * showIf.
     */
    const isFieldReachable: (field: Field<T>) => boolean = (
      field: Field<T>,
    ): boolean => {
      if (field.showIf && !field.showIf(refCurrentValue.current)) {
        return false;
      }

      const steps: Array<FormStep<T>> = getVisibleFormSteps() || [];

      if (steps.length === 0 || !field.stepId) {
        return true;
      }

      return steps.some((step: FormStep<T>): boolean => {
        return step.id === field.stepId;
      });
    };

    /*
     * An error the server refused the form with that is about one field
     * (Field.ownsServerError) - a promo code that does not apply, a name
     * already taken - is shown under that field, not above the form: the
     * folded section the field is in opens (More fields), the form moves to
     * the field's step, and the field is brought into view. Changing the
     * field puts the message away (the server judges the new value when
     * the form is sent again); an error no field owns stays above the form.
     */
    const serverErrorField: Field<T> | undefined = props.error
      ? formFields.find((field: Field<T>): boolean => {
          return Boolean(
            field.ownsServerError &&
              field.ownsServerError(props.error as string) &&
              isFieldReachable(field),
          );
        })
      : undefined;

    const serverErrorFieldName: string | null = serverErrorField
      ? getFieldName(serverErrorField)
      : null;

    const shownServerErrorFieldName: string | null =
      serverErrorFieldName && serverErrorPutAwayFor !== serverErrorFieldName
        ? serverErrorFieldName
        : null;

    // The error a field shows now: its own once touched, else the server's.
    const getShownFieldError: (fieldName: string) => string = (
      fieldName: string,
    ): string => {
      if (touched[fieldName] && errors[fieldName]) {
        return errors[fieldName] as string;
      }

      if (fieldName === shownServerErrorFieldName) {
        return props.error || "";
      }

      return "";
    };

    // A field the server refused, on another step: the form goes there.
    useEffect(() => {
      if (
        serverErrorField &&
        shownServerErrorFieldName &&
        serverErrorField.stepId &&
        currentFormStepId &&
        serverErrorField.stepId !== currentFormStepId
      ) {
        setCurrentFormStepId(serverErrorField.stepId);
      }
    }, [shownServerErrorFieldName, props.error]);

    /*
     * After a press that found a field in error - the form's action, Next,
     * Enter in a field - or a field the server refused, the first field
     * showing an error, in the order the form draws them, is brought into
     * view: in a long dialog it can be above or below what is in sight, and
     * one folded away has been opened for it in this same render
     * (CollapsibleFormSection). Before paint, so it is drawn where it ends.
     * A field taller than the view brings its message into view instead of
     * its start (bringFieldInErrorIntoView): Monitor Steps says why a step
     * cannot be saved under all of its steps, a screen below its first.
     * The focus goes to it too (focusInvalidControl): the reader types the
     * fix there, and a screen reader reads the field with its error.
     *
     * Only a press or the server's answer asks for it, once, and the ask is
     * kept until the field is drawn - a field the server refused on another
     * step is drawn once the form has moved there. Nothing else moves the
     * reader: putting the server's answer away by changing its field (the
     * reader is typing there), or opening a step from the step list.
     */
    const isRevealPending: MutableRefObject<boolean> = useRef<boolean>(false);
    const lastRevealAttempt: MutableRefObject<number> = useRef<number>(0);
    const lastServerErrorFieldName: MutableRefObject<string | null> = useRef<
      string | null
    >(null);

    useLayoutEffect(() => {
      if (validationAttempt !== lastRevealAttempt.current) {
        lastRevealAttempt.current = validationAttempt;
        isRevealPending.current = true;
      }

      if (shownServerErrorFieldName !== lastServerErrorFieldName.current) {
        lastServerErrorFieldName.current = shownServerErrorFieldName;

        if (shownServerErrorFieldName) {
          isRevealPending.current = true;
        }
      }

      if (!isRevealPending.current) {
        return;
      }

      const firstFieldInError: Field<T> | undefined = formFields.find(
        (field: Field<T>): boolean => {
          if (currentFormStepId && field.stepId !== currentFormStepId) {
            return false;
          }

          if (field.showIf && !field.showIf(refCurrentValue.current)) {
            return false;
          }

          return Boolean(getShownFieldError(getFieldName(field)));
        },
      );

      if (!firstFieldInError) {
        // The server's field is on another step: once the form is there.
        const isMovingToServerErrorStep: boolean = Boolean(
          serverErrorField &&
            shownServerErrorFieldName &&
            serverErrorField.stepId &&
            currentFormStepId &&
            serverErrorField.stepId !== currentFormStepId,
        );

        if (!isMovingToServerErrorStep) {
          isRevealPending.current = false;
        }

        return;
      }

      isRevealPending.current = false;

      const fieldElement: HTMLElement | undefined = fieldElements.current.get(
        getFieldName(firstFieldInError),
      );

      // Its message, when the field is taller than the view (Monitor Steps).
      bringFieldInErrorIntoView(fieldElement);
      focusInvalidControl(fieldElement);
    }, [validationAttempt, shownServerErrorFieldName, currentFormStepId]);

    const setAllTouched: VoidFunction = (): void => {
      const touchedObj: Dictionary<boolean> = {};

      for (const field of formFields) {
        if (
          currentFormStepId &&
          field.stepId &&
          field.stepId !== currentFormStepId
        ) {
          continue;
        }

        touchedObj[field.name!] = true;
      }

      setTouched({ ...touched, ...touchedObj });
    };

    const setFieldValue: (fieldName: string, value: JSONValue) => void = (
      fieldName: string,
      value: JSONValue,
    ): void => {
      const previousValue: unknown = (
        refCurrentValue.current as Record<string, unknown>
      )[fieldName];

      const updatedValue: FormValues<T> = {
        ...refCurrentValue.current,
        [fieldName]: value as any,
      };

      hasUserEdited.current = true;
      changedFieldNames.current.add(fieldName);

      /*
       * The form holds a change the reader has not saved, however it was
       * made: a pick from a dropdown or a picker fires no input event for
       * UnsavedChanges to hear, and the search typed to find it no longer
       * counts by itself (a search box never does). A field handing back
       * the value it already had changed nothing, and nothing the form is
       * handed before the reader acts in it is theirs (hasReaderActed).
       */
      if (hasReaderActed.current && !Object.is(previousValue, value)) {
        UnsavedChanges.noteChange(formRootRef.current);
        setDirtyState(true);
      }

      // What the server said of the field was said of what it held before.
      if (serverErrorFieldName && fieldName === serverErrorFieldName) {
        setServerErrorPutAwayFor(fieldName);
      }

      refCurrentValue.current = updatedValue;

      setCurrentValue(refCurrentValue.current);

      if (props.onChange && isInitialValuesSet.current) {
        props.onChange(refCurrentValue.current, (values: FormValues<T>) => {
          refCurrentValue.current = values;
          setCurrentValue(refCurrentValue.current);
        });
      }
    };

    /*
     * A field's footer setting the field's value (FieldFooterProps): the way
     * FormField stores a pick - the field's own onChange first, with the
     * values as they are and, for a dropdown, what the pick changed as its
     * options name it (DropdownChange) - then the value itself.
     *
     * A people picker keeps its picks in a form value per kind (owners:
     * ownerUsers and ownerTeams) and none under its own key, so its footer
     * hands over the picker's whole value (PeoplePickerValue), as the picker
     * itself does: each kind is written to its own form value, as FormField
     * writes a pick - one-click picks under an Owners field ("Your teams")
     * add to what is picked there.
     */
    const setFieldValueFromFooter: (
      field: Field<T>,
      fieldName: string,
      value: JSONValue,
    ) => void = (
      field: Field<T>,
      fieldName: string,
      value: JSONValue,
    ): void => {
      if (
        field.fieldType === FormFieldSchemaType.PeoplePicker &&
        field.peoplePicker
      ) {
        const pickerValues: Record<string, PeoplePickerFormValue> =
          toPeoplePickerFormValues(
            field.peoplePicker,
            (value && typeof value === "object" && !Array.isArray(value)
              ? value
              : {}) as PeoplePickerValue,
          );

        if (field.onChange) {
          field.onChange(
            pickerValues as unknown as JSONValue,
            refCurrentValue.current,
            (values: FormValues<T>) => {
              refCurrentValue.current = values;
              setCurrentValue(refCurrentValue.current);
            },
            undefined,
          );
        }

        for (const valueKey of Object.keys(pickerValues)) {
          setFieldValue(valueKey, pickerValues[valueKey] as JSONValue);
        }

        return;
      }

      if (field.onChange) {
        field.onChange(
          value,
          refCurrentValue.current,
          (values: FormValues<T>) => {
            refCurrentValue.current = values;
            setCurrentValue(refCurrentValue.current);
          },
          isDropdownField(field)
            ? getDropdownChange({
                options: field.dropdownOptions,
                value: value,
                previousValue: (
                  refCurrentValue.current as Record<string, unknown>
                )[fieldName],
              })
            : undefined,
        );
      }

      setFieldValue(fieldName, value);
    };

    /*
     * Hands the form's values to onSubmit, normalised for the API. Called once
     * every step that is going to be validated has been.
     */
    const submitValues: () => void = (): void => {
      const values: FormValues<T> = refCurrentValue.current;

      for (const field of formFields) {
        if (field.fieldType === FormFieldSchemaType.Toggle) {
          const fieldName: string = field.name!;
          if (!(values as any)[fieldName]) {
            (values as any)[fieldName] = false;
          }
        }

        if (field.fieldType === FormFieldSchemaType.Email) {
          const fieldName: string = field.name!;
          if ((values as any)[fieldName]) {
            (values as any)[fieldName] = ((values as any)[fieldName] as string)
              .toString()
              .toLowerCase();
          }
        }

        if (field.fieldType === FormFieldSchemaType.MultiSelectDropdown) {
          const fieldName: string = field.name!;

          if (
            (values as any)[fieldName] &&
            (values as any)[fieldName].length > 0 &&
            (values as any)[fieldName][0]["value"]
          ) {
            (values as any)[fieldName] = (
              (values as any)[fieldName] as Array<DropdownOption>
            ).map((item: DropdownOption) => {
              return item.value;
            });
          }
        }

        if (field.fieldType === FormFieldSchemaType.Dropdown) {
          const fieldName: string = field.name!;
          if (
            (values as any)[fieldName] &&
            (values as any)[fieldName]["value"]
          ) {
            (values as any)[fieldName] = (values as any)[fieldName]["value"];
          }
        }

        if (field.fieldType === FormFieldSchemaType.Password) {
          const fieldName: string = field.name!;
          if (
            (values as any)[fieldName] &&
            typeof (values as any)[fieldName] === Typeof.String
          ) {
            (values as any)[fieldName] = new HashedString(
              (values as any)[fieldName],
              false,
            );
          }
        }
      }

      const analyticsName: string | undefined = FormAnalyticsName.resolve(
        props.name,
      );

      /*
       * Unnamed forms are embedded sub-forms (filter builders, argument
       * editors) rather than conversions. Skip them instead of reporting an
       * event named after a missing prop.
       */
      if (analyticsName) {
        UiAnalytics.capture("FORM SUBMIT: " + analyticsName);
      }

      props.onSubmit(values, () => {
        setDidSomethingChange(false);
        UnsavedChanges.markSaved(formRootRef.current);
        // Saved: what the form is handed next is not the reader's yet.
        hasReaderActed.current = false;
        setDirtyState(false);
      });
    };

    /*
     * Checks the step on screen, then walks on to the next one. On the last
     * step it submits, unless told not to - after checking every step, as
     * the form's action does - and a form without steps submits once it is
     * checked.
     */
    const validateStepAndWalkOn: (data: {
      submitOnLastStep: boolean;
    }) => void = (data: { submitOnLastStep: boolean }): void => {
      setValidationAttempt((attempt: number) => {
        return attempt + 1;
      });
      setAllTouched();

      const validationErrors: Dictionary<string> = validate(
        refCurrentValue.current,
      );

      /*
       * Only a submit locks out initial-value seeding: clicking Next walks
       * to another step and must not stop defaults on later steps from
       * filling in if Next is pressed before the initial effect has run.
       */
      if (data.submitOnLastStep) {
        isSubmitting.current = true;
      }

      if (Object.keys(validationErrors).length > 0) {
        // errors on form, do not submit.
        FormRefusals.report(FormRefusalKind.Invalid);
        return;
      }

      // Use current values because conditional-step state can lag a field edit.

      const steps: Array<FormStep<T>> | undefined = getVisibleFormSteps();

      if (currentFormStepId === null || !steps || steps.length === 0) {
        if (data.submitOnLastStep) {
          submitValues();
        }
        return;
      }

      if ((steps[steps.length - 1] as FormStep<T>).id === currentFormStepId) {
        if (data.submitOnLastStep) {
          submitAllSteps();
        }
      } else {
        const currentStepIndex: number = steps.findIndex(
          (step: FormStep<T>) => {
            return step.id === currentFormStepId;
          },
        );

        if (currentStepIndex > -1) {
          setCurrentFormStepId((steps[currentStepIndex + 1] as FormStep<T>).id);
        }
      }
    };

    const submitForm: () => void = (): void => {
      validateStepAndWalkOn({ submitOnLastStep: true });
    };

    const goToNextStep: () => void = (): void => {
      validateStepAndWalkOn({ submitOnLastStep: false });
    };

    const submitAllSteps: () => void = (): void => {
      const steps: Array<FormStep<T>> | undefined = getVisibleFormSteps();

      if (!steps || steps.length === 0 || currentFormStepId === null) {
        validateStepAndWalkOn({ submitOnLastStep: true });
        return;
      }

      setValidationAttempt((attempt: number) => {
        return attempt + 1;
      });

      /*
       * Every field on a step the user can reach - a step hidden by its
       * showIf is not one, and neither are its fields - validated as if it
       * were the step on screen.
       */
      const fieldsOnVisibleSteps: Fields<T> = formFields.filter(
        (field: Field<T>): boolean => {
          return steps.some((step: FormStep<T>): boolean => {
            return step.id === field.stepId;
          });
        },
      );

      const validationErrors: Dictionary<string> = Validation.validate({
        values: refCurrentValue.current,
        formFields: fieldsOnVisibleSteps,
        currentFormStepId: null,
        onValidate: props.onValidate || undefined,
      });

      if (props.onFormValidationErrorChanged) {
        props.onFormValidationErrorChanged(
          Object.keys(validationErrors).length !== 0,
        );
      }

      isSubmitting.current = true;

      const failingFieldNames: Array<string> = Object.keys(validationErrors);

      if (failingFieldNames.length === 0) {
        submitValues();
        return;
      }

      FormRefusals.report(FormRefusalKind.Invalid);

      // Show every failing field's error, on whichever step it is.
      const touchedFields: Dictionary<boolean> = {};

      for (const fieldName of failingFieldNames) {
        touchedFields[fieldName] = true;
      }

      setTouched({ ...touched, ...touchedFields });
      setErrors(validationErrors);

      // And go to the first step that has one, unless the user is on it.
      const firstStepWithAnError: FormStep<T> | undefined = steps.find(
        (step: FormStep<T>): boolean => {
          return fieldsOnVisibleSteps.some((field: Field<T>): boolean => {
            return (
              field.stepId === step.id &&
              failingFieldNames.includes(getFieldName(field))
            );
          });
        },
      );

      if (
        firstStepWithAnError &&
        firstStepWithAnError.id !== currentFormStepId
      ) {
        setCurrentFormStepId(firstStepWithAnError.id);
      }
    };

    useEffect(() => {
      if (isSubmitting.current) {
        return;
      }

      if (isInitialValuesSet.current) {
        return;
      }

      /*
       * A field wrote a value before the defaults were filled in: a custom
       * element that reports what it holds as soon as it is drawn (its
       * effect runs before this one). Nothing it wrote, and nothing typed,
       * is re-seeded - the form keeps every value it holds - but the fields
       * still empty get their defaults, as they would have without it.
       * Skipping them drew a switch on (its default) and sent it off, and
       * never sent a hidden field's default at all.
       */
      if (hasUserEdited.current) {
        if (formFields.length === 0) {
          return;
        }

        const filledIn: FormValues<T> = {
          ...refCurrentValue.current,
        } as FormValues<T>;
        let didFillIn: boolean = false;

        for (const field of formFields) {
          const fieldName: string = field.name!;
          const isEmptyStandingInForDefault: boolean = startsOnDefaultForEmpty(
            field,
            filledIn,
          );

          if (
            (filledIn as any)[fieldName] !== undefined &&
            !isEmptyStandingInForDefault
          ) {
            continue;
          }

          if (hasDefaultValue(field)) {
            (filledIn as any)[fieldName] = field.defaultValue;
            didFillIn = true;
          } else if (field.getDefaultValue) {
            (filledIn as any)[fieldName] = field.getDefaultValue(filledIn);
            didFillIn = true;
          }
        }

        isInitialValuesSet.current = true;

        if (didFillIn) {
          refCurrentValue.current = filledIn;
          setCurrentValue(refCurrentValue.current);
        }

        return;
      }

      const values: FormValues<T> = {
        ...props.initialValues,
      } as FormValues<T>;
      for (const field of formFields) {
        const fieldName: string = field.name!;

        if (
          field.fieldType === FormFieldSchemaType.Date &&
          (values as any)[fieldName]
        ) {
          (values as any)[fieldName] = OneUptimeDate.asDateForDatabaseQuery(
            (values as any)[fieldName],
          );
        }

        if (
          field.fieldType === FormFieldSchemaType.Dropdown &&
          (values as any)[fieldName]
        ) {
          const flatDropdownOptions: Array<DropdownOption> =
            field.dropdownOptions?.flatMap(
              (item: DropdownOption | DropdownOptionGroup) => {
                if (
                  "options" in item &&
                  Array.isArray((item as DropdownOptionGroup).options)
                ) {
                  return (item as DropdownOptionGroup).options;
                }
                return [item as DropdownOption];
              },
            ) || [];

          /*
           * An ObjectID initial value arrives as an instance while options
           * hold the string form, so canonicalize once — before comparing and
           * before storing back.
           */
          let normalizedValue: DropdownValue = (values as any)[fieldName];

          if ((normalizedValue as any) instanceof ObjectID) {
            normalizedValue = normalizedValue.toString();
          }

          const dropdownOption: DropdownOption | undefined =
            flatDropdownOptions.find((option: DropdownOption) => {
              return option.value === normalizedValue;
            });

          /*
           * Keep the stored value when no option matches; do not null it.
           * Submit sends every selected field, so a value wiped here is PUT
           * back as null and clears a column the user never touched. Options
           * legitimately fail to contain a valid value: a permission-scoped
           * or truncated entity list, a failed options fetch, or a column
           * holding a spelling the options don't list verbatim. An unmatched
           * value renders as the placeholder either way, so preserving costs
           * nothing visually and stops the form destroying data it can't
           * display.
           */
          (values as any)[fieldName] = dropdownOption
            ? dropdownOption.value
            : normalizedValue;
        }

        if (
          field.fieldType === FormFieldSchemaType.MultiSelectDropdown &&
          (values as any)[fieldName]
        ) {
          /*
           * Options can be loaded lazily for a later step or omit entities the
           * user cannot browse. Preserve every stored selection just as a single
           * dropdown does; an option list is not an authorization to clear IDs.
           */
          (values as any)[fieldName] = (
            (values as any)[fieldName] as Array<DropdownValue | ObjectID>
          ).map((value: DropdownValue | ObjectID): DropdownValue => {
            return value instanceof ObjectID ? value.toString() : value;
          });
        }

        /*
         * A people picker keeps its picks in form values of its own (owners
         * in ownerUsers and ownerTeams). Whatever the form started with -
         * ObjectIDs, related rows, ids - is held as plain ids, which is what
         * the picker writes, so an untouched picker sends what it shows. A
         * picker that takes one pick holds one id: an edit form's userId
         * column arrives as an ObjectID and is sent back as its id.
         */
        if (
          field.fieldType === FormFieldSchemaType.PeoplePicker &&
          field.peoplePicker
        ) {
          for (const valueKey of getPeoplePickerValueKeys(field.peoplePicker)) {
            const startValue: unknown = (values as any)[valueKey];

            if (startValue !== undefined && startValue !== null) {
              (values as any)[valueKey] = toPeoplePickerFormValue(
                field.peoplePicker,
                startValue,
              );
            }
          }
        }

        /*
         * A field the form does not start with a value for starts on its
         * default - 0 and false included (hasDefaultValue). So does one
         * whose record holds nothing (null or blank text), where the field
         * says its default stands in for nothing (startsOnDefaultWhenEmpty):
         * the server's SMTP port, empty on a fresh server, starts on 587,
         * and its blank From Name on the product's name.
         */
        if (
          hasDefaultValue(field) &&
          ((values as any)[fieldName] === undefined ||
            startsOnDefaultForEmpty(field, values))
        ) {
          (values as any)[fieldName] = field.defaultValue;
        }

        if (field.getDefaultValue && (values as any)[fieldName] === undefined) {
          (values as any)[fieldName] = field.getDefaultValue(values);
        }
      }

      /*
       * Latch only once the field list has actually arrived. formFields starts
       * empty and is filled in by an effect, so latching before then would
       * skip every default value and every dropdown/date normalisation above.
       * (This used to be written as an assignment inside the loop, which had
       * the same effect by accident.)
       */
      if (formFields.length > 0) {
        isInitialValuesSet.current = true;
      }

      refCurrentValue.current = values;
      setCurrentValue(refCurrentValue.current);
    }, [props.initialValues, formFields]);

    const primaryButtonStyle: React.CSSProperties = {};

    if (props.maxPrimaryButtonWidth) {
      primaryButtonStyle.width = "100%";
    }

    if (formError) {
      return <ErrorMessage message={formError} />;
    }

    let showSubmitButton: boolean = !props.hideSubmitButton;

    if (props.showSubmitButtonOnlyIfSomethingChanged && didSomethingChange) {
      showSubmitButton = true;
    }

    /*
     * Next, on every step but the last, where the form's action will be.
     * Plain, like Cancel: Next commits nothing, so it never wears the
     * primary colour (Utils/SteppedFormFooter.ts). Where the action spans
     * the form (a status page's Subscribe), Next spans it too.
     */
    const nextButtonElement: ReactElement | null =
      showSubmitButton && footer.showNextButton ? (
        <div
          className="mt-3"
          style={{
            width: props.maxPrimaryButtonWidth ? "100%" : "auto",
          }}
        >
          <Button
            title={nextButtonText}
            isTitleTranslated={true}
            dataTestId={FORM_NEXT_BUTTON_TEST_ID}
            id={`${props.id}-next-button`}
            onClick={() => {
              goToNextStep();
            }}
            disabled={isLoading || isDropdownOptionsLoading || false}
            buttonStyle={NEXT_BUTTON_STYLE}
            style={primaryButtonStyle}
          />
        </div>
      ) : null;

    /*
     * The step list - the Progress list beside the form and, on a narrow
     * screen, "Step 1 of 3" above it - is drawn only while there is more
     * than one step to walk. A form whose steps come down to one, the
     * others hidden by their showIf (a Server ingestion key's Browser
     * Settings step), is the one page it is, not "Step 1 of 1". A step
     * shown later brings the list back.
     */
    const showsStepList: boolean = Boolean(
      currentFormStepId && formSteps && formSteps.length > 1,
    );

    const effectiveSubmitButtonStyle: ButtonStyleType =
      props.submitButtonStyleType ?? ButtonStyleType.PRIMARY;
    const isSubmitButtonBusy: boolean = Boolean(
      isLoading || isDropdownOptionsLoading,
    );
    const isDestructiveSubmit: boolean = isDestructiveButtonStyle(
      effectiveSubmitButtonStyle,
    );
    const showSubmitShortcutHint: boolean =
      effectiveSubmitButtonStyle === ButtonStyleType.PRIMARY &&
      !isSubmitButtonBusy &&
      !isDestructiveSubmit;

    /*
     * Universal Cmd/Ctrl+Enter submission for forms that own their own footer
     * buttons. When hideSubmitButton is true, the hosting Modal or SideOver
     * owns the submit shortcut and its safety guards.
     */
    const handleFormKeyDown: (
      event: React.KeyboardEvent<HTMLDivElement>,
    ) => void = (event: React.KeyboardEvent<HTMLDivElement>): void => {
      if (!showSubmitButton || !isSubmitShortcutEvent(event)) {
        return;
      }

      if (isSubmitButtonBusy || isDestructiveSubmit) {
        return;
      }

      if (!footer.showActionButton && !footer.showNextButton) {
        return;
      }

      event.preventDefault();
      submitForm();
    };

    return (
      <div
        className="row"
        id={props.id}
        ref={formRootRef}
        data-unsaved-changes-scope="form"
        onPointerDownCapture={noteReaderActed}
        onKeyDownCapture={noteReaderActed}
        onKeyDown={handleFormKeyDown}
        onClickCapture={noteReaderActed}
        onInputCapture={noteReaderActed}
        onChangeCapture={noteReaderActed}
      >
        <div className="col-lg-1">
          <div>
            {props.title && (
              <h1 className="text-lg text-gray-700 mt-5">
                {translateString(props.title) ?? props.title}
              </h1>
            )}

            {Boolean(props.description) && (
              <div className="text-sm text-gray-500 mb-5">
                {typeof props.description === "string"
                  ? readAsWritten(
                      translateString(props.description) ?? props.description,
                      translator.language,
                    )
                  : props.description}
              </div>
            )}

            <div className="flex">
              {showsStepList && formSteps && currentFormStepId && (
                <div
                  style={{ flex: "0 1 auto" }}
                  className="mr-10 max-lg:hidden lg:block"
                >
                  {/* Form Steps */}

                  <Steps
                    currentFormStepId={currentFormStepId}
                    steps={formSteps}
                    formValues={refCurrentValue.current}
                    allowAnyStep={props.allowAnyStepNavigation || false}
                    onClick={(step: FormStep<T>) => {
                      setCurrentFormStepId(step.id);
                    }}
                  />
                </div>
              )}
              <div
                className={`${showsStepList ? "w-auto pt-6" : "w-full pt-1"}`}
                style={{ flex: "1 1 auto" }}
              >
                {showsStepList && activeStep && formSteps && (
                  <div
                    className="mb-5 lg:hidden"
                    data-testid="form-compact-steps"
                  >
                    <div className="flex items-baseline justify-between gap-3">
                      <p
                        className="flex flex-wrap items-baseline gap-x-2 text-xs font-medium text-gray-500 lg:hidden"
                        role="status"
                      >
                        {/*
                         * Counted in the reader's digits, as every other count
                         * on the page: "مرحله ۱ از ۲" in Persian, Latin digits
                         * in Arabic and every other language (#7933). A plain
                         * number went into the sentence as String() wrote it.
                         */}
                        {translator.translateTemplate(
                          "Step {{current}} of {{total}}",
                          {
                            current: translator.formatNumber(
                              activeStepIndex + 1,
                            ),
                            total: translator.formatNumber(formSteps.length),
                          },
                        )}
                        <span className="text-sm font-semibold text-gray-900">
                          {activeStep.isTitleProductName
                            ? activeStep.title
                            : translateString(activeStep.title) ??
                              activeStep.title}
                        </span>
                      </p>
                    </div>

                    <div
                      className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-gray-200"
                      aria-hidden="true"
                      data-testid="form-compact-steps-progress"
                    >
                      <div
                        className="h-full rounded-full bg-indigo-600 transition-all duration-200 ease-out motion-reduce:transition-none"
                        style={{
                          width: `${Math.round(
                            ((activeStepIndex + 1) / formSteps.length) * 100,
                          )}%`,
                        }}
                      />
                    </div>

                    <ol
                      role="list"
                      className="mt-2.5 flex items-center gap-1.5 overflow-x-auto pb-0.5"
                      data-testid="form-compact-steps-list"
                    >
                      {formSteps.map((step: FormStep<T>, index: number) => {
                        const stepTitle: string = step.isTitleProductName
                          ? step.title
                          : translateString(step.title) ?? step.title;

                        let state: FormStepState = FormStepState.INACTIVE;

                        if (activeStepIndex > index) {
                          state = FormStepState.COMPLETED;
                        } else if (activeStepIndex === index) {
                          state = FormStepState.ACTIVE;
                        }

                        const isClickable: boolean =
                          state === FormStepState.COMPLETED ||
                          (state === FormStepState.INACTIVE &&
                            Boolean(props.allowAnyStepNavigation));

                        if (isClickable) {
                          return (
                            <li key={step.id} className="shrink-0">
                              <button
                                type="button"
                                data-testid={`compact-form-step-${step.id}`}
                                onClick={() => {
                                  setCurrentFormStepId(step.id);
                                }}
                                className="inline-flex items-center gap-1.5 rounded-full border border-gray-200 bg-white px-2.5 py-1 text-xs font-medium text-gray-700 transition-colors duration-150 ease-out hover:bg-gray-50 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:px-3"
                              >
                                {state === FormStepState.COMPLETED ? (
                                  <svg
                                    className="h-3.5 w-3.5 shrink-0 text-indigo-600"
                                    viewBox="0 0 20 20"
                                    fill="currentColor"
                                    aria-hidden="true"
                                  >
                                    <path
                                      fillRule="evenodd"
                                      d="M10 18a8 8 0 100-16 8 8 0 000 16zm3.857-9.809a.75.75 0 00-1.214-.882l-3.483 4.79-1.88-1.88a.75.75 0 10-1.06 1.061l2.5 2.5a.75.75 0 001.137-.089l4-5.5z"
                                      clipRule="evenodd"
                                    />
                                  </svg>
                                ) : (
                                  <span
                                    className="h-1.5 w-1.5 shrink-0 rounded-full bg-gray-300"
                                    aria-hidden="true"
                                  />
                                )}
                                <span className="whitespace-nowrap">
                                  {stepTitle}
                                </span>
                              </button>
                            </li>
                          );
                        }

                        if (state === FormStepState.ACTIVE) {
                          return (
                            <li key={step.id} className="shrink-0">
                              <span
                                aria-current="step"
                                data-testid={`compact-form-step-${step.id}`}
                                className="inline-flex items-center gap-1.5 rounded-full bg-indigo-50 px-2.5 py-1 text-xs font-semibold text-indigo-700 ring-1 ring-inset ring-indigo-200 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:px-3"
                              >
                                <span
                                  className="h-1.5 w-1.5 shrink-0 rounded-full bg-indigo-600"
                                  aria-hidden="true"
                                />
                                <span className="whitespace-nowrap">
                                  {stepTitle}
                                </span>
                              </span>
                            </li>
                          );
                        }

                        return (
                          <li key={step.id} className="shrink-0">
                            <span
                              data-testid={`compact-form-step-${step.id}`}
                              className="inline-flex items-center gap-1.5 rounded-full border border-gray-200 bg-gray-50 px-2.5 py-1 text-xs font-medium text-gray-500 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:px-3"
                            >
                              <span
                                className="h-1.5 w-1.5 shrink-0 rounded-full bg-gray-300"
                                aria-hidden="true"
                              />
                              <span className="whitespace-nowrap">
                                {stepTitle}
                              </span>
                            </span>
                          </li>
                        );
                      })}
                    </ol>
                  </div>
                )}
                {props.error && !serverErrorFieldName && (
                  <div className="mb-3">
                    <Alert
                      title={
                        isUnexplainedErrorMessage(props.error) ? (
                          <ErrorExplanation
                            message={props.error}
                            whatFailed={props.whatFailed}
                          />
                        ) : (
                          props.error
                        )
                      }
                      type={AlertType.DANGER}
                    />
                  </div>
                )}

                <div
                  key={currentFormStepId ?? "single"}
                  className={showsStepList ? "ou-animate-panel-in" : undefined}
                >
                  {(() => {
                    const currentStep: FormStep<T> | undefined =
                      formSteps?.find((step: FormStep<T>) => {
                        return step.id === currentFormStepId;
                      });
                    const activeColumns: number =
                      currentStep?.columns || props.showAsColumns || 1;
                    const fullRowSpan: string = `md:col-span-${activeColumns}`;
                    const visibleFields: Fields<T> = formFields.filter(
                      (field: Field<T>): boolean => {
                        return (
                          (!currentFormStepId ||
                            field.stepId === currentFormStepId) &&
                          (!field.showIf ||
                            field.showIf(refCurrentValue.current))
                        );
                      },
                    );
                    const fieldGroups: Array<Fields<T>> = [];

                    for (const field of visibleFields) {
                      const previousGroup: Fields<T> | undefined =
                        fieldGroups[fieldGroups.length - 1];
                      if (
                        field.collapsibleSection &&
                        previousGroup?.[0]?.collapsibleSection?.id ===
                          field.collapsibleSection.id
                      ) {
                        previousGroup.push(field);
                      } else {
                        fieldGroups.push([field]);
                      }
                    }

                    const renderField: (
                      field: Field<T>,
                      index: number,
                    ) => ReactElement = (
                      field: Field<T>,
                      index: number,
                    ): ReactElement => {
                      const fieldName: string = getFieldName(field);
                      return (
                        <Fragment key={fieldName}>
                          {field.sectionTitle && (
                            <div
                              className={`${fullRowSpan} mt-4 pt-5 first:mt-0 first:pt-0 border-t first:border-t-0 border-gray-200`}
                            >
                              <h3 className="text-base font-semibold text-gray-900">
                                {translateString(field.sectionTitle) ??
                                  field.sectionTitle}
                              </h3>
                              {field.sectionDescription && (
                                <p className="mt-1 text-sm text-gray-500">
                                  {typeof field.sectionDescription === "string"
                                    ? translateString(
                                        field.sectionDescription,
                                      ) ?? field.sectionDescription
                                    : field.sectionDescription}
                                </p>
                              )}
                            </div>
                          )}
                          <div
                            /*
                             * scroll-my-4: brought into view for an error,
                             * a field keeps a little room from the edge of
                             * the dialog or page it scrolls in.
                             */
                            className={
                              field.spanFullRow
                                ? `scroll-my-4 ${fullRowSpan}`
                                : "scroll-my-4"
                            }
                            ref={(element: HTMLDivElement | null): void => {
                              if (element) {
                                fieldElements.current.set(fieldName, element);
                              } else {
                                fieldElements.current.delete(fieldName);
                              }
                            }}
                          >
                            <FormField<T>
                              field={field}
                              fieldName={fieldName}
                              index={index}
                              error={
                                errors[fieldName] ||
                                (fieldName === shownServerErrorFieldName
                                  ? props.error || ""
                                  : "")
                              }
                              touched={
                                touched[fieldName] ||
                                fieldName === shownServerErrorFieldName
                              }
                              isDisabled={
                                isLoading ||
                                (isDropdownOptionsLoading &&
                                  isDropdownField(field)) ||
                                false
                              }
                              currentValues={refCurrentValue.current}
                              setFieldValue={setFieldValue}
                              setFieldTouched={touchFieldWhenLeft}
                              submitForm={submitForm}
                              disableAutofocus={props.disableAutofocus || false}
                              modelAPI={props.modelAPI}
                              setFormValues={(values: FormValues<T>) => {
                                refCurrentValue.current = values;
                                setCurrentValue(refCurrentValue.current);
                              }}
                            />
                            {field.footerElement}
                            {field.getFooterElement &&
                              field.getFooterElement(
                                refCurrentValue.current,
                                getShownFieldError(fieldName) || undefined,
                                {
                                  setValue: (value: JSONValue): void => {
                                    setFieldValueFromFooter(
                                      field,
                                      fieldName,
                                      value,
                                    );
                                  },
                                },
                              )}
                          </div>
                        </Fragment>
                      );
                    };
                    let fieldIndex: number = 0;

                    return (
                      <div
                        className={`grid md:grid-cols-${activeColumns} grid-cols-1 gap-x-4 gap-y-3`}
                      >
                        {fieldGroups.map((group: Fields<T>): ReactElement => {
                          const firstField: Field<T> = group[0]!;
                          const fields: Array<ReactElement> = group.map(
                            (field: Field<T>): ReactElement => {
                              return renderField(field, fieldIndex++);
                            },
                          );

                          if (!firstField.collapsibleSection) {
                            return fields[0]!;
                          }

                          const section: FormFieldCollapsibleSection<T> =
                            firstField.collapsibleSection;

                          /*
                           * The section's own answer, or - without one -
                           * whether a field in it that is on screen holds a
                           * value other than empty or its default.
                           */
                          const isSectionConfigured: boolean =
                            isFormSectionConfigured({
                              section: section,
                              fields: group,
                              values: refCurrentValue.current,
                            });

                          return (
                            <CollapsibleFormSection
                              key={`${section.id}-${getFieldName(firstField)}`}
                              title={section.title}
                              description={section.description}
                              sectionId={section.id}
                              isConfigured={isSectionConfigured}
                              openWhenConfigured={
                                section.openWhenConfigured !== false
                              }
                              summary={section.getSummary?.(
                                refCurrentValue.current,
                              )}
                              summaryElement={section.getSummaryElement?.(
                                refCurrentValue.current,
                              )}
                              /*
                               * What the folded header lists: the fields on
                               * screen, the set ones with what they are set
                               * to.
                               */
                              items={getFoldedFormFieldItems(
                                group,
                                refCurrentValue.current,
                                { isSectionConfigured: isSectionConfigured },
                              )}
                              listFieldsWhileFolded={Boolean(
                                section.listFieldsWhileFolded,
                              )}
                              variant={section.variant}
                              icon={section.icon}
                              hasError={group.some(
                                (field: Field<T>): boolean => {
                                  return Boolean(
                                    getShownFieldError(getFieldName(field)),
                                  );
                                },
                              )}
                              validationAttempt={validationAttempt}
                              className={fullRowSpan}
                            >
                              <div
                                className={`grid md:grid-cols-${activeColumns} grid-cols-1 gap-x-4 gap-y-3`}
                              >
                                {fields}
                              </div>
                            </CollapsibleFormSection>
                          );
                        })}

                        {/* If Summary, show Model detail  */}

                        {currentFormStepId === "summary" &&
                          (LoadedFormSummary ? (
                            <LoadedFormSummary
                              formValues={refCurrentValue.current}
                              formFields={formFields}
                              formSteps={formSteps || undefined}
                              setFieldValue={(
                                field: Field<T>,
                                value: JSONValue,
                              ): void => {
                                setFieldValueFromFooter(
                                  field,
                                  getFieldName(field),
                                  value,
                                );
                              }}
                            />
                          ) : (
                            /*
                             * Reached before the summary has loaded (a
                             * slow connection): a few lines where it will
                             * be, said to a screen reader.
                             */
                            <div
                              role="status"
                              aria-live="polite"
                              className="space-y-3"
                              data-testid="form-summary-loading"
                            >
                              <div className="h-4 w-1/3 animate-pulse rounded bg-gray-100" />
                              <div className="h-4 w-2/3 animate-pulse rounded bg-gray-100" />
                              <div className="h-4 w-1/2 animate-pulse rounded bg-gray-100" />
                              <span className="sr-only">
                                {translator.translateText("Loading content")}
                              </span>
                            </div>
                          ))}
                      </div>
                    );
                  })()}
                </div>

                {/*
                 * The footer spaces its buttons: a Button has no margin of
                 * its own (#9128).
                 */}
                <div className="flex w-full justify-end gap-3">
                  {nextButtonElement}
                  {showSubmitButton && footer.showActionButton && (
                    <div
                      className="mt-3"
                      style={{
                        width: props.maxPrimaryButtonWidth ? "100%" : " auto",
                      }}
                    >
                      <Button
                        title={submitButtonText}
                        isTitleTranslated={true}
                        dataTestId={props.submitButtonText!}
                        onClick={() => {
                          // Checks every step, and opens one with a problem.
                          submitAllSteps();
                        }}
                        id={`${props.id}-submit-button`}
                        isLoading={
                          isLoading || isDropdownOptionsLoading || false
                        }
                        buttonStyle={effectiveSubmitButtonStyle}
                        style={primaryButtonStyle}
                        shortcutHint={
                          showSubmitShortcutHint
                            ? getSubmitShortcutHint()
                            : undefined
                        }
                        isShortcutHintVisualOnly={showSubmitShortcutHint}
                        ariaKeyShortcuts={
                          showSubmitShortcutHint
                            ? getSubmitShortcutAriaKeyShortcuts()
                            : undefined
                        }
                      />
                    </div>
                  )}
                  {props.onCancel && (
                    // Level with the submit button beside it.
                    <div className="mt-3">
                      <Button
                        title={
                          translateString(
                            props.cancelButtonText || "Cancel",
                          ) as string
                        }
                        isTitleTranslated={true}
                        type={ButtonTypes.Button}
                        id={`${props.id}-cancel-button`}
                        disabled={
                          isLoading || isDropdownOptionsLoading || false
                        }
                        buttonStyle={ButtonStyleType.NORMAL}
                        onClick={() => {
                          props.onCancel?.();
                        }}
                      />
                    </div>
                  )}
                </div>
              </div>
            </div>
            {props.footer}
          </div>
        </div>
      </div>
    );
  },
);

BasicForm.displayName = "BasicForm";

export default BasicForm;
