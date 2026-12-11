import {
  ExecuteOnCallPoliciesFormValues,
  OnCallPoliciesExecution,
  OnCallPolicyExecutionFailure,
  OnCallPolicyToExecute,
  executeOnCallPolicies,
  getOnCallPoliciesToTryAgain,
} from "./ExecuteOnCallPolicies";
import { getExecuteOnCallPolicyDescription } from "./ExecuteOnCallPolicyWords";
import { getPageAsObserversField } from "./PageAsObserversField";
import { EventStanding } from "../../../Utils/EventDuration";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import ObjectID from "Common/Types/ObjectID";
import { OnCallPageRecordType } from "Common/Types/OnCallDutyPolicy/OnCallPagePassOn";
import { PluralTemplate } from "Common/Types/Translator";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { DropdownChange } from "Common/UI/Components/Dropdown/DropdownChange";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import { BasicFormHandle } from "Common/UI/Components/Forms/BasicForm";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Toast from "Common/UI/Utils/Toast";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useRef,
  useState,
} from "react";

/*
 * THE EXECUTE ON-CALL POLICY DIALOG OF A RECORD'S FEED (#13651).
 *
 * The Actions menu of an incident's, an alert's and an episode's feed opens
 * it: pick one on-call policy or several - a major incident's checkout,
 * payments and database teams at once - and Execute starts each of them
 * (executeOnCallPolicies). Its button says how many it starts: Execute
 * Policy, Execute 3 Policies.
 *
 *   - All started: the dialog closes, the feed reads again to show each
 *     run, and a toast says how many started.
 *   - Some refused: the feed still reads again, so the runs that started
 *     show. The dialog stays open with only the refused policies picked,
 *     and says which were not started and why, in the server's words, and
 *     that the others were. Execute again starts only those.
 *   - One policy picked and refused: the server's answer, as the dialog
 *     always said it.
 *
 * One dialog for the four feeds; each hands it its record.
 */

export interface ComponentProps {
  recordType: OnCallPageRecordType;
  recordId: ObjectID;
  // Where the record stands now (getEventStanding), for the description.
  standing: EventStanding | undefined;
  onClose: () => void;
  /*
   * After every Execute, whatever came of it: the feed reads again to show
   * the runs that started. Also when the server's answer was lost on the
   * way - a run may have started all the same.
   */
  onExecuted: () => void;
}

// The button, with more than one policy picked.
export const EXECUTE_ON_CALL_POLICIES_BUTTON: PluralTemplate = {
  one: "Execute {{count}} Policy",
  other: "Execute {{count}} Policies",
};

// Over the policies a run refused, when several were picked.
export const ON_CALL_POLICIES_NOT_STARTED: PluralTemplate = {
  one: "{{count}} policy was not started",
  other: "{{count}} policies were not started",
};

// Under them, when the others started.
export const OTHER_ON_CALL_POLICIES_STARTED: PluralTemplate = {
  one: "The other policy was started.",
  other: "The other {{count}} policies were started.",
};

// Once every policy picked started, as the dialog closes.
export const ON_CALL_POLICIES_STARTED: PluralTemplate = {
  one: "On-call policy started",
  other: "{{count}} on-call policies started",
};

const POLICIES_FIELD: keyof ExecuteOnCallPoliciesFormValues =
  "onCallDutyPolicies";

// The ids the picker holds: plain ids, or options a form handed over.
function getPickedPolicyIds(
  values: FormValues<ExecuteOnCallPoliciesFormValues>,
): Array<string> {
  const picked: unknown = (values as Record<string, unknown>)[POLICIES_FIELD];

  if (!Array.isArray(picked)) {
    return [];
  }

  return picked
    .map((value: unknown): string => {
      if (value && typeof value === "object" && "value" in value) {
        return String((value as DropdownOption).value);
      }

      return value === undefined || value === null ? "" : String(value);
    })
    .filter((id: string): boolean => {
      return Boolean(id);
    });
}

// The policies a run refused, named as picked, each with why.
const NotStartedPolicies: FunctionComponent<{
  failures: Array<OnCallPolicyExecutionFailure>;
  startedCount: number;
}> = (props: {
  failures: Array<OnCallPolicyExecutionFailure>;
  startedCount: number;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <Alert
      type={AlertType.DANGER}
      dataTestId="execute-on-call-policies-error"
      strongTitle={translator.translatePlural(
        ON_CALL_POLICIES_NOT_STARTED,
        props.failures.length,
      )}
      title={
        <div className="space-y-2">
          <ul className="space-y-1.5">
            {props.failures.map((failure: OnCallPolicyExecutionFailure) => {
              return (
                <li
                  key={failure.policy.id}
                  data-testid="execute-on-call-policies-failure"
                >
                  <span className="block font-medium">
                    <IsolatedText text={failure.policy.name} />
                  </span>
                  <span className="block">
                    <ErrorInSentence
                      message={failure.message}
                      showWhereToLook={true}
                    />
                  </span>
                </li>
              );
            })}
          </ul>
          {props.startedCount > 0 ? (
            <p data-testid="execute-on-call-policies-started">
              {translator.translatePlural(
                OTHER_ON_CALL_POLICIES_STARTED,
                props.startedCount,
              )}
            </p>
          ) : (
            <></>
          )}
        </div>
      }
    />
  );
};

const ExecuteOnCallPoliciesModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const formRef: MutableRefObject<BasicFormHandle | null> =
    useRef<BasicFormHandle | null>(null);

  // Each policy's name as the picker showed it, by id: what a refusal names.
  const policyNames: MutableRefObject<Map<string, string>> = useRef<
    Map<string, string>
  >(new Map<string, string>());

  const [pickedCount, setPickedCount] = useState<number>(0);
  const [isExecuting, setIsExecuting] = useState<boolean>(false);
  // One policy refused, or nothing started at all: said as the dialog always said it.
  const [error, setError] = useState<string>("");
  // Several picked and some refused: which, and how many started beside them.
  const [failures, setFailures] = useState<Array<OnCallPolicyExecutionFailure>>(
    [],
  );
  const [startedCount, setStartedCount] = useState<number>(0);

  const execute: (
    values: FormValues<ExecuteOnCallPoliciesFormValues>,
  ) => Promise<void> = async (
    values: FormValues<ExecuteOnCallPoliciesFormValues>,
  ): Promise<void> => {
    const policies: Array<OnCallPolicyToExecute> = getPickedPolicyIds(
      values,
    ).map((id: string): OnCallPolicyToExecute => {
      return { id: id, name: policyNames.current.get(id) || id };
    });

    setIsExecuting(true);
    setError("");
    setFailures([]);
    setStartedCount(0);

    let execution: OnCallPoliciesExecution;

    try {
      execution = await executeOnCallPolicies({
        recordType: props.recordType,
        recordId: props.recordId,
        policies: policies,
        isObserverPage: Boolean(
          (values as Record<string, unknown>)["isObserverPage"],
        ),
        createRun: async (run: OnCallDutyPolicyExecutionLog): Promise<void> => {
          await ModelAPI.create<OnCallDutyPolicyExecutionLog>({
            model: run,
            modelType: OnCallDutyPolicyExecutionLog,
          });
        },
        getErrorMessage: (runError: unknown): string => {
          return API.getFriendlyMessage(runError);
        },
      });
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      setIsExecuting(false);
      return;
    }

    props.onExecuted();

    if (execution.failed.length === 0) {
      Toast.success(
        translator.translatePlural(
          ON_CALL_POLICIES_STARTED,
          execution.executed.length,
        ),
        { dataTestId: "on-call-policies-started-toast" },
      );
      props.onClose();
      return;
    }

    if (policies.length === 1) {
      setError(execution.failed[0]!.message);
    } else {
      setFailures(execution.failed);
      setStartedCount(execution.executed.length);
    }

    // Only what was refused stays picked: Execute again starts only those.
    formRef.current?.setFieldValue(
      POLICIES_FIELD,
      getOnCallPoliciesToTryAgain(execution),
    );
    setIsExecuting(false);
  };

  return (
    <BasicFormModal<ExecuteOnCallPoliciesFormValues>
      name="execute-on-call-policy"
      title="Execute On-Call Policy"
      description={getExecuteOnCallPolicyDescription({
        recordType: props.recordType,
        standing: props.standing,
      })}
      modalWidth={ModalWidth.Normal}
      submitButtonText={
        pickedCount > 1
          ? translator.translatePlural(
              EXECUTE_ON_CALL_POLICIES_BUTTON,
              pickedCount,
            )
          : "Execute Policy"
      }
      isSubmitting={isExecuting}
      error={error || undefined}
      beforeFormElement={
        failures.length > 0 ? (
          <NotStartedPolicies failures={failures} startedCount={startedCount} />
        ) : undefined
      }
      formRef={formRef}
      onClose={props.onClose}
      onSubmit={(values: ExecuteOnCallPoliciesFormValues) => {
        void execute(values as FormValues<ExecuteOnCallPoliciesFormValues>);
      }}
      formProps={{
        id: "create-on-call-policy-log",
        name: "execute-on-call-policy",
        onChange: (values: FormValues<ExecuteOnCallPoliciesFormValues>) => {
          setPickedCount(getPickedPolicyIds(values).length);
        },
        fields: [
          {
            field: {
              onCallDutyPolicies: true,
            },
            title: "On-Call Policies",
            description: "Pick one or more.",
            fieldType: FormFieldSchemaType.MultiSelectDropdown,
            dropdownModal: {
              type: OnCallDutyPolicy,
              labelField: "name",
              valueField: "_id",
              /*
               * Archived policies page no one, so they are not offered
               * (OnCallDutyPolicyArchive), as Slack and Microsoft Teams
               * leave them out of their own form.
               */
              query: { isArchived: false },
            },
            required: true,
            placeholder: "Select On-Call Policies",
            onChange: (
              _value: unknown,
              _currentValues: FormValues<ExecuteOnCallPoliciesFormValues>,
              _setNewFormValues: (
                newValues: FormValues<ExecuteOnCallPoliciesFormValues>,
              ) => void,
              change?: DropdownChange,
            ) => {
              for (const option of change?.selectedOptions || []) {
                policyNames.current.set(String(option.value), option.label);
              }
            },
          },
          // Kept informed rather than asked to respond (OnCallObserverPage).
          getPageAsObserversField(),
        ],
      }}
    />
  );
};

export default ExecuteOnCallPoliciesModal;
