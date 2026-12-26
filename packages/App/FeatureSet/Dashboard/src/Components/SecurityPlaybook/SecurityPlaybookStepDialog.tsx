import {
  CONNECTION_FIELD_BY_PROVIDER,
  RUN_ALWAYS_LABEL,
  RUN_IF_KEY,
  RUN_IF_MATCH_KEY,
  RUN_WHEN_ALL_LABEL,
  RUN_WHEN_ANY_LABEL,
  STEP_ACTION_KEY,
  describeRunIfFormValue,
  formValuesToStep,
  getNewStepFormValues,
  getRunIfOptions,
  getStepDialogWords,
  isApprovalSwitchOffered,
  readRunIfFormValues,
  stepToFormValues,
  waitsOnSeveralResults,
} from "./SecurityPlaybookStepForm";
import { SecurityPlaybookConditionMatch } from "Common/Types/SecurityPlaybook/SecurityPlaybookStepCondition";
import {
  SECURITY_BLOCK_EXPIRING_DURATIONS,
  SecurityBlockAction,
  SecurityBlockDuration,
} from "Common/Types/SecurityBlocklist/SecurityBlock";
import { getBlockDurationOptions } from "../SecurityEvents/Blocklist/BlockAddressModal";
import {
  ACTION_BLOCK_OPTION,
  ACTION_CHALLENGE_OPTION,
  ACTION_FIELD_DESCRIPTION,
  ACTION_FIELD_TITLE,
  EXPIRES_FIELD_TITLE,
} from "../SecurityEvents/Blocklist/BlocklistCopy";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IconProp from "Common/Types/Icon/IconProp";
import Label from "Common/Models/DatabaseModels/Label";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { JSONObject } from "Common/Types/JSON";
import {
  CA_CERTIFICATE_PLACEHOLDER,
  CaCertificatePemProblem,
  CaCertificateProblem,
  getCaCertificatePemShapeProblem,
} from "Common/Types/Runbook/HttpStepCertificates";
import SecurityEventConnectorProvider from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import SecurityCaseStatus from "Common/Models/DatabaseModels/SecurityCaseStatus";
import SecurityCaseStage from "Common/Types/SecurityCase/SecurityCaseStage";
import SecurityCaseVerdict from "Common/Types/SecurityCase/SecurityCaseVerdict";
import SecurityCaseStatuses from "Common/Utils/SecurityCase/SecurityCaseStatuses";
import { SecurityCaseValueLists } from "../SecurityCase/SecurityCaseValues";
import {
  getSecurityCasePriorityOptions,
  getSecurityCaseStatusOptions,
} from "../SecurityCase/SecurityCaseValueOptions";
import {
  SECURITY_PLAYBOOK_ACTIONS,
  SECURITY_PLAYBOOK_ACTION_CATEGORIES,
  SecurityPlaybookActionCategory,
  SecurityPlaybookActionDefinition,
  SecurityPlaybookActionType,
  getSecurityPlaybookAction,
  isSecurityPlaybookActionType,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookAction";
import {
  ANNOUNCEMENT_TITLE_MAX_LENGTH,
  DefenderIsolationType,
  ENTITY_ACTIVITY_LOOKBACK_MAX_HOURS,
  ENTITY_ACTIVITY_LOOKBACK_MIN_HOURS,
  SECURITY_PLAYBOOK_STOP_REASON_MAX_LENGTH,
  SecurityPlaybookStep,
  TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookStep";
import Icon from "Common/UI/Components/Icon/Icon";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { SECURITY_CASE_TEMPLATE_PLACEHOLDERS } from "Common/Utils/SecurityCase/SecurityCaseMarkdown";
import {
  CardSelectOption,
  CardSelectOptionGroup,
} from "Common/UI/Components/CardSelect/CardSelect";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import Field, {
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useRef,
  useState,
} from "react";

export interface PlaybookConnectionOption {
  id: string;
  name: string;
  provider: SecurityEventConnectorProvider;
}

export interface ComponentProps {
  // Undefined: a new step, which starts by picking what it does.
  step?: SecurityPlaybookStep | undefined;
  // Where the step sits (or will sit) in the playbook, for its messages.
  index: number;
  // The steps before it, whose results Run This Step can wait on.
  earlierSteps: Array<SecurityPlaybookStep>;
  connections: Array<PlaybookConnectionOption>;
  // The project's case priorities and statuses, which the case steps set.
  caseValues: SecurityCaseValueLists;
  onClose: () => void;
  onSubmit: (step: SecurityPlaybookStep) => Promise<void>;
}

/*
 * Each category's heading in the picker, which the picker translates: the
 * categories are Common's own words, so each is a key here, and a category
 * added later must say its heading too.
 */
export const ACTION_CATEGORY_HEADINGS: Readonly<
  Record<SecurityPlaybookActionCategory, string>
> = {
  [SecurityPlaybookActionCategory.Case]: translationKey("Case"),
  [SecurityPlaybookActionCategory.Investigate]: translationKey("Investigate"),
  [SecurityPlaybookActionCategory.Notify]: translationKey("Notify"),
  [SecurityPlaybookActionCategory.Escalate]: translationKey("Escalate"),
  [SecurityPlaybookActionCategory.Contain]: translationKey("Contain"),
  [SecurityPlaybookActionCategory.Automate]: translationKey("Automate"),
  [SecurityPlaybookActionCategory.FlowControl]: translationKey("Flow control"),
};

// Every action as a card, grouped the way a response goes.
/*
 * Under a Send Webhook step's CA certificate, while it is not one a save
 * takes: the save refuses it, and says the same (SecurityPlaybookStep).
 */
const PLAYBOOK_CA_CERTIFICATE_PROBLEMS: Record<
  CaCertificatePemProblem,
  string
> = {
  [CaCertificateProblem.NotACertificate]: translationKey(
    "Paste a certificate in PEM, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----.",
  ),
  [CaCertificateProblem.PrivateKey]: translationKey(
    "This holds a private key. Paste only the certificate: everyone who may read this playbook can read its steps.",
  ),
  [CaCertificateProblem.TooLong]: translationKey(
    "This is longer than a CA certificate can be. Paste only the certificate of the CA that signed the server's certificate.",
  ),
};

export function getActionCardGroups(): Array<CardSelectOptionGroup> {
  return SECURITY_PLAYBOOK_ACTION_CATEGORIES.map(
    (category: SecurityPlaybookActionCategory): CardSelectOptionGroup => {
      return {
        label: ACTION_CATEGORY_HEADINGS[category],
        options: SECURITY_PLAYBOOK_ACTIONS.filter(
          (action: SecurityPlaybookActionDefinition): boolean => {
            return action.category === category;
          },
        ).map((action: SecurityPlaybookActionDefinition): CardSelectOption => {
          return {
            value: action.type,
            title: action.title,
            description: action.description,
            icon: action.icon,
          };
        }),
      };
    },
  );
}

/*
 * What the Note and Message fields say above the placeholders they may use.
 * A field's own "(Optional)" says whether it may be left empty, so neither
 * opens with "Optional." of its own.
 */
export const NOTE_PLACEHOLDER_LEAD: string = translationKey(
  "Markdown. These fill in from the case:",
);
// An email or a post with no message of its own sends a summary of the case.
export const MESSAGE_PLACEHOLDER_LEAD: string = translationKey(
  "Markdown. Leave it empty to send a summary of the case. These fill in from the case:",
);

/*
 * The placeholders a note or message may use, under its field: written as
 * code, so they are never taken for a translation's own placeholders.
 */
const PlaceholderHelp: FunctionComponent<{ lead: string }> = (props: {
  lead: string;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <span className="block">
      <span>{translator.translateText(props.lead)}</span>
      <span className="mt-1 flex flex-wrap gap-1">
        {SECURITY_CASE_TEMPLATE_PLACEHOLDERS.map(
          (item: {
            placeholder: string;
            description: string;
          }): ReactElement => {
            return (
              <code
                key={item.placeholder}
                title={translator.translateText(item.description)}
                className="rounded bg-gray-100 px-1 py-0.5 text-[11px] text-gray-700"
              >
                {item.placeholder}
              </code>
            );
          },
        )}
      </span>
    </span>
  );
};

function isAction(
  values: FormValues<JSONObject>,
  ...actions: Array<SecurityPlaybookActionType>
): boolean {
  return actions.includes(
    values[STEP_ACTION_KEY] as SecurityPlaybookActionType,
  );
}

// The form key of the note a containment step shows in place of the toggle.
export const CONTAINMENT_APPROVAL_NOTE_KEY: string = "containmentApprovalNote";

/*
 * Needs Approval, for somebody who may not turn it off on a containment
 * step: what it is set to, and who can change it.
 */
const ContainmentApprovalNote: FunctionComponent<{ isOff: boolean }> = (props: {
  isOff: boolean;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div className="flex items-start gap-2 rounded-md bg-gray-50 px-3 py-2 text-sm text-gray-700">
      <Icon icon={IconProp.Lock} className="mt-0.5 h-4 w-4 text-gray-400" />
      <span>
        {props.isOff
          ? translator.translateText(
              "Off: a Security Admin let this step run without approval. Only a Security Admin can change what it does.",
            )
          : translator.translateText(
              "On: a step that contains waits for someone to approve it on the case. Only a Security Admin can turn this off.",
            )}
      </span>
    </div>
  );
};

/*
 * The statuses Set status offers: every one but where each case starts,
 * nobody's archived ones (keeping the step's own).
 */
export function getStepStatusOptions(
  statuses: ReadonlyArray<SecurityCaseStatus>,
  keepId?: string | undefined,
): Array<DropdownOption> {
  const newStatus: SecurityCaseStatus | null =
    SecurityCaseStatuses.getStatusOfStage(statuses, SecurityCaseStage.New);

  return getSecurityCaseStatusOptions(
    statuses.filter((status: SecurityCaseStatus): boolean => {
      return !newStatus || status.id?.toString() !== newStatus.id?.toString();
    }),
    { keepId },
  );
}

function connectionOptions(
  connections: Array<PlaybookConnectionOption>,
  provider: SecurityEventConnectorProvider,
): Array<DropdownOption> {
  return connections
    .filter((connection: PlaybookConnectionOption): boolean => {
      return connection.provider === provider;
    })
    .map((connection: PlaybookConnectionOption): DropdownOption => {
      return {
        label: connection.name,
        isUserContent: true,
        value: connection.id,
      };
    });
}

export const PLAYBOOK_BLOCK_EXPIRES_DESCRIPTION: string = translationKey(
  "A playbook's block always ends by itself. Lift it sooner from the case or the Blocklist.",
);

/*
 * How long a playbook's block lasts (#10342): a choice that ends by itself
 * - a playbook's block always does - in the reader's words when the
 * dialog has them, as the Blocklist offers them.
 */
export function getPlaybookBlockDurationOptions(
  translator: Translator | undefined,
): Array<DropdownOption> {
  if (translator) {
    return getBlockDurationOptions(translator);
  }

  return SECURITY_BLOCK_EXPIRING_DURATIONS.map(
    (duration: SecurityBlockDuration): DropdownOption => {
      return { value: duration, label: duration };
    },
  );
}

/*
 * The settings of every action, each shown only for its own: one dialog for
 * all of them, so adding a step is pick, fill, done. Needs Approval on a
 * containment step is a Security Admin's to turn off: anyone else sees what
 * it is set to, and the server holds them to it.
 */
export function getStepSettingsFields(
  connections: Array<PlaybookConnectionOption>,
  options: {
    mayTurnOffContainmentApproval: boolean;
    caseValues?: SecurityCaseValueLists | undefined;
    // The step's own priority and status ids, kept in the pickers if archived.
    step?: SecurityPlaybookStep | undefined;
    // The steps before it, whose results Run This Step can wait on.
    earlierSteps?: Array<SecurityPlaybookStep> | undefined;
    // For Run This Step's choices, which name the earlier steps.
    translator?: Translator | undefined;
  } = {
    mayTurnOffContainmentApproval: false,
  },
): Array<Field<JSONObject>> {
  const priorities: SecurityCaseValueLists["priorities"] =
    options.caseValues?.priorities || [];
  const statuses: SecurityCaseValueLists["statuses"] =
    options.caseValues?.statuses || [];
  const stepConfig: JSONObject = options.step?.config || {};
  const keep: (key: string) => string | undefined = (
    key: string,
  ): string | undefined => {
    const value: unknown = stepConfig[key];

    return typeof value === "string" && value ? value : undefined;
  };
  // A status that closes a case takes a verdict.
  const closesCase: (values: FormValues<JSONObject>) => boolean = (
    values: FormValues<JSONObject>,
  ): boolean => {
    return SecurityCaseStatuses.isClosed(
      statuses,
      values["statusId"] as string | undefined,
    );
  };

  const earlierSteps: Array<SecurityPlaybookStep> = options.earlierSteps || [];
  const translator: Translator | undefined = options.translator;
  /*
   * Run This Step and Carry On If It Fails: how a step runs, which most
   * steps leave as it is - folded under More fields, whose line says what
   * either is set to.
   */
  const howItRuns: FormFieldCollapsibleSection<JSONObject> =
    getAdvancedFormSection<JSONObject>();

  const connectionField: (
    provider: SecurityEventConnectorProvider,
    actions: Array<SecurityPlaybookActionType>,
    description: string,
  ) => Field<JSONObject> = (
    provider: SecurityEventConnectorProvider,
    actions: Array<SecurityPlaybookActionType>,
    description: string,
  ): Field<JSONObject> => {
    const key: string =
      CONNECTION_FIELD_BY_PROVIDER[provider] || "connectionId";

    return {
      field: { [key]: true },
      title: "Connection",
      description: description,
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownOptions: connectionOptions(connections, provider),
      placeholder: "Choose a connection",
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, ...actions);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, ...actions);
      },
    };
  };

  return [
    {
      field: { userId: true },
      title: "Person",
      description: "Who the case is assigned to.",
      fieldType: FormFieldSchemaType.PeoplePicker,
      stepId: "settings",
      peoplePicker: {
        kinds: [{ kind: PeoplePickerKind.User, valueKey: "userId" }],
        isSinglePick: true,
        addButtonText: translationKey("Choose someone"),
        searchPlaceholder: translationKey("Search by name or email…"),
        emptyText: translationKey("No project members"),
      },
      required: false,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.AssignCase);
      },
    },
    {
      field: { teamId: true },
      title: "Team",
      description:
        "The team the case belongs to. Choose a person, a team, or both.",
      fieldType: FormFieldSchemaType.PeoplePicker,
      stepId: "settings",
      peoplePicker: {
        kinds: [{ kind: PeoplePickerKind.Team, valueKey: "teamId" }],
        isSinglePick: true,
        addButtonText: translationKey("Choose a team"),
        searchPlaceholder: translationKey("Search teams…"),
        emptyText: translationKey("No teams"),
      },
      required: false,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.AssignCase);
      },
    },
    {
      field: { priorityId: true },
      title: "Priority",
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownOptions: getSecurityCasePriorityOptions(priorities, {
        keepId: keep("priorityId"),
      }),
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.SetCasePriority);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.SetCasePriority);
      },
    },
    {
      field: { statusId: true },
      title: "Status",
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownOptions: getStepStatusOptions(statuses, keep("statusId")),
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.SetCaseStatus);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.SetCaseStatus);
      },
    },
    {
      field: { verdict: true },
      title: "Verdict",
      description: "What the case is closed as.",
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownOptions:
        DropdownUtil.getDropdownOptionsFromEnum(SecurityCaseVerdict),
      required: (values: FormValues<JSONObject>): boolean => {
        return (
          isAction(values, SecurityPlaybookActionType.SetCaseStatus) &&
          closesCase(values)
        );
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return (
          isAction(values, SecurityPlaybookActionType.SetCaseStatus) &&
          closesCase(values)
        );
      },
    },
    {
      field: { note: true },
      title: "Note",
      description: <PlaceholderHelp lead={NOTE_PLACEHOLDER_LEAD} />,
      fieldType: FormFieldSchemaType.Markdown,
      stepId: "settings",
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.AddCaseNote);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.AddCaseNote);
      },
    },
    {
      field: { labelIds: true },
      title: "Labels",
      fieldType: FormFieldSchemaType.MultiSelectDropdown,
      stepId: "settings",
      dropdownModal: {
        type: Label,
        labelField: "name",
        valueField: "_id",
      },
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.AddCaseLabels);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.AddCaseLabels);
      },
    },
    {
      field: { tasks: true },
      title: "Tasks",
      // The most a step adds: SECURITY_PLAYBOOK_MAX_TASKS_PER_STEP.
      description:
        "One task a line, up to 20. A task the case has already is not added again.",
      fieldType: FormFieldSchemaType.LongText,
      stepId: "settings",
      placeholder: "Confirm the sign-in with the user",
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.AddCaseTasks);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.AddCaseTasks);
      },
    },
    {
      field: { assigneeUserId: true },
      // As the case's own Tasks page names who does a task.
      title: "Assign To",
      description:
        "Who does the tasks. Left empty, they are for whoever works the case.",
      fieldType: FormFieldSchemaType.PeoplePicker,
      stepId: "settings",
      peoplePicker: {
        kinds: [{ kind: PeoplePickerKind.User, valueKey: "assigneeUserId" }],
        isSinglePick: true,
        addButtonText: translationKey("Choose someone"),
        searchPlaceholder: translationKey("Search by name or email…"),
        emptyText: translationKey("No project members"),
      },
      required: false,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.AddCaseTasks);
      },
    },
    {
      field: { raisePriorityToId: true },
      title: "On a Match, Raise Priority To",
      description:
        "When an entity is a known indicator, the case's priority rises to at least this.",
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownOptions: getSecurityCasePriorityOptions(priorities, {
        keepId: keep("raisePriorityToId"),
      }),
      required: false,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.CheckThreatIntel);
      },
    },
    {
      field: { lookbackInHours: true },
      title: "Look Back (Hours)",
      description:
        "How far back to count each entity's events: from 1 hour to 720 hours (30 days).",
      fieldType: FormFieldSchemaType.Number,
      stepId: "settings",
      validation: {
        minValue: ENTITY_ACTIVITY_LOOKBACK_MIN_HOURS,
        maxValue: ENTITY_ACTIVITY_LOOKBACK_MAX_HOURS,
      },
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.LookUpEntityActivity,
        );
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.LookUpEntityActivity,
        );
      },
    },
    {
      field: { emailRecipients: true },
      title: "Recipients",
      description: "The people, and the members of the teams, to email.",
      fieldType: FormFieldSchemaType.PeoplePicker,
      stepId: "settings",
      peoplePicker: {
        kinds: [
          { kind: PeoplePickerKind.User, valueKey: "userIds" },
          { kind: PeoplePickerKind.Team, valueKey: "teamIds" },
        ],
        addButtonText: translationKey("Add recipient"),
        searchPlaceholder: translationKey("Search people or teams..."),
        emptyText: translationKey("No people or teams available."),
      },
      required: false,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.EmailPeople);
      },
    },
    {
      field: { channelName: true },
      title: "Channel",
      description: "The channel's name, without the #.",
      fieldType: FormFieldSchemaType.Text,
      stepId: "settings",
      placeholder: "security-alerts",
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.PostToSlack,
          SecurityPlaybookActionType.PostToMicrosoftTeams,
        );
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.PostToSlack,
          SecurityPlaybookActionType.PostToMicrosoftTeams,
        );
      },
    },
    {
      field: { microsoftTeamsTeamId: true },
      title: "Microsoft Teams Team ID",
      description:
        "The team the channel is in, by its ID: in Microsoft Teams, Get link to team, and copy the groupId from the link.",
      fieldType: FormFieldSchemaType.Text,
      stepId: "settings",
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.PostToMicrosoftTeams,
        );
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.PostToMicrosoftTeams,
        );
      },
    },
    {
      field: { message: true },
      title: "Message",
      description: <PlaceholderHelp lead={MESSAGE_PLACEHOLDER_LEAD} />,
      fieldType: FormFieldSchemaType.LongText,
      stepId: "settings",
      required: false,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.EmailPeople,
          SecurityPlaybookActionType.NotifyDataStoreOwners,
          SecurityPlaybookActionType.PostToSlack,
          SecurityPlaybookActionType.PostToMicrosoftTeams,
        );
      },
    },
    {
      field: { onCallPolicyId: true },
      title: "On-Call Policy",
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownModal: {
        type: OnCallDutyPolicy,
        labelField: "name",
        valueField: "_id",
        sort: { name: SortOrder.Ascending },
      },
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.PageOnCall);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.PageOnCall);
      },
    },
    {
      field: { incidentSeverityId: true },
      title: "Incident Severity",
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownModal: {
        type: IncidentSeverity,
        labelField: "name",
        valueField: "_id",
        sort: { order: SortOrder.Ascending },
      },
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.DeclareIncident);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.DeclareIncident);
      },
    },
    connectionField(
      SecurityEventConnectorProvider.OktaSystemLog,
      [
        SecurityPlaybookActionType.SuspendOktaUser,
        SecurityPlaybookActionType.EndOktaSessions,
        SecurityPlaybookActionType.UnsuspendOktaUser,
      ],
      translationKey(
        "The Okta connection to act through. Its API token needs permission to manage users. Add or test connections under Sources > Connections.",
      ),
    ),
    connectionField(
      SecurityEventConnectorProvider.CrowdStrikeFalcon,
      [
        SecurityPlaybookActionType.ContainCrowdStrikeHost,
        SecurityPlaybookActionType.LiftCrowdStrikeContainment,
      ],
      translationKey(
        "The CrowdStrike Falcon connection to act through. Its API client needs the Hosts write scope. Add or test connections under Sources > Connections.",
      ),
    ),
    connectionField(
      SecurityEventConnectorProvider.MicrosoftDefenderXdr,
      [
        SecurityPlaybookActionType.IsolateDefenderDevice,
        SecurityPlaybookActionType.ReleaseDefenderDevice,
      ],
      translationKey(
        "The Microsoft Defender XDR connection to act through. Its app needs the Machine.Isolate permission. Add or test connections under Sources > Connections.",
      ),
    ),
    connectionField(
      SecurityEventConnectorProvider.NeuVector,
      [
        SecurityPlaybookActionType.QuarantineNeuVectorWorkload,
        SecurityPlaybookActionType.UnquarantineNeuVectorWorkload,
      ],
      translationKey(
        "The NeuVector connection to act through. Add its Controller URL and API key under Sources > Connections.",
      ),
    ),
    connectionField(
      SecurityEventConnectorProvider.MicrosoftEntraId,
      [
        SecurityPlaybookActionType.DisableEntraIdUser,
        SecurityPlaybookActionType.SignOutEntraIdUser,
        SecurityPlaybookActionType.EnableEntraIdUser,
      ],
      translationKey(
        "The Microsoft Entra ID connection to act through. Its app needs the User.Read.All, User.EnableDisableAccount.All and User.RevokeSessions.All permissions. Add or test connections under Sources > Connections.",
      ),
    ),
    connectionField(
      SecurityEventConnectorProvider.GoogleWorkspace,
      [
        SecurityPlaybookActionType.SuspendGoogleWorkspaceUser,
        SecurityPlaybookActionType.SignOutGoogleWorkspaceUser,
        SecurityPlaybookActionType.UnsuspendGoogleWorkspaceUser,
      ],
      translationKey(
        "The Google Workspace connection to act through. Its domain-wide delegation needs the admin.directory.user and admin.directory.user.security scopes. Add or test connections under Sources > Connections.",
      ),
    ),
    {
      field: { isolationType: true },
      title: "Isolation",
      description:
        "Full cuts the device off from everything but Defender; Selective keeps Outlook, Teams and Skype working.",
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownOptions: DropdownUtil.getDropdownOptionsFromEnum(
        DefenderIsolationType,
      ),
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.IsolateDefenderDevice,
        );
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.IsolateDefenderDevice,
        );
      },
    },
    // Block the address (#10342): block or challenge it, and for how long - a day unless chosen.
    {
      field: { blockAction: true },
      title: ACTION_FIELD_TITLE,
      description: ACTION_FIELD_DESCRIPTION,
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownOptions: [
        { value: SecurityBlockAction.Block, label: ACTION_BLOCK_OPTION },
        {
          value: SecurityBlockAction.Challenge,
          label: ACTION_CHALLENGE_OPTION,
        },
      ],
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.BlockAddress);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.BlockAddress);
      },
    },
    {
      field: { duration: true },
      title: EXPIRES_FIELD_TITLE,
      description: PLAYBOOK_BLOCK_EXPIRES_DESCRIPTION,
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownOptions: getPlaybookBlockDurationOptions(translator),
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.BlockAddress);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.BlockAddress);
      },
    },
    {
      field: { url: true },
      title: "Webhook URL",
      description:
        "The case is posted to it as JSON, signed so the receiver can check it came from OneUptime. The step's menu has the secret, under Signing Secret.",
      fieldType: FormFieldSchemaType.URL,
      stepId: "settings",
      placeholder: "https://example.com/hooks/security",
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.SendWebhook);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.SendWebhook);
      },
    },
    {
      field: { workflowId: true },
      title: "Workflow",
      description:
        "A workflow that starts on a webhook. It receives the case as the webhook's body.",
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownModal: {
        type: Workflow,
        labelField: "name",
        valueField: "_id",
        sort: { name: SortOrder.Ascending },
      },
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.RunWorkflow);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.RunWorkflow);
      },
    },
    {
      field: { runbookId: true },
      title: "Runbook",
      description:
        "The runbook to start. A Bash step reads the case's address, user and host as $ONEUPTIME_INPUT_IP, $ONEUPTIME_INPUT_USER and $ONEUPTIME_INPUT_HOST.",
      fieldType: FormFieldSchemaType.Dropdown,
      stepId: "settings",
      dropdownModal: {
        type: Runbook,
        labelField: "name",
        valueField: "_id",
        sort: { name: SortOrder.Ascending },
      },
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.RunRunbook);
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.RunRunbook);
      },
    },
    {
      field: { statusPageIds: true },
      title: "Status Pages",
      fieldType: FormFieldSchemaType.MultiSelectDropdown,
      stepId: "settings",
      dropdownModal: {
        type: StatusPage,
        labelField: "name",
        valueField: "_id",
        sort: { name: SortOrder.Ascending },
      },
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.PostStatusPageAnnouncement,
        );
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.PostStatusPageAnnouncement,
        );
      },
    },
    {
      field: { announcementTitle: true },
      title: "Announcement Title",
      fieldType: FormFieldSchemaType.Text,
      stepId: "settings",
      placeholder: "We are investigating a security issue",
      validation: {
        maxLength: ANNOUNCEMENT_TITLE_MAX_LENGTH,
      },
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.PostStatusPageAnnouncement,
        );
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.PostStatusPageAnnouncement,
        );
      },
    },
    {
      field: { announcementDescription: true },
      title: "Announcement",
      description:
        "Markdown, posted as written: nothing from the case is added, so nothing about the investigation reaches a public page unless you write it here.",
      fieldType: FormFieldSchemaType.Markdown,
      stepId: "settings",
      required: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.PostStatusPageAnnouncement,
        );
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.PostStatusPageAnnouncement,
        );
      },
    },
    {
      field: { notifySubscribers: true },
      title: "Notify Subscribers",
      description:
        "Also tell the pages' subscribers, the way each subscribed. Off: the announcement only shows on the pages.",
      fieldType: FormFieldSchemaType.Toggle,
      stepId: "settings",
      required: false,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(
          values,
          SecurityPlaybookActionType.PostStatusPageAnnouncement,
        );
      },
    },
    {
      /*
       * Stop the run: why, in the playbook's own words, said on the case's
       * timeline when the run stops here. Nothing else to set.
       */
      field: { reason: true },
      title: "Why It Stops",
      description: "Said on the case's timeline when the run stops here.",
      fieldType: FormFieldSchemaType.Text,
      stepId: "settings",
      required: false,
      placeholder: "e.g. Threat intel knows nothing of the user",
      validation: {
        maxLength: SECURITY_PLAYBOOK_STOP_REASON_MAX_LENGTH,
      },
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.StopRun);
      },
    },
    {
      field: { requiresApproval: true },
      title: "Needs Approval",
      description:
        "Someone other than whoever started the run must approve this step on the case. Containment steps always need it unless a Security Admin turns it off.",
      fieldType: FormFieldSchemaType.Toggle,
      stepId: "settings",
      required: false,
      showHorizontalRuleAbove: true,
      // A step that stops the run does nothing to approve.
      showIf: (values: FormValues<JSONObject>): boolean => {
        return (
          !isAction(values, SecurityPlaybookActionType.StopRun) &&
          isApprovalSwitchOffered(
            values[STEP_ACTION_KEY],
            options.mayTurnOffContainmentApproval,
          )
        );
      },
    },
    {
      field: { [CONTAINMENT_APPROVAL_NOTE_KEY]: true },
      title: "Needs Approval",
      fieldType: FormFieldSchemaType.CustomComponent,
      stepId: "settings",
      required: false,
      hideOptionalLabel: true,
      showHorizontalRuleAbove: true,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return !isApprovalSwitchOffered(
          values[STEP_ACTION_KEY],
          options.mayTurnOffContainmentApproval,
        );
      },
      getCustomElement: (values: FormValues<JSONObject>): ReactElement => {
        return (
          <ContainmentApprovalNote
            isOff={values["requiresApproval"] === false}
          />
        );
      },
    },
    /*
     * How the webhook's certificate is checked, under More fields as a
     * Runbook HTTP step's and a workflow API step's are (#10440), named and
     * worded as there: the switch skips every check, and the CA certificate,
     * the safer way, is shown while the switch is off.
     */
    {
      field: { allowSelfSignedCertificates: true },
      title: "Allow self-signed certificates",
      description:
        "Skips certificate checks for this step's request, so self-signed certificates work, but anyone on the network path could read or change the request.",
      fieldType: FormFieldSchemaType.Toggle,
      stepId: "settings",
      required: false,
      collapsibleSection: howItRuns,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return isAction(values, SecurityPlaybookActionType.SendWebhook);
      },
    },
    {
      field: { caCertificate: true },
      title: "CA certificate",
      description:
        "The step trusts only this certificate (PEM): that of the CA that signed the server's certificate, or the server's own when it is self-signed.",
      fieldType: FormFieldSchemaType.LongText,
      stepId: "settings",
      placeholder: CA_CERTIFICATE_PLACEHOLDER,
      required: false,
      collapsibleSection: howItRuns,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return (
          isAction(values, SecurityPlaybookActionType.SendWebhook) &&
          values["allowSelfSignedCertificates"] !== true
        );
      },
      // The save refuses what this says, in the same words.
      customValidation: (values: FormValues<JSONObject>): string | null => {
        const text: string =
          typeof values["caCertificate"] === "string"
            ? (values["caCertificate"] as string).trim()
            : "";
        const problem: CaCertificatePemProblem | null = text
          ? getCaCertificatePemShapeProblem(text)
          : null;

        if (!problem) {
          return null;
        }

        const message: string = PLAYBOOK_CA_CERTIFICATE_PROBLEMS[problem];

        return translator?.translateText(message) || message;
      },
    },
    {
      field: { [RUN_IF_KEY]: true },
      title: "Run This Step",
      description:
        "Always, or only after earlier steps' results: contain only what threat intel knows is bad, and do something else when it finds nothing.",
      fieldType: FormFieldSchemaType.MultiSelectDropdown,
      stepId: "settings",
      dropdownOptions: translator
        ? getRunIfOptions({
            earlierSteps,
            step: options.step,
            translator,
          })
        : [],
      /*
       * It always says when the step runs: Always, unless results are
       * picked. So it carries no "(Optional)", and cleared it reads Always
       * - which is what a step with nothing picked does.
       */
      required: false,
      hideOptionalLabel: true,
      placeholder: RUN_ALWAYS_LABEL,
      collapsibleSection: howItRuns,
      // Folded, the line says what it waits on in the step card's words.
      ...(translator
        ? {
            getFoldedValue: (values: FormValues<JSONObject>): string | null => {
              return describeRunIfFormValue({
                value: values[RUN_IF_KEY],
                match: values[RUN_IF_MATCH_KEY],
                earlierSteps,
                translator,
              });
            },
          }
        : {}),
      // The first step has nothing before it to wait on.
      showIf: (values: FormValues<JSONObject>): boolean => {
        return (
          earlierSteps.length > 0 ||
          readRunIfFormValues(values[RUN_IF_KEY]).length > 0
        );
      },
    },
    {
      /*
       * Two results or more: whether the step waits for all of them, or
       * runs on any one. Asked only then.
       */
      field: { [RUN_IF_MATCH_KEY]: true },
      title: "Run When",
      fieldType: FormFieldSchemaType.RadioButton,
      stepId: "settings",
      radioButtonOptions: [
        {
          value: SecurityPlaybookConditionMatch.All,
          title: RUN_WHEN_ALL_LABEL,
        },
        {
          value: SecurityPlaybookConditionMatch.Any,
          title: RUN_WHEN_ANY_LABEL,
        },
      ],
      defaultValue: SecurityPlaybookConditionMatch.All,
      required: false,
      hideOptionalLabel: true,
      collapsibleSection: howItRuns,
      showIf: (values: FormValues<JSONObject>): boolean => {
        return waitsOnSeveralResults(values as JSONObject);
      },
    },
    {
      field: { continueOnFailure: true },
      title: "Carry On If It Fails",
      description:
        "Run the next step even if this one fails. Off: a failed step stops the run.",
      fieldType: FormFieldSchemaType.Toggle,
      stepId: "settings",
      required: false,
      collapsibleSection: howItRuns,
      // A step that stops the run never fails.
      showIf: (values: FormValues<JSONObject>): boolean => {
        return !isAction(values, SecurityPlaybookActionType.StopRun);
      },
    },
  ];
}

/*
 * Adds a step to a playbook or changes one. A new step starts with what it
 * does, picked from cards grouped the way a response goes; then its
 * settings. The step is checked against the same rules the server saves it
 * with, so a missing channel or connection is said here.
 */
const SecurityPlaybookStepDialog: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [error, setError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const pickedAction: MutableRefObject<string | undefined> = useRef<
    string | undefined
  >(props.step?.action);
  const isNew: boolean = !props.step;
  const definition: SecurityPlaybookActionDefinition | undefined = props.step
    ? getSecurityPlaybookAction(props.step.action)
    : undefined;
  const { title, description } = getStepDialogWords({
    definition: definition,
    index: props.index,
    isNew: isNew,
    translator: translator,
  });

  const actionField: Field<JSONObject> = {
    field: { [STEP_ACTION_KEY]: true },
    title: "What should this step do?",
    fieldType: FormFieldSchemaType.CardSelect,
    stepId: "action",
    cardSelectOptions: getActionCardGroups(),
    cardSelectSearchable: true,
    cardSelectSearchPlaceholder: "Search actions",
    required: true,
  };

  return (
    <BasicFormModal<JSONObject>
      title={title}
      description={description}
      modalWidth={ModalWidth.Large}
      submitButtonText={isNew ? "Add Step" : "Save Step"}
      isLoading={isLoading}
      error={error}
      onClose={props.onClose}
      formProps={{
        name: "security-playbook-step",
        initialValues: props.step
          ? stepToFormValues(props.step)
          : {
              requiresApproval: false,
              continueOnFailure: false,
              [RUN_IF_KEY]: [],
              [RUN_IF_MATCH_KEY]: SecurityPlaybookConditionMatch.All,
            },
        onChange: (
          values: FormValues<JSONObject>,
          setNewFormValues: (newValues: FormValues<JSONObject>) => void,
        ) => {
          const action: unknown = values[STEP_ACTION_KEY];

          // A newly picked action brings its own defaults: disruptive ones wait for approval.
          if (
            isNew &&
            typeof action === "string" &&
            action !== pickedAction.current &&
            isSecurityPlaybookActionType(action)
          ) {
            pickedAction.current = action;
            setNewFormValues({
              ...values,
              ...getNewStepFormValues(action),
            } as FormValues<JSONObject>);
          }
        },
        steps: isNew
          ? [
              { title: "Action", id: "action" },
              { title: "Settings", id: "settings" },
            ]
          : [{ title: "Settings", id: "settings" }],
        fields: [
          ...(isNew ? [actionField] : []),
          ...getStepSettingsFields(props.connections, {
            mayTurnOffContainmentApproval: PermissionGate.holdsAnyOf(
              TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS,
            ),
            caseValues: props.caseValues,
            step: props.step,
            earlierSteps: props.earlierSteps,
            translator,
          }),
        ],
      }}
      onSubmit={async (values: FormValues<JSONObject>) => {
        setError("");

        let step: SecurityPlaybookStep;

        try {
          step = formValuesToStep({
            values: values as JSONObject,
            stepId: props.step?.id,
            index: props.index,
          });
        } catch (err) {
          setError(err instanceof Error ? err.message : String(err));
          return;
        }

        setIsLoading(true);

        try {
          await props.onSubmit(step);
        } catch (err) {
          setError(err instanceof Error ? err.message : String(err));
        }

        setIsLoading(false);
      }}
    />
  );
};

export default SecurityPlaybookStepDialog;
