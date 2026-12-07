import {
  FAILED_JOB_ACTIONS_COPY,
  showFailedJobsActionToast,
} from "../FailedJobs/FailedJobActions";
import { describeServerTestSend } from "../ServerSetup/ServerTestSendButton";
import EncryptionSecretAdoptionResult from "./EncryptionSecretAdoptionResult";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import {
  getInstallationHealthActionRoute,
  getInstallationHealthActionTypedConfirmation,
  INSTALLATION_HEALTH_ACTION_DONE_WORDS,
  INSTALLATION_HEALTH_ACTION_FIELDS,
  InstallationHealthAction,
  InstallationHealthActionAnswer,
  InstallationHealthActionKind,
  isEnterpriseInstallationHealthAction,
  parseInstallationHealthActionAnswer,
  SUGGESTED_CLICKHOUSE_PRUNING,
} from "Common/Types/InstallationHealth/InstallationHealthActions";
import { JSONObject } from "Common/Types/JSON";
import { getServerTestSendSentence } from "Common/Types/ServerSetup/ServerTestSend";
import { TemplateValues, translationKey } from "Common/Types/Translator";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import TypeToConfirmDelete, {
  isTypedNameConfirmed,
} from "Common/UI/Components/DeleteConfirmation/TypeToConfirmDelete";
import OtherSystemDetails from "Common/UI/Components/ErrorMessage/OtherSystemDetails";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import Toast from "Common/UI/Utils/Toast";
import { translateText, Translator } from "Common/UI/Utils/TranslateTemplate";
import UserUtil from "Common/UI/Utils/User";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useState } from "react";

/*
 * A FIX ONEUPTIME APPLIES ITSELF, AS A BUTTON (#12802).
 *
 * Under a finding that offers one (its `action`), and on the rows of the
 * ClickHouse and PostgreSQL pages for the Enterprise Edition's kill and end
 * actions. Nothing runs on the press itself: it opens a dialog that says
 * what will happen, to what, and runs it only once the master admin
 * confirms - for a kill or an end, once they have typed what it ends. The
 * server asks for their password again when their session has not
 * confirmed it's them in the last minutes (the Admin Dashboard's API
 * client asks, and sends the request again), and records each run in
 * Instance Logs (POST /api/admin/health/actions/<kind>,
 * App/API/AdminHealthActions).
 *
 * Turning on automatic pruning opens the pruning policy instead, filled in
 * at the trigger and target OneUptime suggests, with its warning: saving
 * it is the confirmation.
 *
 * What it did is said in a toast; what failed stays in its dialog. Then
 * `onActed`, so the page checks again and a finding the fix cleared goes.
 * Adopting ENCRYPTION_SECRET says it in a dialog instead, with the stored
 * values that still do not decrypt (#13026): `onActed` once it is closed.
 */

export const INSTALLATION_HEALTH_ACTION_COPY: {
  confirmTestEmailToYou: string;
  pruningWarningTitle: string;
  pruningWarning: string;
  pruningTrigger: string;
  pruningTriggerDescription: string;
  pruningTarget: string;
  pruningTargetDescription: string;
  pruningTargetBelowTrigger: string;
} = {
  // When the page does not know the master admin's address: the server sends it to them all the same.
  confirmTestEmailToYou: translationKey(
    "Send a test email to your own address? It goes out through this server's email settings, as every email OneUptime sends does.",
  ),
  // The pruning policy's own words, as Edit capacity policy says them.
  pruningWarningTitle: translationKey(
    "Automatic pruning permanently deletes telemetry.",
  ),
  pruningWarning: translationKey(
    "When enabled, OneUptime drops the oldest eligible telemetry partitions across the cluster until capacity reaches the target. Deleted data cannot be recovered unless you have a backup.",
  ),
  pruningTrigger: translationKey("Pruning trigger (%)"),
  pruningTriggerDescription: translationKey(
    "Start pruning when physical disk usage on any ClickHouse shard or replica reaches this percentage.",
  ),
  pruningTarget: translationKey("Pruning target (%)"),
  pruningTargetDescription: translationKey(
    "Continue deleting the oldest data until every writable ClickHouse disk falls to this percentage. This must be lower than the pruning trigger.",
  ),
  pruningTargetBelowTrigger: translationKey(
    "The pruning target must be lower than the pruning trigger.",
  ),
};

const ICONS: Record<InstallationHealthActionKind, IconProp> = {
  [InstallationHealthActionKind.EnableClickhousePruning]: IconProp.Scissors,
  [InstallationHealthActionKind.SendTestEmail]: IconProp.Email,
  [InstallationHealthActionKind.RetryFailedJobs]: IconProp.Refresh,
  [InstallationHealthActionKind.RerunPendingMigrations]: IconProp.Play,
  [InstallationHealthActionKind.AdoptEncryptionSecret]: IconProp.Key,
  [InstallationHealthActionKind.KillClickhouseMutation]: IconProp.StopCircle,
  [InstallationHealthActionKind.TerminatePostgresBackend]: IconProp.StopCircle,
};

/*
 * Runs an action on the server, and answers what it did. Throws what
 * refused it: the API's error, or that the server said nothing it reads.
 */
export const postInstallationHealthAction: (data: {
  kind: InstallationHealthActionKind;
  body: JSONObject;
}) => Promise<InstallationHealthActionAnswer> = async (data: {
  kind: InstallationHealthActionKind;
  body: JSONObject;
}): Promise<InstallationHealthActionAnswer> => {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(
        new Route(getInstallationHealthActionRoute(data.kind)),
      ),
      data: data.body,
    });

  if (response instanceof HTTPErrorResponse || !response.isSuccess()) {
    throw response;
  }

  const answer: InstallationHealthActionAnswer | null =
    parseInstallationHealthActionAnswer(response.data);

  if (!answer) {
    throw new Error(
      translateText(
        INSTALLATION_HEALTH_ACTION_DONE_WORDS.notAnswered,
      ) as string,
    );
  }

  return answer;
};

// What a run did, in a toast: a fix that was done, or why nothing was needed.
export const showInstallationHealthActionDone: (data: {
  answer: InstallationHealthActionAnswer;
  translator: Translator;
}) => void = (data: {
  answer: InstallationHealthActionAnswer;
  translator: Translator;
}): void => {
  const answer: InstallationHealthActionAnswer = data.answer;

  if (answer.failedJobs) {
    showFailedJobsActionToast({
      answer: answer.failedJobs,
      translator: data.translator,
    });
    return;
  }

  if (answer.testSend) {
    Toast.success(describeServerTestSend(data.translator, answer.testSend));
    return;
  }

  if (!answer.words) {
    return;
  }

  const text: string = data.translator.translateTemplate(
    answer.words,
    answer.values,
    { setsValuesApart: true },
  );

  if (answer.isDone) {
    Toast.success(text);
  } else {
    Toast.info(text);
  }
};

/*
 * An action that cannot be taken back, drawn as one: an Enterprise kill or
 * end, and adopting ENCRYPTION_SECRET (#13026) - each asks for a typed
 * confirmation.
 */
const isIrreversible: (action: InstallationHealthAction) => boolean = (
  action: InstallationHealthAction,
): boolean => {
  return (
    isEnterpriseInstallationHealthAction(action.kind) ||
    getInstallationHealthActionTypedConfirmation(action) !== null
  );
};

// The values a confirmation is said with: the action's, and whom a test email goes to.
const getConfirmValues: (action: InstallationHealthAction) => TemplateValues = (
  action: InstallationHealthAction,
): TemplateValues => {
  const values: TemplateValues = { ...(action.values || {}) };

  if (action.kind === InstallationHealthActionKind.SendTestEmail) {
    const email: string | undefined = UserUtil.getEmail()?.toString();

    if (email) {
      values[INSTALLATION_HEALTH_ACTION_FIELDS.email] = email;
    }
  }

  return values;
};

// The sentence a confirmation asks.
export const getInstallationHealthActionQuestion: (data: {
  action: InstallationHealthAction;
  translator: Translator;
}) => string = (data: {
  action: InstallationHealthAction;
  translator: Translator;
}): string => {
  const values: TemplateValues = getConfirmValues(data.action);

  if (
    data.action.kind === InstallationHealthActionKind.SendTestEmail &&
    !values[INSTALLATION_HEALTH_ACTION_FIELDS.email]
  ) {
    return data.translator.translateTemplate(
      INSTALLATION_HEALTH_ACTION_COPY.confirmTestEmailToYou,
    );
  }

  return data.translator.translateTemplate(data.action.confirm, values, {
    setsValuesApart: true,
  });
};

interface PruningFormValues {
  triggerPercent: number;
  targetPercent: number;
}

const toPercent: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  const percent: number = Number(value);

  return Number.isFinite(percent) ? percent : null;
};

/*
 * The pruning policy, filled in at the trigger and target OneUptime
 * suggests (90% and 80%), with its warning. Saving turns automatic pruning
 * on, as Edit capacity policy on the ClickHouse page does.
 */
export const ClickhousePruningActionModal: FunctionComponent<{
  action: InstallationHealthAction;
  onClose: () => void;
  onDone: () => void;
}> = (props: {
  action: InstallationHealthAction;
  onClose: () => void;
  onDone: () => void;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [error, setError] = useState<string>("");

  const save: (values: FormValues<PruningFormValues>) => void = (
    values: FormValues<PruningFormValues>,
  ): void => {
    setIsSaving(true);
    setError("");

    postInstallationHealthAction({
      kind: InstallationHealthActionKind.EnableClickhousePruning,
      body: {
        [INSTALLATION_HEALTH_ACTION_FIELDS.triggerPercent]: toPercent(
          values.triggerPercent,
        ),
        [INSTALLATION_HEALTH_ACTION_FIELDS.targetPercent]: toPercent(
          values.targetPercent,
        ),
      },
    })
      .then((answer: InstallationHealthActionAnswer): void => {
        showInstallationHealthActionDone({
          answer: answer,
          translator: translator,
        });
        props.onDone();
      })
      .catch((err: unknown): void => {
        setError(API.getFriendlyMessage(err));
      })
      .finally((): void => {
        setIsSaving(false);
      });
  };

  return (
    <BasicFormModal<PruningFormValues>
      title={props.action.label}
      description={props.action.confirm}
      submitButtonText={props.action.label}
      submitButtonStyleType={ButtonStyleType.DANGER}
      isSubmitting={isSaving}
      error={error || undefined}
      onClose={props.onClose}
      beforeFormElement={
        <Alert
          type={AlertType.WARNING}
          strongTitle={INSTALLATION_HEALTH_ACTION_COPY.pruningWarningTitle}
          title={INSTALLATION_HEALTH_ACTION_COPY.pruningWarning}
          dataTestId="installation-health-action-pruning-warning"
        />
      }
      formProps={{
        initialValues: {
          triggerPercent: SUGGESTED_CLICKHOUSE_PRUNING.triggerPercent,
          targetPercent: SUGGESTED_CLICKHOUSE_PRUNING.targetPercent,
        },
        fields: [
          {
            field: { triggerPercent: true },
            title: INSTALLATION_HEALTH_ACTION_COPY.pruningTrigger,
            description:
              INSTALLATION_HEALTH_ACTION_COPY.pruningTriggerDescription,
            fieldType: FormFieldSchemaType.PositiveNumber,
            required: true,
            validation: { minValue: 1, maxValue: 100 },
          },
          {
            field: { targetPercent: true },
            title: INSTALLATION_HEALTH_ACTION_COPY.pruningTarget,
            description:
              INSTALLATION_HEALTH_ACTION_COPY.pruningTargetDescription,
            fieldType: FormFieldSchemaType.PositiveNumber,
            required: true,
            validation: { minValue: 1, maxValue: 100 },
            customValidation: (
              values: FormValues<PruningFormValues>,
            ): string | null => {
              const trigger: number | null = toPercent(values.triggerPercent);
              const target: number | null = toPercent(values.targetPercent);

              return trigger !== null && target !== null && target >= trigger
                ? (translateText(
                    INSTALLATION_HEALTH_ACTION_COPY.pruningTargetBelowTrigger,
                  ) as string)
                : null;
            },
          },
        ],
      }}
      onSubmit={save}
    />
  );
};

/*
 * Asks before an action runs: what it does, to what. A kill or an end -
 * the Enterprise Edition's - waits until what it ends is typed, and
 * adopting ENCRYPTION_SECRET until "adopt" is (#13026). `onDone` is given
 * what the server answered.
 */
export const InstallationHealthActionConfirm: FunctionComponent<{
  action: InstallationHealthAction;
  onClose: () => void;
  onDone: (answer: InstallationHealthActionAnswer) => void;
}> = (props: {
  action: InstallationHealthAction;
  onClose: () => void;
  onDone: (answer: InstallationHealthActionAnswer) => void;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const action: InstallationHealthAction = props.action;
  const [isRunning, setIsRunning] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  // What the provider said when it refused a test email, folded under Details.
  const [errorDetails, setErrorDetails] = useState<string | null>(null);
  const [typed, setTyped] = useState<string>("");

  const typedConfirmation: string | null =
    getInstallationHealthActionTypedConfirmation(action);
  const isTyped: boolean =
    typedConfirmation === null ||
    isTypedNameConfirmed({ typed: typed, name: typedConfirmation });

  const run: () => void = (): void => {
    if (!isTyped || isRunning) {
      return;
    }

    setIsRunning(true);
    setError("");
    setErrorDetails(null);

    postInstallationHealthAction({
      kind: action.kind,
      body: { ...(action.values || {}) },
    })
      .then((answer: InstallationHealthActionAnswer): void => {
        // A test email that did not go out: what happened, in the dialog.
        if (answer.testSend && !answer.isDone) {
          setError(describeServerTestSend(translator, answer.testSend));
          setErrorDetails(
            getServerTestSendSentence(answer.testSend).details || null,
          );
          return;
        }

        // Adopting ENCRYPTION_SECRET: its own dialog says what it did (#13026).
        if (!answer.adoption) {
          showInstallationHealthActionDone({
            answer: answer,
            translator: translator,
          });
        }

        props.onDone(answer);
      })
      .catch((err: unknown): void => {
        setError(API.getFriendlyMessage(err));
      })
      .finally((): void => {
        setIsRunning(false);
      });
  };

  return (
    <ConfirmModal
      title={action.label}
      description={getInstallationHealthActionQuestion({
        action: action,
        translator: translator,
      })}
      submitButtonText={action.label}
      submitButtonType={
        isIrreversible(action)
          ? ButtonStyleType.DANGER
          : ButtonStyleType.PRIMARY
      }
      isLoading={isRunning}
      disableSubmitButton={!isTyped}
      error={error || undefined}
      errorWhatFailed={
        action.kind === InstallationHealthActionKind.SendTestEmail
          ? translator.translateText(
              INSTALLATION_HEALTH_ACTION_DONE_WORDS.testEmailNotSent,
            )
          : action.kind === InstallationHealthActionKind.RetryFailedJobs
            ? translator.translateText(FAILED_JOB_ACTIONS_COPY.notRetried)
            : undefined
      }
      onClose={props.onClose}
      onSubmit={run}
    >
      {typedConfirmation !== null || errorDetails ? (
        <div className="space-y-3">
          {typedConfirmation !== null ? (
            <TypeToConfirmDelete
              name={typedConfirmation}
              value={typed}
              onChange={setTyped}
              onConfirm={run}
            />
          ) : (
            <></>
          )}
          {errorDetails ? (
            <OtherSystemDetails
              details={errorDetails}
              className=""
              dataTestId="installation-health-action-details"
            />
          ) : (
            <></>
          )}
        </div>
      ) : undefined}
    </ConfirmModal>
  );
};

/*
 * The button of an action, and the dialog it opens. `onActed` once it ran:
 * the page checks again - for Adopt ENCRYPTION_SECRET, once what it found
 * is closed.
 */
const InstallationHealthActionButton: FunctionComponent<{
  action: InstallationHealthAction;
  onActed?: (() => void) | undefined;
  dataTestId?: string | undefined;
}> = (props: {
  action: InstallationHealthAction;
  onActed?: (() => void) | undefined;
  dataTestId?: string | undefined;
}): ReactElement => {
  const [isOpen, setIsOpen] = useState<boolean>(false);
  // What adopting ENCRYPTION_SECRET answered, shown until it is closed (#13026).
  const [adopted, setAdopted] = useState<InstallationHealthActionAnswer | null>(
    null,
  );
  const action: InstallationHealthAction = props.action;

  const close: () => void = (): void => {
    setIsOpen(false);
  };

  const done: (answer?: InstallationHealthActionAnswer) => void = (
    answer?: InstallationHealthActionAnswer,
  ): void => {
    setIsOpen(false);

    if (answer?.adoption) {
      setAdopted(answer);
      return;
    }

    props.onActed?.();
  };

  return (
    <>
      <Button
        title={action.label}
        icon={ICONS[action.kind]}
        buttonStyle={
          isIrreversible(action)
            ? ButtonStyleType.DANGER_OUTLINE
            : ButtonStyleType.NORMAL
        }
        buttonSize={ButtonSize.Small}
        dataTestId={
          props.dataTestId || `installation-health-action-${action.kind}`
        }
        onClick={(): void => {
          setIsOpen(true);
        }}
      />
      {isOpen &&
      action.kind === InstallationHealthActionKind.EnableClickhousePruning ? (
        <ClickhousePruningActionModal
          action={action}
          onClose={close}
          onDone={done}
        />
      ) : isOpen ? (
        <InstallationHealthActionConfirm
          action={action}
          onClose={close}
          onDone={done}
        />
      ) : (
        <></>
      )}
      {adopted?.adoption ? (
        <EncryptionSecretAdoptionResult
          title={action.label}
          answer={adopted}
          adoption={adopted.adoption}
          onClose={(): void => {
            setAdopted(null);
            props.onActed?.();
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default InstallationHealthActionButton;
