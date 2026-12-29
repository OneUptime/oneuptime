import React, {
  FunctionComponent,
  ReactElement,
  useRef,
  useState,
} from "react";
import SecurityEventConnection from "Common/Models/DatabaseModels/SecurityEventConnection";
import HashedString from "Common/Types/HashedString";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";
import { SecurityConnectorTestReport } from "Common/Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import {
  AWS_SIGN_IN_METHOD_KEY,
  ConnectorAlertingOnlyControl,
  ConnectorField,
  ConnectorFieldOption,
  ConnectorSettingChoice,
  SecurityEventConnectorCatalog,
  SecurityEventConnectorCategories,
  SecurityEventConnectorCategory,
  SecurityEventConnectorDefinition,
  SecurityEventConnectorField,
  areSecurityEventConnectorAlertsPushed,
  getAskedConnectorSecrets,
  getSecurityEventConnectorDefinition,
  isConnectorFieldAsked,
} from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider, {
  isSecurityEventConnectorProvider,
} from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import { CardSelectOptionGroup } from "Common/UI/Components/CardSelect/CardSelect";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import CheckboxElement from "Common/UI/Components/Checkbox/Checkbox";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import Field, {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { credentialOnEdit } from "Common/UI/Components/Forms/Utils/SavedCredentialField";
import { FormStep } from "Common/UI/Components/Forms/Types/FormStep";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import { RadioButton } from "Common/UI/Components/RadioButtons/GroupRadioButtons";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  AwsRoleSetupAnswer,
  getAwsSecurityHubFieldError,
  getAwsSecurityHubFieldFooter,
  isAwsSignInAsked,
  useAwsSecurityHubRoleSetup,
} from "./AwsSecurityHubSignIn";
import {
  InlineConnectionTest,
  connectionTestSettingsKey,
  runConnectionTestRequest,
} from "./ConnectionTestModal";
import {
  SECURITY_EVENT_CONNECTION_TEST_ROUTE,
  connectorDocsUrl,
} from "./SecurityEventConnectionDiagnosticsUtil";
import ConnectorFieldChoicesInput, {
  connectorFieldChoicesWaitingReason,
} from "./ConnectorFieldChoicesInput";
import {
  Translator,
  formatList,
  translatableTerm,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import SavedCredentials from "Common/Utils/SavedCredentials";

export const PROVIDER_STEP_ID: string = "provider";
export const CONNECTION_STEP_ID: string = "connection";
export const CREDENTIALS_STEP_ID: string = "credentials";
export const POLLING_STEP_ID: string = "polling";
/*
 * The last step of a product that sends its alerts (alertsArePushed,
 * CrowdSec, #11158), in place of Polling: it is never polled, so the step
 * asks its name, which of its alerts open cases and its own options, with
 * no poll interval.
 */
export const ALERTS_STEP_ID: string = "alerts";

/*
 * The last step's settings most people leave as they are - a description,
 * how often to poll and whether polling is on - folded under More fields,
 * so the step asks first for the connection's name and what it imports and
 * opens. Folded, the line still names each one set otherwise ("Enabled:
 * Off" on a paused connection).
 */
const pollingAdvancedSection: FormFieldCollapsibleSection<JSONObject> =
  getAdvancedFormSection<JSONObject>();

// The Alerts step's: a description, and whether the connection opens cases.
const alertsAdvancedSection: FormFieldCollapsibleSection<JSONObject> =
  getAdvancedFormSection<JSONObject>();

/*
 * The last step a form walks, and what it holds: Polling for a product
 * OneUptime polls, Alerts for one that sends its alerts. A create form
 * holds both, each shown while its kind of product is picked; an edit
 * form, the one its provider's.
 */
export interface LastFormStep {
  id: string;
  isForPushedAlerts: boolean;
}

export const POLLING_LAST_STEP: LastFormStep = {
  id: POLLING_STEP_ID,
  isForPushedAlerts: false,
};

export const ALERTS_LAST_STEP: LastFormStep = {
  id: ALERTS_STEP_ID,
  isForPushedAlerts: true,
};

export function getLastFormSteps(
  lockedProvider: string | undefined,
): Array<LastFormStep> {
  if (!getSecurityEventConnectorDefinition(lockedProvider)) {
    return [POLLING_LAST_STEP, ALERTS_LAST_STEP];
  }

  return areSecurityEventConnectorAlertsPushed(lockedProvider)
    ? [ALERTS_LAST_STEP]
    : [POLLING_LAST_STEP];
}

/*
 * The product's settings most people leave as they are
 * (ConnectorField.isAdvanced: a Microsoft connection's Cloud, which is the
 * public cloud for nearly every tenant), folded under More fields at the end
 * of the Connection step, after what the product cannot be reached without.
 * Folded, the line names a value set otherwise ("Cloud: Azure Government
 * (US)").
 */
const connectionAdvancedSection: FormFieldCollapsibleSection<JSONObject> =
  getAdvancedFormSection<JSONObject>();

/*
 * The credentials most people never give (ConnectorField.isAdvanced on a
 * secret: CrowdSec's CA certificate, and a machine's client certificate and
 * key in place of its password, #11517), folded under More fields after
 * the ones a product cannot be reached without - each with its Remove the
 * stored toggle beside it.
 */
const credentialsAdvancedSection: FormFieldCollapsibleSection<JSONObject> =
  getAdvancedFormSection<JSONObject>();

/*
 * A setting as the Connection step asks it. One that is folded with some
 * choices of another setting only (isAdvancedWhen) is asked at two places,
 * each with its own choices: under More fields with those, and where it
 * stands with the others.
 */
function getPlacesOfField(
  definition: SecurityEventConnectorDefinition,
  field: SecurityEventConnectorField,
): Array<SecurityEventConnectorField> {
  const folded: ConnectorSettingChoice | undefined = field.isAdvancedWhen;

  if (!folded) {
    return [field];
  }

  const choices: Array<ConnectorFieldOption> =
    definition.configFields.find((candidate: ConnectorField): boolean => {
      return candidate.key === folded.key;
    })?.options || [];

  return [
    {
      ...field,
      showWhen: {
        key: folded.key,
        values: choices
          .map((choice: ConnectorFieldOption): string => {
            return choice.value;
          })
          .filter((value: string): boolean => {
            return !folded.values.includes(value);
          }),
      },
    },
    { ...field, isAdvanced: true, showWhen: folded },
  ];
}

/*
 * A provider's settings in the order the Connection step asks them: its own
 * options (isOption) go to the last step, and what is folded under More
 * fields (isAdvanced) comes after everything else.
 */
export function getConnectionStepFields(
  definition: SecurityEventConnectorDefinition,
): Array<SecurityEventConnectorField> {
  const settings: Array<SecurityEventConnectorField> = definition.configFields
    .filter((field: ConnectorField): boolean => {
      return !field.isOption && !field.choicesFromProvider;
    })
    .flatMap(
      (
        field: SecurityEventConnectorField,
      ): Array<SecurityEventConnectorField> => {
        return getPlacesOfField(definition, field);
      },
    );

  return [
    ...settings.filter((field: ConnectorField): boolean => {
      return !field.isAdvanced;
    }),
    ...settings.filter((field: ConnectorField): boolean => {
      return Boolean(field.isAdvanced);
    }),
  ];
}

/*
 * A provider's settings picked from what its credentials read
 * (ConnectorField.choicesFromProvider): asked on the Credentials step,
 * after the credentials, as pickers of what the product offers.
 */
export function getProviderChoiceFields(
  definition: SecurityEventConnectorDefinition,
): Array<ConnectorField> {
  return definition.configFields.filter((field: ConnectorField): boolean => {
    return Boolean(field.choicesFromProvider) && !field.isOption;
  });
}

/*
 * Whether the Connection step has anything to ask of a provider. Cloudflare's
 * settings are all picked from what its token reads, after the credentials,
 * so its form goes from the provider to the credentials.
 */
export function hasConnectionStep(
  definition: SecurityEventConnectorDefinition | undefined,
): boolean {
  return !definition || getConnectionStepFields(definition).length > 0;
}

/*
 * Every provider's fields live in ONE form and are shown or hidden by the
 * selected provider. Several providers share field keys (tenantId,
 * clientId, clientSecret...), so the form name is namespaced per provider
 * to keep values, validation and initial defaults from bleeding across a
 * provider switch. The submit mapping strips the namespace again.
 */
export function configFieldName(provider: string, key: string): string {
  return `${provider}__config__${key}`;
}

export function secretFieldName(provider: string, key: string): string {
  return `${provider}__secret__${key}`;
}

/*
 * The "Remove the stored {title}" toggle an OPTIONAL secret gets on edit. A
 * blank password input has to keep meaning "unchanged" (stored secrets are
 * never read back, so the input always starts empty), which leaves no way
 * to delete a value; switching AWS from temporary to long-lived keys, or
 * Splunk from a token to a username and password, needs exactly that.
 */
export function removeSecretFieldName(provider: string, key: string): string {
  return `${provider}__removeSecret__${key}`;
}

export const TEST_SETTINGS_FIELD_NAME: string = "testTheseSettings";

export interface SecurityEventConnectionFormSubmission {
  provider: SecurityEventConnectorProvider;
  name: string;
  description: string | undefined;
  config: JSONObject;
  /*
   * Only the secret fields the user acted on: the typed value, or null for
   * an optional secret whose Remove toggle is on (the API deletes a key
   * sent as null and keeps any key that is absent or "").
   */
  secrets: JSONObject;
  isEnabled: boolean;
  pollIntervalInMinutes: number;
  alertingOnly: boolean;
  /*
   * The least severity of an imported alert that opens a security case, or
   * "" for never (the alerts are imported as events only).
   */
  caseMinimumSeverity: string;
}

/*
 * The case threshold as the form offers it. "Never" stands for the empty
 * value the connection stores: a dropdown cannot hold an empty choice.
 */
export const CASE_SEVERITY_NEVER: string = "Never";

export const CASE_SEVERITY_CHOICES: Array<string> = [
  "Critical",
  "High",
  "Medium",
  "Low",
  CASE_SEVERITY_NEVER,
];

// Whole labels, each looked up on its own.
const CASE_SEVERITY_LABELS: Record<string, string> = {
  Critical: translationKey("Critical only"),
  High: translationKey("High and above"),
  Medium: translationKey("Medium and above"),
  Low: translationKey("Low and above"),
  [CASE_SEVERITY_NEVER]: translationKey("Never - import as events only"),
};

export function readCaseSeverityChoice(value: JSONValue | undefined): string {
  const choice: string = readString(value);

  if (!choice || choice === CASE_SEVERITY_NEVER) {
    return "";
  }

  return CASE_SEVERITY_CHOICES.includes(choice) ? choice : "High";
}

function readString(value: JSONValue | undefined): string {
  if (value === null || value === undefined) {
    return "";
  }

  // BasicForm wraps Password values in HashedString before submit.
  if (value instanceof HashedString) {
    return value.toString();
  }

  if (typeof value === "object" && "value" in (value as JSONObject)) {
    // A Dropdown value that has not been unwrapped yet ({ label, value }).
    return readString((value as JSONObject)["value"]);
  }

  return String(value).trim();
}

/*
 * A "json" field (a Google Cloud service-account key) is stored as the text
 * that was pasted: never parsed, never HashedString-wrapped (BasicForm wraps
 * only Password fields) and never trimmed, so the key reaches the secrets
 * blob byte for byte, newlines included. Whitespace alone still counts as
 * blank, which on edit means "keep the stored value".
 */
function readJsonText(value: JSONValue | undefined): string {
  if (value === null || value === undefined) {
    return "";
  }

  if (value instanceof HashedString) {
    return readJsonText(value.toString());
  }

  if (typeof value === "string") {
    return value.trim() === "" ? "" : value;
  }

  /*
   * The code editor only ever hands back text; a parsed document from any
   * other caller is sent as its JSON text rather than as an object the
   * scalar-only secrets blob would reject.
   */
  return JSON.stringify(value);
}

function readFieldText(
  field: ConnectorField,
  value: JSONValue | undefined,
): string {
  return field.type === "json" ? readJsonText(value) : readString(value);
}

function readConfigValue(
  field: ConnectorField,
  raw: JSONValue | undefined,
): JSONValue | undefined {
  if (field.type === "toggle") {
    return raw === true;
  }

  const text: string = readFieldText(field, raw);

  if (text === "") {
    return undefined;
  }

  if (field.type === "number") {
    const parsed: number = Number(text);
    return Number.isFinite(parsed) ? parsed : undefined;
  }

  return text;
}

/*
 * A choice whose options say what each means is drawn as cards, so they are
 * compared before one is picked: how an AWS connection signs in.
 */
function isDrawnAsCards(field: ConnectorField): boolean {
  return (
    field.type === "dropdown" &&
    (field.options || []).some((option: ConnectorFieldOption): boolean => {
      return Boolean(option.description);
    })
  );
}

/*
 * A provider's settings as the form holds them, by the keys they are stored
 * with - those the form does not ask for now included.
 */
function heldConfig(
  definition: SecurityEventConnectorDefinition,
  values: JSONObject,
): JSONObject {
  const config: JSONObject = {};

  for (const field of definition.configFields) {
    const value: JSONValue | undefined = readConfigValue(
      field,
      values[configFieldName(definition.provider, field.key)] as
        | JSONValue
        | undefined,
    );

    if (value !== undefined) {
      config[field.key] = value;
    }
  }

  return config;
}

/*
 * Whether the form has anything to ask on its Credentials step: not of a
 * connection that signs in to AWS as the server OneUptime runs on, which has
 * no credentials. Its test is on the Connection step instead.
 */
export function hasCredentialsStep(
  definition: SecurityEventConnectorDefinition | undefined,
  values: JSONObject,
): boolean {
  return (
    !definition ||
    getProviderChoiceFields(definition).length > 0 ||
    getAskedConnectorSecrets({
      definition,
      config: heldConfig(definition, values),
    }).length > 0
  );
}

/*
 * Turn the namespaced form values into what the API stores. Unknown keys
 * are never forwarded: the server rejects config keys the catalog does
 * not list, and a stale value from a previously selected provider would
 * otherwise fail the save with a confusing message. Nor is what was typed
 * before another choice put its field away (showWhen).
 *
 * A choice of cards left at its default is not written down either, unless
 * the saved connection (savedConfig) says it: a connection made before there
 * was the choice does not say it, and opening its form changes nothing of it.
 */
export function readSecurityEventConnectionForm(
  values: JSONObject,
  providerOverride?: string | undefined,
  savedConfig?: JSONObject | undefined,
): SecurityEventConnectionFormSubmission {
  const provider: string = providerOverride || readString(values["provider"]);
  const definition: SecurityEventConnectorDefinition | undefined =
    getSecurityEventConnectorDefinition(provider);

  if (!definition || !isSecurityEventConnectorProvider(provider)) {
    throw new Error("Choose a provider before saving.");
  }

  const held: JSONObject = heldConfig(definition, values);
  const config: JSONObject = {};

  for (const field of definition.configFields) {
    const isUnsaidDefault: boolean =
      isDrawnAsCards(field) &&
      held[field.key] === field.defaultValue &&
      savedConfig?.[field.key] === undefined;

    if (
      held[field.key] !== undefined &&
      !isUnsaidDefault &&
      isConnectorFieldAsked({ definition, field, config: held })
    ) {
      config[field.key] = held[field.key];
    }
  }

  const secrets: JSONObject = {};

  for (const field of getAskedConnectorSecrets({ definition, config })) {
    /*
     * Removal wins over anything typed in the input: the toggle is the
     * explicit instruction. A required secret can never be removed, so a
     * stray toggle value for one is ignored rather than sent.
     */
    if (
      !field.required &&
      values[removeSecretFieldName(provider, field.key)] === true
    ) {
      secrets[field.key] = null;
      continue;
    }

    const value: string = readFieldText(
      field,
      values[secretFieldName(provider, field.key)] as JSONValue | undefined,
    );

    if (value !== "") {
      secrets[field.key] = value;
    }
  }

  const interval: number = Number(readString(values["pollIntervalInMinutes"]));

  return {
    provider,
    name: readString(values["name"]),
    description: readString(values["description"]) || undefined,
    config,
    secrets,
    isEnabled: values["isEnabled"] !== false,
    pollIntervalInMinutes: Number.isFinite(interval)
      ? interval
      : definition.defaultPollIntervalInMinutes,
    alertingOnly: values["alertingOnly"] !== false,
    /*
     * A provider that imports no alerts opens no case from its records, and
     * its form does not ask: it stores never.
     */
    caseMinimumSeverity: definition.importsNoAlerts
      ? ""
      : readCaseSeverityChoice(values["caseMinimumSeverity"]),
  };
}

/*
 * A new connection has nothing stored to remove; the create form never
 * shows the Remove toggles, and this keeps a null out of a create body even
 * if one were set.
 */
function withoutRemovedSecrets(secrets: JSONObject): JSONObject {
  const kept: JSONObject = {};

  for (const key of Object.keys(secrets)) {
    const value: JSONValue | undefined = secrets[key];

    if (value !== null && value !== undefined) {
      kept[key] = value;
    }
  }

  return kept;
}

/*
 * Whether the form reads another address than the saved connection does: its
 * credentials are asked for again there.
 */
export function isConnectionMoved(data: {
  values: JSONObject;
  connection?: SecurityEventConnection | undefined;
}): boolean {
  if (!data.connection?.id) {
    return false;
  }

  return SavedCredentials.isMoved({
    tableName: "SecurityEventConnection",
    saved: data.connection.config || {},
    changed: readSecurityEventConnectionForm(
      data.values,
      data.connection.provider,
      data.connection.config,
    ).config,
  });
}

/*
 * The body for POST /security-event-connection/test. Unsaved settings on
 * create; on edit the connection id plus the edits, so blank secrets keep
 * the stored values and a secret sent as null is tested as removed (the API
 * overlays secrets with the same rule the save uses). The edit body carries
 * alertingOnly too: it is part of what is tested (Google SecOps counts the
 * other Data to import choice against it), and the API compares it with the
 * stored value to decide whether the test describes the saved settings and
 * belongs in run history.
 */
export function securityEventConnectionTestBody(data: {
  values: JSONObject;
  connection?: SecurityEventConnection | undefined;
  credentialsOnly?: boolean | undefined;
}): JSONObject {
  const provider: string | undefined = data.connection?.provider;
  const submission: SecurityEventConnectionFormSubmission =
    readSecurityEventConnectionForm(
      data.values,
      provider,
      data.connection?.config,
    );

  if (data.connection?.id) {
    const body: JSONObject = {
      connectionId: data.connection.id.toString(),
      secrets: submission.secrets,
    };

    if (!data.credentialsOnly) {
      body["config"] = submission.config;
      body["alertingOnly"] = submission.alertingOnly;
    }

    return body;
  }

  return {
    provider: submission.provider,
    config: submission.config,
    secrets: withoutRemovedSecrets(submission.secrets),
    alertingOnly: submission.alertingOnly,
  };
}

export function securityEventConnectionUpdatePayload(
  submission: SecurityEventConnectionFormSubmission,
  credentialsOnly: boolean,
): JSONObject {
  if (credentialsOnly) {
    return { secrets: JSON.stringify(submission.secrets) };
  }

  return {
    name: submission.name,
    description: submission.description || "",
    config: submission.config,
    isEnabled: submission.isEnabled,
    pollIntervalInMinutes: submission.pollIntervalInMinutes,
    alertingOnly: submission.alertingOnly,
    caseMinimumSeverity: submission.caseMinimumSeverity,
    /*
     * A blank credential step means "keep what is stored"; a removal (null)
     * is a change, so it is sent like a typed value.
     */
    ...(Object.keys(submission.secrets).length > 0
      ? { secrets: JSON.stringify(submission.secrets) }
      : {}),
  };
}

export function fieldTypeFor(field: ConnectorField): FormFieldSchemaType {
  switch (field.type) {
    case "url":
      return FormFieldSchemaType.URL;
    case "password":
      return FormFieldSchemaType.Password;
    case "number":
      return FormFieldSchemaType.Number;
    case "toggle":
      return FormFieldSchemaType.Toggle;
    case "dropdown":
      return FormFieldSchemaType.Dropdown;
    case "json":
      return FormFieldSchemaType.JSON;
    case "pem":
      return FormFieldSchemaType.LongText;
    default:
      return FormFieldSchemaType.Text;
  }
}

/*
 * A secret is a masked input unless the catalog says it is a JSON document
 * or a PEM. A service-account key pasted into a single-line password input
 * would lose its JSON syntax check and be an unreadable 2 KB masked blob;
 * the code editor checks the syntax before the step can be left. A
 * certificate or a key in PEM is lines of text: a box of several lines
 * keeps them (CrowdSec's CA certificate, a machine's client certificate and
 * key, #11517), and the server checks them before they are saved.
 */
export function secretFieldTypeFor(field: ConnectorField): FormFieldSchemaType {
  if (field.type === "json") {
    return FormFieldSchemaType.JSON;
  }

  return field.type === "pem"
    ? FormFieldSchemaType.LongText
    : FormFieldSchemaType.Password;
}

export const CONNECTION_TEST_CHOOSE_PROVIDER_MESSAGE: string = translationKey(
  "Choose a provider before testing.",
);

/*
 * "Paste the Service account JSON to test these settings before saving..."
 * A create form has no stored credential to fall back on, so a test without
 * a required secret could only fail on a message about a missing value.
 */
export function connectionTestNeedsSecretsMessage(
  fields: Array<ConnectorField>,
  translator?: Translator | undefined,
): string {
  const paste: boolean = fields.every((field: ConnectorField): boolean => {
    return field.type === "json";
  });
  const titles: Array<string> = fields.map((field: ConnectorField): string => {
    return field.title;
  });

  if (translator) {
    const named: Array<string> = titles.map((title: string): string => {
      return translator.translateTerm(title);
    });
    const names: string =
      named.length > 1
        ? translator.translateTemplate("{{items}} and {{last}}", {
            items: formatList(named.slice(0, -1), translator),
            last: named[named.length - 1] || "",
          })
        : named.join("");

    // The verb is part of each sentence, so a language words each its own way.
    return translator.translateTemplate(
      paste
        ? "Paste the {{fields}} to test these settings before saving. A saved connection can be tested from its row's Test connection action."
        : "Enter the {{fields}} to test these settings before saving. A saved connection can be tested from its row's Test connection action.",
      { fields: names },
    );
  }

  const names: string =
    titles.length > 1
      ? `${titles.slice(0, -1).join(", ")} and ${titles[titles.length - 1]}`
      : titles.join("");

  return `${paste ? "Paste" : "Enter"} the ${names} to test these settings before saving. A saved connection can be tested from its row's Test connection action.`;
}

/*
 * Whether a saved connection keeps a credential, so that a blank input keeps
 * it. One that signed in to AWS as the server keeps none, and is asked for
 * its access key as a new one is.
 */
export function isSecretStored(data: {
  definition: SecurityEventConnectorDefinition;
  field: SecurityEventConnectorField;
  connection?: SecurityEventConnection | undefined;
}): boolean {
  return (
    Boolean(data.connection?.id) &&
    isConnectorFieldAsked({
      definition: data.definition,
      field: data.field,
      config: data.connection?.config,
    })
  );
}

/*
 * Why "Test these settings" cannot run yet, or undefined when it can. A saved
 * connection is tested with its stored secrets, so a blank input there is
 * missing only at another address, or where nothing is stored.
 */
export function connectionTestDisabledReason(data: {
  values: JSONObject;
  connection?: SecurityEventConnection | undefined;
  // The form holds the credentials alone, so the address is the saved one.
  credentialsOnly?: boolean | undefined;
  // With one, the reason is in the reader's language.
  translator?: Translator | undefined;
}): string | undefined {
  const provider: string =
    data.connection?.provider || readString(data.values["provider"]);
  const definition: SecurityEventConnectorDefinition | undefined =
    getSecurityEventConnectorDefinition(provider);

  if (!definition) {
    return data.translator
      ? data.translator.translateText(CONNECTION_TEST_CHOOSE_PROVIDER_MESSAGE)
      : CONNECTION_TEST_CHOOSE_PROVIDER_MESSAGE;
  }

  const isStoredUsed: boolean =
    Boolean(data.credentialsOnly) || !isConnectionMoved(data);
  const held: JSONObject = heldConfig(definition, data.values);

  const missing: Array<ConnectorField> = [
    /*
     * Beside the settings themselves, where a connection has no credentials:
     * the step before has checked them for every other test.
     */
    ...(hasCredentialsStep(definition, data.values)
      ? []
      : getConnectionStepFields(definition).filter(
          (field: SecurityEventConnectorField): boolean => {
            return (
              field.required &&
              held[field.key] === undefined &&
              isConnectorFieldAsked({ definition, field, config: held })
            );
          },
        )),
    ...getAskedConnectorSecrets({ definition, config: held }).filter(
      (field: SecurityEventConnectorField): boolean => {
        return (
          field.required &&
          !(
            isStoredUsed &&
            isSecretStored({ definition, field, connection: data.connection })
          ) &&
          readFieldText(
            field,
            data.values[secretFieldName(definition.provider, field.key)] as
              | JSONValue
              | undefined,
          ) === ""
        );
      },
    ),
  ];

  return missing.length > 0
    ? connectionTestNeedsSecretsMessage(missing, data.translator)
    : undefined;
}

export interface AlertingOnlyControlInputProps {
  provider: string;
  control: ConnectorAlertingOnlyControl;
  alertingOnly: boolean;
  fieldProps: CustomElementProps;
}

/*
 * The catalog's two-option presentation of alertingOnly, e.g. Google SecOps'
 * Data to import: the alerting records are a fixed, checked option (the
 * provider always returns them) and the second option adds the rest.
 * Checking it stores alertingOnly=false, so the value the form holds is the
 * same boolean the generic toggle stores, only presented in the provider's
 * own words.
 */
export const AlertingOnlyControlInput: FunctionComponent<
  AlertingOnlyControlInputProps
> = (props: AlertingOnlyControlInputProps): ReactElement => {
  const includeNonAlerting: boolean = !props.alertingOnly;

  return (
    <div aria-label={props.control.title} className="space-y-3" role="group">
      <CheckboxElement
        ariaLabel={props.control.alertingLabel}
        dataTestId={`${props.provider}-alerting-checkbox`}
        disabled={true}
        hoverText={props.control.alertingHint}
        initialValue={true}
        readOnly={true}
        title={props.control.alertingLabel}
        value={true}
      />
      <CheckboxElement
        ariaLabel={props.control.nonAlertingLabel}
        dataTestId={`${props.provider}-non-alerting-checkbox`}
        error={props.fieldProps.error}
        initialValue={includeNonAlerting}
        onBlur={props.fieldProps.onBlur}
        onChange={(checked: boolean): void => {
          props.fieldProps.onChange?.(!checked);
        }}
        tabIndex={props.fieldProps.tabIndex}
        title={props.control.nonAlertingLabel}
        value={includeNonAlerting}
      />
    </div>
  );
};

export function providerCardOptions(): Array<CardSelectOptionGroup> {
  return SecurityEventConnectorCategories.map(
    (category: SecurityEventConnectorCategory): CardSelectOptionGroup => {
      return {
        label: category,
        options: SecurityEventConnectorCatalog.filter(
          (definition: SecurityEventConnectorDefinition): boolean => {
            return definition.category === category;
          },
        ).map((definition: SecurityEventConnectorDefinition) => {
          return {
            value: definition.provider,
            title: definition.title,
            description: definition.description,
            icon: definition.icon,
            logo: definition.logo,
            keywords: [definition.vendorName, definition.productName],
          };
        }),
      };
    },
  ).filter((group: CardSelectOptionGroup): boolean => {
    return group.options.length > 0;
  });
}

interface InlineSettingsTestProps {
  values: JSONObject;
  connection?: SecurityEventConnection | undefined;
  credentialsOnly?: boolean | undefined;
}

/*
 * Wires the shared inline tester to this form's values: the body is built
 * from whatever the form holds at the moment the button is pressed.
 */
const InlineSettingsTest: FunctionComponent<InlineSettingsTestProps> = (
  props: InlineSettingsTestProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const valuesRef: React.MutableRefObject<JSONObject> = useRef<JSONObject>(
    props.values,
  );
  valuesRef.current = props.values;

  const provider: string =
    props.connection?.provider || readString(props.values["provider"]);
  const definition: SecurityEventConnectorDefinition | undefined =
    getSecurityEventConnectorDefinition(provider);

  /*
   * The report is only shown while the form still holds the values it was
   * tested with; editing a key after a green result hides that result.
   */
  const settingsKey: string = connectionTestSettingsKey((): JSONObject => {
    return securityEventConnectionTestBody({
      values: props.values,
      connection: props.connection,
      credentialsOnly: props.credentialsOnly,
    });
  });

  return (
    <InlineConnectionTest
      providerTitle={
        definition?.title ||
        translator.translateText("the provider") ||
        "the provider"
      }
      disabledReason={connectionTestDisabledReason({
        values: props.values,
        connection: props.connection,
        credentialsOnly: props.credentialsOnly,
        translator,
      })}
      settingsKey={settingsKey}
      runTest={(): Promise<SecurityConnectorTestReport> => {
        return runConnectionTestRequest({
          route: SECURITY_EVENT_CONNECTION_TEST_ROUTE,
          body: securityEventConnectionTestBody({
            values: valuesRef.current,
            connection: props.connection,
            credentialsOnly: props.credentialsOnly,
          }),
        });
      }}
    />
  );
};

interface ProviderChoicesFieldProps {
  definition: SecurityEventConnectorDefinition;
  field: ConnectorField;
  values: JSONObject;
  connection?: SecurityEventConnection | undefined;
  fieldProps: CustomElementProps;
}

/*
 * One of a provider's settings picked from what its credentials read, wired
 * to this form: the credentials it reads with are the ones the form holds
 * (or, on edit, the stored ones, with whatever was typed over them), and a
 * create form that has no token yet says to enter it first.
 */
const ProviderChoicesField: FunctionComponent<ProviderChoicesFieldProps> = (
  props: ProviderChoicesFieldProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const provider: string = props.definition.provider;
  const missing: ConnectorField | undefined = props.connection?.id
    ? undefined
    : props.definition.secretFields.find((field: ConnectorField): boolean => {
        return (
          field.required &&
          readFieldText(
            field,
            props.values[secretFieldName(provider, field.key)] as
              | JSONValue
              | undefined,
          ) === ""
        );
      });

  let body: JSONObject | undefined = undefined;

  if (!missing) {
    try {
      body = securityEventConnectionTestBody({
        values: props.values,
        connection: props.connection,
        credentialsOnly: true,
      });
    } catch {
      body = undefined;
    }
  }

  // The same credentials are read once, whatever else the form holds.
  const requestKey: string = connectionTestSettingsKey((): JSONObject => {
    return {
      provider,
      connectionId: body?.["connectionId"] || null,
      secrets: body?.["secrets"] || null,
    };
  });
  const parentKey: string | undefined =
    props.field.choicesFromProvider?.parentKey;

  return (
    <ConnectorFieldChoicesInput
      field={props.field}
      productTitle={props.definition.title}
      value={readString(
        props.values[configFieldName(provider, props.field.key)] as
          | JSONValue
          | undefined,
      )}
      parentValue={
        parentKey
          ? readString(
              props.values[configFieldName(provider, parentKey)] as
                | JSONValue
                | undefined,
            ) || undefined
          : undefined
      }
      body={body}
      requestKey={requestKey}
      waitingReason={
        missing
          ? connectorFieldChoicesWaitingReason(missing, translator)
          : undefined
      }
      fieldProps={props.fieldProps}
    />
  );
};

export interface ComponentProps {
  // Set for edit; absent for create.
  connection?: SecurityEventConnection | undefined;
  // Only the credentials step (the "Update credentials" row action).
  credentialsOnly?: boolean | undefined;
  /*
   * Create only: the provider card to start with selected, when the form is
   * opened from that provider's tile in the empty state. The Provider step
   * stays, so the choice can still be changed.
   */
  initialProvider?: SecurityEventConnectorProvider | undefined;
  onClose: () => void;
  /*
   * After a save. A create hands over the connection it made, its id set,
   * so the page can say what comes next: a CrowdSec connection's Send
   * alerts (#11158).
   */
  onSaved: (created?: SecurityEventConnection | undefined) => void;
}

const SecurityEventConnectionFormModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [error, setError] = useState<string | undefined>(undefined);
  const isEditing: boolean = Boolean(props.connection?.id);
  const credentialsOnly: boolean = Boolean(props.credentialsOnly && isEditing);
  const lockedProvider: string | undefined = props.connection?.provider;
  const lockedDefinition: SecurityEventConnectorDefinition | undefined =
    getSecurityEventConnectorDefinition(lockedProvider);

  // The provider picked, for what the form asks the server about it.
  const [pickedProvider, setPickedProvider] = useState<string>(
    lockedProvider || props.initialProvider || "",
  );
  const awsRoleSetup: AwsRoleSetupAnswer = useAwsSecurityHubRoleSetup(
    pickedProvider === SecurityEventConnectorProvider.AwsSecurityHub &&
      !credentialsOnly,
  );

  const isSelected: (
    definition: SecurityEventConnectorDefinition,
  ) => (values: FormValues<JSONObject>) => boolean = (
    definition: SecurityEventConnectorDefinition,
  ) => {
    return (values: FormValues<JSONObject>): boolean => {
      return (
        (lockedProvider || readString(values["provider"] as JSONValue)) ===
        definition.provider
      );
    };
  };

  /*
   * Whether the form asks for a setting or a credential now: of the provider
   * picked, and with the choices made (showWhen). How an AWS connection signs
   * in is asked only where the server leaves a choice.
   */
  const isAsked: (
    definition: SecurityEventConnectorDefinition,
    field: SecurityEventConnectorField,
  ) => (values: FormValues<JSONObject>) => boolean = (
    definition: SecurityEventConnectorDefinition,
    field: SecurityEventConnectorField,
  ) => {
    const isOffered: boolean =
      definition.provider !== SecurityEventConnectorProvider.AwsSecurityHub ||
      field.key !== AWS_SIGN_IN_METHOD_KEY ||
      isAwsSignInAsked({
        answer: awsRoleSetup,
        savedConfig: props.connection?.config,
      });

    return (values: FormValues<JSONObject>): boolean => {
      return (
        isOffered &&
        isSelected(definition)(values) &&
        isConnectorFieldAsked({
          definition,
          field,
          config: heldConfig(definition, values as JSONObject),
        })
      );
    };
  };

  const definitions: Array<SecurityEventConnectorDefinition> = lockedDefinition
    ? [lockedDefinition]
    : SecurityEventConnectorCatalog;

  const steps: Array<FormStep<JSONObject>> = [];

  if (!isEditing) {
    steps.push({ id: PROVIDER_STEP_ID, title: "Provider" });
  }

  if (!credentialsOnly) {
    steps.push({
      id: CONNECTION_STEP_ID,
      title: "Connection",
      showIf: (values: FormValues<JSONObject>): boolean => {
        return hasConnectionStep(
          getSecurityEventConnectorDefinition(
            lockedProvider || readString(values["provider"] as JSONValue),
          ),
        );
      },
    });
  }

  // Whether the connection, as the form holds it, has credentials to ask for.
  const hasCredentials: (values: FormValues<JSONObject>) => boolean = (
    values: FormValues<JSONObject>,
  ): boolean => {
    return hasCredentialsStep(
      getSecurityEventConnectorDefinition(
        lockedProvider || readString(values["provider"] as JSONValue),
      ),
      values as JSONObject,
    );
  };

  steps.push({
    id: CREDENTIALS_STEP_ID,
    title: "Credentials",
    showIf: hasCredentials,
  });

  /*
   * Whether the product picked sends its alerts, and so which last step
   * the form walks: Polling, or Alerts in its place.
   */
  const isPushedChoice: (values: FormValues<JSONObject>) => boolean = (
    values: FormValues<JSONObject>,
  ): boolean => {
    return areSecurityEventConnectorAlertsPushed(
      lockedProvider || readString(values["provider"] as JSONValue),
    );
  };

  const lastSteps: Array<LastFormStep> = getLastFormSteps(lockedProvider);

  // Whether a field of a last step is on the one the form walks.
  const isOnLastStep: (
    lastStep: LastFormStep,
  ) => (values: FormValues<JSONObject>) => boolean = (
    lastStep: LastFormStep,
  ) => {
    return (values: FormValues<JSONObject>): boolean => {
      return isPushedChoice(values) === lastStep.isForPushedAlerts;
    };
  };

  if (!credentialsOnly) {
    for (const lastStep of lastSteps) {
      steps.push({
        id: lastStep.id,
        title: lastStep.isForPushedAlerts ? "Alerts" : "Polling",
        ...(lastSteps.length > 1 ? { showIf: isOnLastStep(lastStep) } : {}),
      });
    }
  }

  const fields: Array<Field<JSONObject>> = [];

  if (!isEditing) {
    fields.push({
      field: { provider: true },
      title: "Provider",
      description:
        "The security product to import from. Each provider has its own setup guide with the roles and values it needs.",
      stepId: PROVIDER_STEP_ID,
      fieldType: FormFieldSchemaType.CardSelect,
      cardSelectOptions: providerCardOptions(),
      required: true,
    });
  }

  for (const definition of definitions) {
    if (!credentialsOnly) {
      /*
       * The product's settings, what most people leave as it is folded under
       * More fields last; its options are asked with the connection's other
       * options.
       */
      getConnectionStepFields(definition).forEach(
        (field: SecurityEventConnectorField, index: number): void => {
          const isCards: boolean = isDrawnAsCards(field);

          fields.push({
            field: { [configFieldName(definition.provider, field.key)]: true },
            title: field.title,
            description: field.description,
            stepId: CONNECTION_STEP_ID,
            fieldType: isCards
              ? FormFieldSchemaType.RadioButton
              : fieldTypeFor(field),
            required: field.required,
            ...(field.placeholder ? { placeholder: field.placeholder } : {}),
            disableSpellCheck: true,
            showIf: isAsked(definition, field),
            ...(definition.provider ===
            SecurityEventConnectorProvider.AwsSecurityHub
              ? {
                  customValidation: (
                    values: FormValues<JSONObject>,
                  ): string | null => {
                    return getAwsSecurityHubFieldError({
                      fieldKey: field.key,
                      config: heldConfig(definition, values as JSONObject),
                    });
                  },
                  getFooterElement: (
                    values: FormValues<JSONObject>,
                  ): ReactElement | undefined => {
                    return getAwsSecurityHubFieldFooter({
                      fieldKey: field.key,
                      config: heldConfig(definition, values as JSONObject),
                      answer: awsRoleSetup,
                    });
                  },
                }
              : {}),
            ...(field.isAdvanced
              ? {
                  collapsibleSection: connectionAdvancedSection,
                  /*
                   * The catalog's default (the public cloud): the fold reads
                   * it as nobody's setting, and a value set otherwise as one.
                   */
                  ...(typeof field.defaultValue === "string" ||
                  typeof field.defaultValue === "number"
                    ? { defaultValue: field.defaultValue }
                    : {}),
                }
              : {}),
            ...(index === 0
              ? {
                  sectionTitle: translator.translateTemplate(
                    "{{product}} settings",
                    { product: definition.title },
                  ),
                  sectionDescription: definition.settingsDescription
                    ? translator.translateText(definition.settingsDescription)
                    : translator.translateTemplate(
                        "Values from your {{vendor}} console. The setup guide explains where each one lives.",
                        { vendor: definition.vendorName },
                      ),
                  sideLink: {
                    text: translator.translateTemplate(
                      "{{product}} setup guide",
                      { product: definition.title },
                    ),
                    url: connectorDocsUrl(definition),
                    openLinkInNewTab: true,
                  },
                }
              : {}),
            ...(isCards
              ? {
                  // One is always picked: the catalog's default to start with.
                  hideOptionalLabel: true,
                  radioButtonOptions: (field.options || []).map(
                    (option: ConnectorFieldOption): RadioButton => {
                      return {
                        title: option.label,
                        description: option.description,
                        value: option.value,
                      };
                    },
                  ),
                }
              : {}),
            ...(field.type === "dropdown" && !isCards
              ? {
                  dropdownOptions: (field.options || []).map(
                    (option: ConnectorFieldOption): DropdownOption => {
                      return { label: option.label, value: option.value };
                    },
                  ),
                }
              : {}),
          });
        },
      );
    }

    definition.secretFields.forEach(
      (field: SecurityEventConnectorField, index: number): void => {
        const asked: Field<JSONObject> = {
          field: { [secretFieldName(definition.provider, field.key)]: true },
          title: field.title,
          description: field.description,
          stepId: CREDENTIALS_STEP_ID,
          fieldType: secretFieldTypeFor(field),
          ...(field.isAdvanced
            ? { collapsibleSection: credentialsAdvancedSection }
            : {}),
          ...(field.type === "pem" ? { disableSpellCheck: true } : {}),
          required: field.required,
          ...(field.placeholder ? { placeholder: field.placeholder } : {}),
          showIf: isAsked(definition, field),
          ...(index === 0
            ? {
                sectionTitle: translator.translateTemplate(
                  "{{product}} credentials",
                  { product: definition.title },
                ),
                sectionDescription: translationKey(
                  "Encrypted at rest and never returned by the API.",
                ),
                sideLink: {
                  text: translator.translateTemplate(
                    "{{product}} setup guide",
                    { product: definition.title },
                  ),
                  url: connectorDocsUrl(definition),
                  openLinkInNewTab: true,
                },
              }
            : {}),
        };

        // Stored secrets can never be read back: blank keeps one.
        const kept: Field<JSONObject> = {
          ...asked,
          description: translator.translateTemplate(
            "{{description}} Leave blank to keep the stored value.",
            { description: translatableTerm(field.description) },
          ),
          required: false,
          placeholder: translationKey("Unchanged"),
        };

        const isStored: boolean = isSecretStored({
          definition,
          field,
          connection: props.connection,
        });

        if (!isStored) {
          fields.push(asked);
        } else if (credentialsOnly) {
          fields.push(kept);
        } else {
          fields.push(
            ...credentialOnEdit<JSONObject>({
              kept,
              asked,
              isMoved: (values: FormValues<JSONObject>): boolean => {
                return isConnectionMoved({
                  values: values as JSONObject,
                  connection: props.connection,
                });
              },
              isRemoved: (values: FormValues<JSONObject>): boolean => {
                return (
                  (values as JSONObject)[
                    removeSecretFieldName(definition.provider, field.key)
                  ] === true
                );
              },
            }),
          );
        }

        /*
         * Only an optional secret can be removed: deleting a required one
         * would leave a connection the server refuses to save. The input
         * above stays visible (hiding it would also hide the section heading
         * it carries) and is ignored while the toggle is on.
         */
        if (isStored && !field.required) {
          fields.push({
            field: {
              [removeSecretFieldName(definition.provider, field.key)]: true,
            },
            title: translator.translateTemplate("Remove the stored {{field}}", {
              field: translatableTerm(field.title),
            }),
            description: translator.translateTemplate(
              "Delete the stored {{field}} when you save, for example after changing the sign-in method.",
              { field: translatableTerm(field.title) },
            ),
            stepId: CREDENTIALS_STEP_ID,
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            showIf: isAsked(definition, field),
            ...(field.isAdvanced
              ? { collapsibleSection: credentialsAdvancedSection }
              : {}),
          });
        }
      },
    );

    /*
     * The settings picked from what the credentials read, right after them:
     * a Cloudflare token's account and zones. Not on Update credentials,
     * which changes the credentials alone.
     */
    if (!credentialsOnly) {
      getProviderChoiceFields(definition).forEach(
        (field: ConnectorField, index: number): void => {
          fields.push({
            field: { [configFieldName(definition.provider, field.key)]: true },
            title: field.title,
            description: field.description,
            stepId: CREDENTIALS_STEP_ID,
            fieldType: FormFieldSchemaType.CustomComponent,
            required: field.required,
            ...(field.placeholder ? { placeholder: field.placeholder } : {}),
            showIf: isSelected(definition),
            ...(index === 0
              ? {
                  sectionTitle: translator.translateTemplate(
                    "{{product}} settings",
                    { product: definition.title },
                  ),
                  sectionDescription: translator.translateTemplate(
                    "Read from {{vendor}} with the credentials above.",
                    { vendor: definition.vendorName },
                  ),
                }
              : {}),
            getCustomElement: (
              values: FormValues<JSONObject>,
              fieldProps: CustomElementProps,
            ): ReactElement => {
              return (
                <ProviderChoicesField
                  definition={definition}
                  field={field}
                  values={values as JSONObject}
                  connection={props.connection}
                  fieldProps={fieldProps}
                />
              );
            },
          });
        },
      );
    }
  }

  /*
   * The test closes the step that asks last for what it tests with: the
   * credentials, or the settings of a connection that has none.
   */
  for (const stepId of [CREDENTIALS_STEP_ID, CONNECTION_STEP_ID]) {
    fields.push({
      field: { [TEST_SETTINGS_FIELD_NAME]: true },
      title: "Test before saving",
      stepId,
      fieldType: FormFieldSchemaType.CustomComponent,
      required: false,
      hideOptionalLabel: true,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return (
          Boolean(
            lockedProvider || readString(values["provider"] as JSONValue),
          ) && hasCredentials(values) === (stepId === CREDENTIALS_STEP_ID)
        );
      },
      getCustomElement: (values: FormValues<JSONObject>): ReactElement => {
        return (
          <InlineSettingsTest
            values={values as JSONObject}
            connection={props.connection}
            credentialsOnly={credentialsOnly}
          />
        );
      },
    });
  }

  if (!credentialsOnly) {
    for (const lastStep of lastSteps) {
      fields.push({
        field: { name: true },
        title: "Name",
        description: "How this connection appears in the list and on events.",
        stepId: lastStep.id,
        fieldType: FormFieldSchemaType.Text,
        required: true,
        placeholder: "e.g. Production tenant",
        validation: { minLength: 2 },
        ...(lastSteps.length > 1 ? { showIf: isOnLastStep(lastStep) } : {}),
      });
    }

    fields.push({
      field: { alertingOnly: true },
      title: "Alerts only",
      description:
        "On: import only records the provider marks as alerting. Off: import every matching record.",
      stepId: POLLING_STEP_ID,
      fieldType: FormFieldSchemaType.Toggle,
      required: false,
      showIf: (values: FormValues<JSONObject>): boolean => {
        const selected: SecurityEventConnectorDefinition | undefined =
          getSecurityEventConnectorDefinition(
            lockedProvider || readString(values["provider"] as JSONValue),
          );
        return Boolean(
          selected?.supportsAlertingOnlyToggle && !selected.alertingOnlyControl,
        );
      },
    });

    /*
     * A provider with its own presentation of alertingOnly gets that instead
     * of the toggle, where the toggle would be: what is imported, then which
     * of it opens a case. Same field name, so the value, the initial values
     * and the submit mapping are shared; only one of the two is ever visible.
     */
    for (const definition of definitions) {
      const control: ConnectorAlertingOnlyControl | undefined =
        definition.supportsAlertingOnlyToggle
          ? definition.alertingOnlyControl
          : undefined;

      if (!control) {
        continue;
      }

      fields.push({
        field: { alertingOnly: true },
        title: control.title,
        description: control.description,
        stepId: POLLING_STEP_ID,
        fieldType: FormFieldSchemaType.CustomComponent,
        required: false,
        hideOptionalLabel: true,
        showIf: isSelected(definition),
        getCustomElement: (
          values: FormValues<JSONObject>,
          fieldProps: CustomElementProps,
        ): ReactElement => {
          return (
            <AlertingOnlyControlInput
              provider={definition.provider}
              control={control}
              alertingOnly={(values as JSONObject)["alertingOnly"] !== false}
              fieldProps={fieldProps}
            />
          );
        },
      });
    }

    for (const lastStep of lastSteps) {
      fields.push({
        field: { caseMinimumSeverity: true },
        title: "Open Cases From",
        description:
          "Alerts at or above this severity open security cases, grouped by user, host or address.",
        stepId: lastStep.id,
        fieldType: FormFieldSchemaType.Dropdown,
        dropdownOptions: CASE_SEVERITY_CHOICES.map(
          (choice: string): DropdownOption => {
            return {
              label: CASE_SEVERITY_LABELS[choice] || choice,
              value: choice,
            };
          },
        ),
        required: true,
        // Not asked of a provider none of whose records is an alert.
        showIf: (values: FormValues<JSONObject>): boolean => {
          return (
            isOnLastStep(lastStep)(values) &&
            !getSecurityEventConnectorDefinition(
              lockedProvider || readString(values["provider"] as JSONValue),
            )?.importsNoAlerts
          );
        },
      });
    }

    /*
     * Each provider's own options (ConnectorField.isOption), last: what
     * happens in the product when a case closes ("Close alerts when their
     * case closes" for Google SecOps) follows what opens a case.
     */
    for (const definition of definitions) {
      for (const field of definition.configFields) {
        if (!field.isOption) {
          continue;
        }

        fields.push({
          field: { [configFieldName(definition.provider, field.key)]: true },
          title: field.title,
          description: field.description,
          stepId: definition.alertsArePushed ? ALERTS_STEP_ID : POLLING_STEP_ID,
          fieldType: fieldTypeFor(field),
          required: field.required,
          showIf: isSelected(definition),
        });
      }
    }

    // More fields closes the step: what most people leave as it is.
    if (lastSteps.includes(ALERTS_LAST_STEP)) {
      fields.push(
        {
          field: { description: true },
          title: "Description",
          stepId: ALERTS_STEP_ID,
          fieldType: FormFieldSchemaType.LongText,
          required: false,
          collapsibleSection: alertsAdvancedSection,
          ...(lastSteps.length > 1
            ? { showIf: isOnLastStep(ALERTS_LAST_STEP) }
            : {}),
        },
        {
          field: { isEnabled: true },
          title: "Enabled",
          description:
            "On, its alerts open cases as Open Cases From says. Off, they are kept as events alone.",
          stepId: ALERTS_STEP_ID,
          fieldType: FormFieldSchemaType.Toggle,
          required: false,
          // On unless paused: the fold names it only when it is off.
          defaultValue: true,
          collapsibleSection: alertsAdvancedSection,
          ...(lastSteps.length > 1
            ? { showIf: isOnLastStep(ALERTS_LAST_STEP) }
            : {}),
        },
      );
    }
  }

  if (!credentialsOnly && lastSteps.includes(POLLING_LAST_STEP)) {
    const isOnPollingStep:
      | ((values: FormValues<JSONObject>) => boolean)
      | undefined =
      lastSteps.length > 1 ? isOnLastStep(POLLING_LAST_STEP) : undefined;

    fields.push(
      {
        field: { description: true },
        title: "Description",
        stepId: POLLING_STEP_ID,
        fieldType: FormFieldSchemaType.LongText,
        required: false,
        collapsibleSection: pollingAdvancedSection,
        ...(isOnPollingStep ? { showIf: isOnPollingStep } : {}),
      },
      {
        field: { pollIntervalInMinutes: true },
        title: "Poll Interval (Minutes)",
        description:
          "How often new records are fetched, in whole minutes between 1 and 1440. Default 5.",
        stepId: POLLING_STEP_ID,
        fieldType: FormFieldSchemaType.Number,
        required: true,
        placeholder: "e.g. 5",
        validation: { minValue: 1, maxValue: 1440 },
        /*
         * Every provider's default (defaultPollIntervalInMinutes), as a new
         * connection starts: the fold reads 5 as nobody's setting, and an
         * interval set otherwise as one.
         */
        defaultValue: 5,
        collapsibleSection: pollingAdvancedSection,
        ...(isOnPollingStep ? { showIf: isOnPollingStep } : {}),
      },
      {
        field: { isEnabled: true },
        title: "Enabled",
        description:
          "Disabled connections are skipped by scheduled polling. On-demand runs remain available.",
        stepId: POLLING_STEP_ID,
        fieldType: FormFieldSchemaType.Toggle,
        required: false,
        // On unless paused: the fold names it only when it is off.
        defaultValue: true,
        collapsibleSection: pollingAdvancedSection,
        ...(isOnPollingStep ? { showIf: isOnPollingStep } : {}),
      },
    );
  }

  const initialValues: JSONObject = {};

  if (isEditing && props.connection) {
    initialValues["provider"] = props.connection.provider || "";
    initialValues["name"] = props.connection.name || "";
    initialValues["description"] = props.connection.description || "";
    initialValues["isEnabled"] = props.connection.isEnabled !== false;
    initialValues["pollIntervalInMinutes"] =
      props.connection.pollIntervalInMinutes ||
      lockedDefinition?.defaultPollIntervalInMinutes ||
      5;
    initialValues["alertingOnly"] = props.connection.alertingOnly !== false;
    initialValues["caseMinimumSeverity"] =
      props.connection.caseMinimumSeverity || CASE_SEVERITY_NEVER;

    const config: JSONObject = props.connection.config || {};

    for (const field of lockedDefinition?.configFields || []) {
      if (config[field.key] !== undefined && config[field.key] !== null) {
        initialValues[configFieldName(lockedDefinition!.provider, field.key)] =
          config[field.key] as JSONValue;
      } else if (isDrawnAsCards(field) && field.defaultValue !== undefined) {
        // One saved before there was a choice made the default one.
        initialValues[configFieldName(lockedDefinition!.provider, field.key)] =
          field.defaultValue;
      }
    }
  } else {
    initialValues["isEnabled"] = true;
    initialValues["alertingOnly"] = true;
    initialValues["caseMinimumSeverity"] = "High";
    initialValues["pollIntervalInMinutes"] = 5;

    if (getSecurityEventConnectorDefinition(props.initialProvider)) {
      initialValues["provider"] = props.initialProvider as string;
    }

    for (const definition of SecurityEventConnectorCatalog) {
      for (const field of definition.configFields) {
        if (field.defaultValue !== undefined) {
          initialValues[configFieldName(definition.provider, field.key)] =
            field.defaultValue as JSONValue;
        }
      }
    }
  }

  // Keys, so the extractor finds them: the modal draws them translated.
  const finalButtonText: string = credentialsOnly
    ? translationKey("Update credentials")
    : isEditing
      ? translationKey("Save changes")
      : translationKey("Create connection");

  const title: string = credentialsOnly
    ? translator.translateTemplate("Update credentials: {{name}}", {
        name: props.connection?.name || lockedDefinition?.title || "",
      })
    : isEditing
      ? translator.translateTemplate("Edit connection: {{name}}", {
          name: props.connection?.name || "",
        })
      : (translator.translateText("Add connection") as string);

  const hasOptionalSecret: boolean = Boolean(
    lockedDefinition?.secretFields.some((field: ConnectorField): boolean => {
      return !field.required;
    }),
  );

  const providerName: string =
    lockedDefinition?.title || translator.translateText("Provider") || "";
  const description: string = credentialsOnly
    ? translator.translateTemplate(
        hasOptionalSecret
          ? "Replace the stored {{provider}} credentials. Blank fields keep their stored value. Turn on a Remove toggle to delete an optional one."
          : "Replace the stored {{provider}} credentials. Blank fields keep their stored value.",
        { provider: lockedDefinition?.title || "" },
      )
    : isEditing
      ? translator.translateTemplate(
          "{{provider}} connection. The provider cannot be changed after creation; add a new connection to import from another product.",
          { provider: providerName },
        )
      : translationKey(
          "Import security events from a SIEM, EDR, cloud security or identity product. Test before saving.",
        );

  return (
    <BasicFormModal<JSONObject>
      title={title}
      isTitleTranslated={true}
      description={description}
      name={
        credentialsOnly
          ? "Security Events > Update Connection Credentials"
          : isEditing
            ? "Security Events > Edit Security Event Connection"
            : "Security Events > Add Security Event Connection"
      }
      modalWidth={ModalWidth.Large}
      isLoading={isLoading}
      error={error}
      /*
       * The action. BasicFormModal's button reads Next on a step that walks
       * on, and the action once the steps left are all optional - the
       * Polling step of an edit, whose values are filled in already.
       */
      submitButtonText={finalButtonText}
      onClose={(): void => {
        setIsLoading(false);
        props.onClose();
      }}
      onSubmit={async (values: JSONObject): Promise<void> => {
        setError(undefined);
        setIsLoading(true);

        try {
          const submission: SecurityEventConnectionFormSubmission =
            readSecurityEventConnectionForm(
              values,
              lockedProvider,
              props.connection?.config,
            );

          if (isEditing && props.connection?.id) {
            if (
              credentialsOnly &&
              Object.keys(submission.secrets).length === 0
            ) {
              throw new Error(
                translator.translateText(
                  "Enter at least one credential to update or remove, or close this dialog to keep the stored values.",
                ),
              );
            }

            await ModelAPI.updateById<SecurityEventConnection>({
              modelType: SecurityEventConnection,
              id: props.connection.id,
              data: securityEventConnectionUpdatePayload(
                submission,
                credentialsOnly,
              ),
            });
          } else {
            const model: SecurityEventConnection =
              new SecurityEventConnection();
            model.projectId = ProjectUtil.getCurrentProjectId()!;
            model.name = submission.name;
            if (submission.description) {
              model.description = submission.description;
            }
            model.provider = submission.provider;
            model.config = submission.config;
            model.secrets = JSON.stringify(
              withoutRemovedSecrets(submission.secrets),
            );
            model.isEnabled = submission.isEnabled;
            model.pollIntervalInMinutes = submission.pollIntervalInMinutes;
            model.alertingOnly = submission.alertingOnly;
            model.caseMinimumSeverity = submission.caseMinimumSeverity;

            const response: HTTPResponse<
              | JSONObject
              | JSONArray
              | SecurityEventConnection
              | Array<SecurityEventConnection>
            > = await ModelAPI.create<SecurityEventConnection>({
              model,
              modelType: SecurityEventConnection,
            });
            const created: { _id?: unknown } | undefined = response.data as
              | { _id?: unknown }
              | undefined;

            if (created?._id) {
              model._id = String(created._id);
            }

            setIsLoading(false);
            props.onSaved(model._id ? model : undefined);

            return;
          }

          setIsLoading(false);
          props.onSaved();
        } catch (err) {
          setIsLoading(false);
          setError(API.getFriendlyErrorMessage(err as Error));
        }
      }}
      formProps={{
        id: credentialsOnly
          ? "update-security-event-connection-credentials-form"
          : isEditing
            ? "edit-security-event-connection-form"
            : "create-security-event-connection-form",
        initialValues,
        steps,
        fields,
        onChange: (values: FormValues<JSONObject>): void => {
          setPickedProvider(
            lockedProvider || readString(values["provider"] as JSONValue),
          );
        },
      }}
    />
  );
};

export default SecurityEventConnectionFormModal;
