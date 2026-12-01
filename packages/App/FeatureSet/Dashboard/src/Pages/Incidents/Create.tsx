import PageMap from "../../Utils/PageMap";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import ArchivedValuePicker from "Common/UI/Utils/ArchivedValuePicker";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageComponentProps from "../PageComponentProps";
import OneUptimeDate from "Common/Types/Date";
import Route from "Common/Types/API/Route";
import Incident from "Common/Models/DatabaseModels/Incident";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  RefObject,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import ModelForm, {
  FormType,
  ModelField,
} from "Common/UI/Components/Forms/ModelForm";
import {
  BasicFormHandle,
  FormProps,
} from "Common/UI/Components/Forms/BasicForm";
import Navigation from "Common/UI/Utils/Navigation";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Card from "Common/UI/Components/Card/Card";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import Host from "Common/Models/DatabaseModels/Host";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Service from "Common/Models/DatabaseModels/Service";
import MonitorLinkedResourcesPrefill, {
  MonitorLinkedResourcesPrefillState,
  useMonitorLinkedResourcesPrefillState,
} from "../../Components/AffectedResources/MonitorLinkedResourcesPrefill";
import { INCIDENT_PREFILL_PAYLOAD_KEYS } from "../../Components/AffectedResources/MonitorLinkedResourcesPrefillRules";
import AffectedResourcesPicker, {
  AffectedResourceType,
  isAffectedResourcesPayload,
} from "../../Components/AffectedResources/AffectedResourcesPicker";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import ProjectUtil from "Common/UI/Utils/Project";
import Label from "Common/Models/DatabaseModels/Label";
import getLabelsFormField from "../../Utils/Form/LabelsFormField";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import IncidentTemplate from "Common/Models/DatabaseModels/IncidentTemplate";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import IncidentTemplateOwnerTeam from "Common/Models/DatabaseModels/IncidentTemplateOwnerTeam";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IncidentTemplateOwnerUser from "Common/Models/DatabaseModels/IncidentTemplateOwnerUser";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import API from "Common/UI/Utils/API/API";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FetchLabels from "../../Components/Label/FetchLabels";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import FetchMonitorStatuses from "../../Components/MonitorStatus/FetchMonitorStatuses";
import FetchOnCallDutyPolicies from "../../Components/OnCallPolicy/FetchOnCallPolicies";
import FetchIncidentSeverities from "../../Components/IncidentSeverity/FetchIncidentSeverity";
import FetchIncidentState from "../../Components/IncidentState/FetchIncidentState";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import IncidentRoleFormField, {
  RoleAssignment,
} from "../../Components/Incident/IncidentRoleFormField";
import FetchIncidentRoleAssignments from "../../Components/IncidentRole/FetchIncidentRoleAssignments";
import {
  CustomElementProps,
  FieldFooterProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import IncidentMember from "Common/Models/DatabaseModels/IncidentMember";
import IncidentRole from "Common/Models/DatabaseModels/IncidentRole";
import UserUtil from "Common/UI/Utils/User";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import Includes from "Common/Types/BaseDatabase/Includes";
import AlertBanner, { AlertType } from "Common/UI/Components/Alerts/Alert";
import AlertElement from "../../Components/Alert/Alert";
import {
  INCIDENT_ACKNOWLEDGE_ALERTS_TO_LINK_KEY,
  INCIDENT_ALERT_IDS_TO_LINK_KEY,
  INCIDENT_CARRY_OVER_ALERT_OWNERS_KEY,
  INCIDENT_CREATE_ALERT_IDS_QUERY_PARAM,
  MAX_ALERTS_PER_INCIDENT_LINK_ACTION,
} from "Common/Types/Incident/IncidentAlertLink";
import IncidentFromAlerts, {
  AlertForIncidentPrefill,
  AlertOwnerIds,
  AlertsToAcknowledge,
  AlertStateForAcknowledgement,
  IncidentPrefillFromAlerts,
  NamedResource,
  ParsedAlertIds,
  SeverityForMapping,
} from "Common/Utils/Incident/IncidentFromAlerts";
import IconProp from "Common/Types/Icon/IconProp";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import FetchStatusPages from "../../Components/StatusPage/FetchStatusPages";
import SubscriberAudienceSummary from "../../Components/Incident/SubscriberAudienceSummary";
import { SubscriberAudienceRequest } from "../../Components/Incident/useSubscriberAudience";
import BooleanValue from "Common/UI/Components/Detail/BooleanValue";
import SubscriberNotificationPreviewButton from "../../Components/Incident/SubscriberNotificationPreviewButton";
import { getIncidentCreatedPreviewRequest } from "../../Components/Incident/SubscriberNotificationPreviewRequests";
import useDeclareIncidentDefaults, {
  DeclareIncidentDefaults,
} from "../../Components/Incident/useDeclareIncidentDefaults";
import { getNotifyBoxDescription } from "../../Components/Incident/NewIncidentNotifyDefaultCopy";
import {
  getInitialStateDescription,
  NO_POLICY_STARTS_ACKNOWLEDGED_NOTE,
  NO_POLICY_STARTS_ACKNOWLEDGED_NOTE_TEST_ID,
  STARTS_ACKNOWLEDGED_SUMMARY,
  STARTS_WHERE_POLICIES_PAGE_SUMMARY,
} from "../../Components/Incident/IncidentDeclaredByHandStartCopy";
import IncidentDeclaredByHandStart, {
  INCIDENT_DECLARED_BY_HAND_KEY,
} from "Common/Types/Incident/IncidentDeclaredByHandStart";
import IncidentOnCallPolicyRequirement from "Common/Types/Incident/IncidentOnCallPolicyRequirement";
import { STATE_LISTS, StateListType } from "Common/Utils/StateOrder";
import StartingStageUtil, { StartingStage } from "Common/Utils/StartingStage";
import {
  NO_ON_CALL_POLICY_READ_ACCESS_NOTE,
  NO_ON_CALL_POLICY_READ_ACCESS_NOTE_TEST_ID,
  OPTIONAL_FOR_NON_OPEN_STATE_NOTE,
  OPTIONAL_FOR_NON_OPEN_STATE_NOTE_TEST_ID,
} from "../../Components/Incident/IncidentOnCallPolicyRequirementCopy";
import NotifySubscribersChangeToYes from "../../Components/Incident/NotifySubscribersChangeToYes";
import IncidentStatusPageScopeCopy from "../../Components/Incident/IncidentStatusPageScopeCopy";
import {
  StatusPagesNotListingMonitorsWarning,
  TranslatedScopeNotice,
  TranslatedScopeText,
} from "../../Components/Incident/IncidentStatusPageScopeNotices";
import {
  getIdsFromFormValue,
  isScopedToDeletedStatusPages,
} from "../../Components/Incident/IncidentStatusPageScopeForm";
import {
  hasPickedMonitors,
  omitMonitorStatusWithoutMonitors,
} from "../../Components/Incident/ChangeMonitorStatusField";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import CheckboxElement from "Common/UI/Components/Checkbox/Checkbox";
import {
  ACKNOWLEDGED_ALERTS_NO_ON_CALL_NOTE,
  getAcknowledgeAlertsDescription,
  getAcknowledgeAlertsGate,
  getAcknowledgeAlertsTitle,
  getAlertsKeepEscalatingNote,
} from "../../Components/Incident/AcknowledgeAlertsOnDeclare";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import IncidentAlert from "Common/Models/DatabaseModels/IncidentAlert";
import AlertOwnerTeam from "Common/Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "Common/Models/DatabaseModels/AlertOwnerUser";
import IncidentOwnerTeam from "Common/Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "Common/Models/DatabaseModels/IncidentOwnerUser";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import { PeopleListFromIds } from "Common/UI/Components/PeoplePicker/PeopleList";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import {
  AlertOwnersOnDeclare,
  getAlertOwnersOnDeclare,
  getAlertOwnersOnDeclareSentence,
  isOwnersFieldTheAlertOwnersSource,
  NO_ALERT_OWNERS_ON_DECLARE,
  PRIVATE_INCIDENT_FROM_ALERTS,
} from "../../Components/Incident/AlertOwnersOnDeclare";
import Link from "Common/UI/Components/Link/Link";
import { FormStep } from "Common/UI/Components/Forms/Types/FormStep";
import {
  buildCustomFieldModelFormFields,
  getCustomFieldFormInitialValues,
  packCustomFieldFormValues,
  removeCustomFieldFormKeys,
} from "Common/UI/Components/CustomFields/CustomFieldModelFormFields";
import { keepValidCustomFieldValues } from "Common/Types/CustomField/CustomFieldValueValidator";
import {
  applyTemplateCustomFieldCreateSettings,
  CustomFieldCreateSettings,
  readCustomFieldCreateSettings,
} from "Common/Types/CustomField/CustomFieldCreateSettings";
import {
  fetchIncidentCustomFieldDefinitions,
  getDetailsStepDefinitions,
  IncidentCustomFieldDefinition,
  INCIDENT_DETAILS_STEP_ID,
  INCIDENT_DETAILS_STEP_TITLE,
  isAskedOnIncidentForm,
} from "../../Components/Incident/IncidentCustomFieldDefinitions";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  translateTemplate,
  translateTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import {
  CreatedRecordKind,
  pickRecordToCreateFrom,
} from "../../Components/CreateFromRecord/CreateFromRecord";
import useRecordToCreateFrom, {
  RecordToCreateFromState,
} from "../../Components/CreateFromRecord/useRecordToCreateFrom";
import getOwnersFormField from "Common/UI/Components/PeoplePicker/OwnersFormField";
import { getOwnersOnCreateFieldOptions } from "../../Components/OwnersOnCreate/OwnersOnCreateField";
import { OwnerRulePreviewEvent } from "Common/Types/Rules/OwnerRulePreview";
import {
  applyTelemetryIncidentPrefill,
  readTelemetryIncidentPrefill,
  TelemetryIncidentPrefill,
} from "../../Components/Telemetry/TelemetryIncidentPrefill";

/*
 * The fetched models, reduced to the plain shapes the prefill rules work on.
 */
type ToNamedResourceFunction = (resource: {
  _id?: string | undefined;
  name?: string | undefined;
}) => NamedResource;

const toNamedResource: ToNamedResourceFunction = (resource: {
  _id?: string | undefined;
  name?: string | undefined;
}): NamedResource => {
  return {
    _id: resource._id?.toString() || "",
    name: resource.name?.toString() || "",
  };
};

type ToAlertForPrefillFunction = (alert: Alert) => AlertForIncidentPrefill;

const toAlertForPrefill: ToAlertForPrefillFunction = (
  alert: Alert,
): AlertForIncidentPrefill => {
  return {
    id: alert._id?.toString() || "",
    title: alert.title,
    description: alert.description,
    alertNumber: alert.alertNumber,
    alertNumberWithPrefix: alert.alertNumberWithPrefix,
    alertSeverityId: alert.alertSeverityId?.toString(),
    monitor: alert.monitor?._id ? toNamedResource(alert.monitor) : undefined,
    hosts: (alert.hosts || []).map(toNamedResource),
    kubernetesClusters: (alert.kubernetesClusters || []).map(toNamedResource),
    dockerHosts: (alert.dockerHosts || []).map(toNamedResource),
    podmanHosts: (alert.podmanHosts || []).map(toNamedResource),
    services: (alert.services || []).map(toNamedResource),
    /*
     * An archived label stays on the alert: nobody can pick it for the new
     * incident, and the server would refuse the incident for it.
     */
    labelIds: ArchivedValuePicker.getLiveValues(alert.labels || [])
      .map((label: Label): string => {
        return label._id?.toString() || "";
      })
      .filter((labelId: string): boolean => {
        return Boolean(labelId);
      }),
    isPrivate: Boolean(alert.isPrivate),
  };
};

type ToSeverityForMappingFunction = (
  severity: AlertSeverity | IncidentSeverity,
) => SeverityForMapping;

const toSeverityForMapping: ToSeverityForMappingFunction = (
  severity: AlertSeverity | IncidentSeverity,
): SeverityForMapping => {
  return {
    id: severity._id?.toString() || "",
    name: severity.name,
    order: severity.order,
  };
};

type IncidentFormPredicate = (values: FormValues<Incident>) => boolean;

/*
 * 'Notify Status Page Subscribers', which starts as the project says
 * (useDeclareIncidentDefaults): ticked unless the project turned that off.
 */
const isNotifyTicked: IncidentFormPredicate = (
  values: FormValues<Incident>,
): boolean => {
  return (
    (values as Record<string, unknown>)[
      "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated"
    ] !== false
  );
};

/*
 * Whether status page subscribers can hear about the incident being
 * declared at all: notifying is on, and it is not private - private
 * incidents are hidden from every status page.
 */
const isNotifyingSubscribers: IncidentFormPredicate = (
  values: FormValues<Incident>,
): boolean => {
  return (
    isNotifyTicked(values) &&
    (values as Record<string, unknown>)["isPrivate"] !== true
  );
};

/*
 * Status pages show an incident, and tell their subscribers, through its
 * monitors - and Change Monitor Status to is asked only once there is one.
 */
const hasMonitors: IncidentFormPredicate = (
  values: FormValues<Incident>,
): boolean => {
  return hasPickedMonitors(values);
};

/*
 * What "Will notify" asks about for the incident as the form stands: its
 * monitors and the status pages it is limited to. Nothing is asked, and so
 * nothing is shown, when nothing will be sent whatever the audience
 * (notifying is off, or the incident will be private - the boxes right there
 * say so), or when the form names neither a monitor nor a status page: the
 * incident can reach no status page then, and has no scope to get wrong.
 */
type GetAudienceRequestFunction = (
  values: FormValues<Incident>,
) => SubscriberAudienceRequest | null;

const getAudienceRequest: GetAudienceRequestFunction = (
  values: FormValues<Incident>,
): SubscriberAudienceRequest | null => {
  if (!isNotifyingSubscribers(values)) {
    return null;
  }

  if (
    !hasMonitors(values) &&
    getIdsFromFormValue(values.statusPages).length === 0
  ) {
    return null;
  }

  return {
    monitorIds: values.monitors,
    statusPageIds: values.statusPages,
  };
};

/*
 * "Will notify: ..." for the incident as the form stands. It says nothing
 * when no status page subscriber was going to hear about the incident
 * anyway (no monitors, no status page that lists them, no subscribers yet),
 * and warns only when the status page scope keeps pages from being told.
 */
type GetAudienceSummaryFunction = (
  values: FormValues<Incident>,
) => ReactElement;

const getAudienceSummary: GetAudienceSummaryFunction = (
  values: FormValues<Incident>,
): ReactElement => {
  return (
    <SubscriberAudienceSummary
      dataTestId="incident-create-subscriber-audience"
      request={getAudienceRequest(values)}
    />
  );
};

/*
 * A private incident shows on no status page, not even the ones it is
 * limited to. Said under Private Incident (in More fields, on the first
 * step) and under the status page picker (in More fields on the next):
 * each says it on its own step, so whichever of the two is set second says
 * it where it is set.
 */
type GetPrivateScopeWarningFunction = (
  values: FormValues<Incident>,
) => ReactElement | undefined;

const getPrivateScopeWarning: GetPrivateScopeWarningFunction = (
  values: FormValues<Incident>,
): ReactElement | undefined => {
  if (
    (values as Record<string, unknown>)["isPrivate"] !== true ||
    getIdsFromFormValue(values.statusPages).length === 0
  ) {
    return undefined;
  }

  return (
    <TranslatedScopeNotice
      text={IncidentStatusPageScopeCopy.privateIncidentWarning}
      dataTestId="incident-create-private-scope-warning"
    />
  );
};

/*
 * Declaring an incident asks for what it cannot be declared without - a
 * title and a severity - and the description its status page shows. The
 * options most declarations never touch are folded under one "More fields"
 * header at the end of their step: when it was declared, the state it starts
 * in, its labels, whether it is private and its owners - the declarer's own
 * teams one click away - on Incident Details; the status
 * pages it is limited to and whether their subscribers are notified on
 * Resources Affected (the maintainer: "Limit to these status pages and
 * notify subscribers should be in advanced"). Folded, the header lists them
 * by name and shows each one that holds something (a template's labels,
 * owners or status pages, a private alert's privacy, the notify box moved
 * away from where the project starts it) with its value, and it opens by
 * itself when one fails validation. The
 * review step lists a folded option only when it is set - except whether
 * subscribers are notified, which it always lists, with who that reaches and
 * a preview of what they will be sent, and the owners, which it always
 * lists with the owner rules that will add more (OwnersOnCreate).
 */
const advancedSection: FormFieldCollapsibleSection<Incident> =
  getAdvancedFormSection<Incident>();

/*
 * The "Resources Affected" step asks for the incident's monitors apart from
 * everything else it affects - "monitors and other affected resources as
 * seperate things (so change monitor state to makes more sense)", as the
 * maintainer put it: status pages show an incident through its monitors,
 * and Change Monitor Status to acts on them alone.
 *
 * Together the two pickers offer what the incident's own Edit offers, split
 * the same way, so an incident declared from a Proxmox cluster's, a
 * vCenter's, an XCP-ng pool's, a Ceph or Docker Swarm cluster's, a storage
 * array's or an IoT fleet's Incidents tab keeps it picked
 * (Components/CreateFromRecord). Each editor and its review step's read-only
 * picker take the same list, so the summary names every type the editor lets
 * the user pick.
 */
const MONITOR_RESOURCE_TYPES: Array<AffectedResourceType> = ["Monitor"];

const OTHER_AFFECTED_RESOURCE_TYPES: Array<AffectedResourceType> = [
  "Host",
  "NetworkDevice",
  "KubernetesCluster",
  "DockerHost",
  "PodmanHost",
  "ProxmoxCluster",
  "OpenStackCloud",
  "VMwareVCenter",
  "XcpNgPool",
  "CephCluster",
  "StorageArray",
  "DockerSwarmCluster",
  "IoTFleet",
  "DatabaseServer",
  "CloudResource",
  "Service",
];

// People first, then teams, as the Owners field lists them.
const ALERT_OWNER_KINDS: Array<PeoplePickerKind> = [
  PeoplePickerKind.User,
  PeoplePickerKind.Team,
];

/*
 * The alerts' owners as the page read them: the ones of the alerts it
 * links, worked out once it knows which alerts those are.
 */
interface AlertOwnersRead {
  ownersOf: (linkedAlertIds: Array<string>) => AlertOwnerIds;
}

type GetAlreadyLinkedNoteFunction = (
  alerts: Array<Alert>,
  incidentsLinkedToAlerts: Map<string, Array<Incident>>,
) => string;

/*
 * When every alert already has an incident there is nothing left to link,
 * so the useful step is that incident; when only some do, the others can
 * still be linked to it instead of declaring another one.
 */
const getAlreadyLinkedNote: GetAlreadyLinkedNoteFunction = (
  alerts: Array<Alert>,
  incidentsLinkedToAlerts: Map<string, Array<Incident>>,
): string => {
  const isEveryAlertLinked: boolean = alerts.every((alert: Alert): boolean => {
    return (
      (incidentsLinkedToAlerts.get(alert._id?.toString() || "") || []).length >
      0
    );
  });

  if (isEveryAlertLinked) {
    return alerts.length === 1
      ? translateTemplate(
          "This alert is already linked to an incident. If it is the same problem, update that incident instead of declaring another one.",
        )
      : translateTemplate(
          "These alerts are already linked to incidents. If it is the same problem, update that incident instead of declaring another one.",
        );
  }

  return translateTemplate(
    "Some of these alerts are already linked to an incident. If it is the same problem, link the other alerts to that incident from the alerts list instead of declaring another one.",
  );
};

type GetIncidentReferenceFunction = (incident: Incident) => string;

// "Incident INC-42" / "Incident #42", as the link pages list incidents.
const getIncidentReference: GetIncidentReferenceFunction = (
  incident: Incident,
): string => {
  if (incident.incidentNumberWithPrefix) {
    return translateTemplate("Incident {{number}}", {
      number: incident.incidentNumberWithPrefix,
    });
  }

  if (typeof incident.incidentNumber === "number") {
    return translateTemplate("Incident #{{number}}", {
      number: incident.incidentNumber,
    });
  }

  return translateTerm("Incident");
};

const IncidentCreate: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  // What the picked monitors' linked resources added (survives step changes).
  const linkedResourcesPrefill: MutableRefObject<MonitorLinkedResourcesPrefillState> =
    useMonitorLinkedResourcesPrefillState();

  const translator: Translator = useTranslator();
  const [isLoading, setIsLoading] = useState<boolean>(true);
  // Declaring from a template whose status pages have all been deleted.
  const [
    isTemplateScopedToDeletedStatusPages,
    setIsTemplateScopedToDeletedStatusPages,
  ] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const roleAssignmentsRef: React.MutableRefObject<Array<RoleAssignment>> =
    useRef<Array<RoleAssignment>>([]);

  const [initialValuesForIncident, setInitialValuesForIncident] =
    useState<JSONObject>({});

  /*
   * The project's incident custom fields. The ones marked "Show on Create"
   * are asked for in the Details step; the form waits for them, because it
   * latches its steps and initial values on first render. A project that
   * cannot read them (no custom fields on its plan, or no permission) simply
   * gets no Details step.
   */
  const [customFieldDefinitions, setCustomFieldDefinitions] = useState<
    Array<IncidentCustomFieldDefinition>
  >([]);
  const [isLoadingCustomFieldDefinitions, setIsLoadingCustomFieldDefinitions] =
    useState<boolean>(true);

  // The custom field values of the template the incident is declared from.
  const [templateCustomFields, setTemplateCustomFields] = useState<JSONObject>(
    {},
  );

  /*
   * How that template changes which fields the Details step asks for, and
   * requires (its Custom Fields on Create), keyed by each field's template
   * variable key. Without a template there are none, and every field
   * follows its own Show on Create and Required on Create.
   */
  const [templateCustomFieldSettings, setTemplateCustomFieldSettings] =
    useState<CustomFieldCreateSettings>({});

  /*
   * The alerts this incident is being declared from (`?alertIds=`), in the
   * order the link listed them. Only alerts that could be read are kept: the
   * server refuses the whole declaration over an alert it cannot find, so an
   * alert deleted since the link was made must not take the incident down
   * with it.
   */
  const [alertsToLink, setAlertsToLink] = useState<Array<Alert>>([]);
  const [missingAlertCount, setMissingAlertCount] = useState<number>(0);
  const [wereAlertIdsTruncated, setWereAlertIdsTruncated] =
    useState<boolean>(false);
  /*
   * A private alert makes the declared incident private, and a private
   * incident is visible only to its owners (and project admins). The server
   * makes the alerts' owners the incident's owners, so the people who could
   * see the alert can see the incident; the banner says so up front.
   */
  const [isPrivateFromAlerts, setIsPrivateFromAlerts] =
    useState<boolean>(false);
  /*
   * The alerts' owners own the incident too (#10867): in the Owners field,
   * where the declarer can change them, or added by OneUptime as it is
   * declared when the declarer may not add owners (AlertOwnersOnDeclare).
   * The banner names them either way.
   */
  const [alertOwnersOnDeclare, setAlertOwnersOnDeclare] =
    useState<AlertOwnersOnDeclare>(NO_ALERT_OWNERS_ON_DECLARE);
  /*
   * Declaring the incident does not, on its own, stop the alerts escalating:
   * only acknowledging an alert does. So the page offers to acknowledge the
   * alerts that are not acknowledged yet as the incident is declared, ticked
   * by default - whoever declares an incident from an alert is responding to
   * it. Null when that is not on offer (every alert is acknowledged already,
   * or the alert states could not be read).
   */
  const [alertsToAcknowledge, setAlertsToAcknowledge] =
    useState<AlertsToAcknowledge | null>(null);
  const [shouldAcknowledgeAlerts, setShouldAcknowledgeAlerts] =
    useState<boolean>(true);
  /*
   * Incidents the alerts are already linked to, by alert id. Declaring is a
   * click away on an alert's page, and several responders can land on the
   * same alert in an outage, so the banner says when an alert already has an
   * incident - a hint, never a block.
   */
  const [incidentsLinkedToAlerts, setIncidentsLinkedToAlerts] = useState<
    Map<string, Array<Incident>>
  >(new Map());

  /*
   * Declared At starts at the moment the page opened. Kept fixed rather than
   * read again on every render, so the Advanced section can tell a time
   * someone set (it says "Configured") from the one it started with.
   */
  const [formOpenedAt] = useState<Date>(() => {
    return OneUptimeDate.getCurrentDate();
  });

  /*
   * The monitor, host or other resource whose Incidents tab the page was
   * opened from (?monitorId=, ?hostId=, ...): picked on Resources Affected,
   * ahead of a template's resources, and the breadcrumbs go back through
   * its tab. Opened from the project's list, there is none.
   */
  const recordToCreateFrom: RecordToCreateFromState = useRecordToCreateFrom(
    CreatedRecordKind.Incident,
  );

  /*
   * What the project says about an incident someone declares, read once as
   * the page opens (useDeclareIncidentDefaults): whether 'Notify Status Page
   * Subscribers' starts ticked (Incidents > Settings > Subscriber
   * Notifications; ticked when it cannot be read), and whether an incident
   * declared by hand that pages no one starts acknowledged (Incidents >
   * Settings > Incident State, #11137; off when it cannot be read). The
   * server decides where the incident starts; the page says what it will
   * decide - under Initial State, under On-Call Policy and on the review.
   * The form waits for it, since it latches where its boxes start.
   */
  const declareDefaults: DeclareIncidentDefaults = useDeclareIncidentDefaults();

  /*
   * Whether the template the incident is declared from names a state - even
   * an archived one, which Initial State is not prefilled with: the server
   * starts the incident there, so the switch has no say.
   */
  const [doesTemplateNameState, setDoesTemplateNameState] =
    useState<boolean>(false);
  const [templateInitialStateId, setTemplateInitialStateId] = useState<
    string | null
  >(null);

  /*
   * The project's incident states, read only when the project requires an
   * on-call policy on declare (#11488), so the form knows whether a picked
   * (or template's) Initial State starts already acknowledged or resolved
   * (which never pages on-call and leaves On-Call Policy optional).
   */
  const [incidentStates, setIncidentStates] = useState<Array<IncidentState>>(
    [],
  );
  const [hasLoadedIncidentStates, setHasLoadedIncidentStates] =
    useState<boolean>(false);

  useEffect(() => {
    if (!declareDefaults.isOnCallPolicyRequired) {
      setIncidentStates([]);
      setHasLoadedIncidentStates(false);
      return;
    }

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      setIncidentStates([]);
      setHasLoadedIncidentStates(true);
      return;
    }

    let isCurrent: boolean = true;

    const loadStates: () => Promise<void> = async (): Promise<void> => {
      try {
        const result: ListResult<IncidentState> =
          await ModelAPI.getList<IncidentState>({
            modelType: IncidentState,
            query: {
              projectId: projectId,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              _id: true,
              order: true,
              isCreatedState: true,
              isAcknowledgedState: true,
              isResolvedState: true,
            },
            sort: {
              order: SortOrder.Ascending,
            },
          });

        if (isCurrent) {
          setIncidentStates(result.data || []);
        }
      } catch {
        // Unable to read states: fall back to Open and let the server decide.
        if (isCurrent) {
          setIncidentStates([]);
        }
      }

      if (isCurrent) {
        setHasLoadedIncidentStates(true);
      }
    };

    void loadStates();

    return () => {
      isCurrent = false;
    };
  }, [declareDefaults.isOnCallPolicyRequired]);

  const canReadOnCallPolicies: PermissionGateResult = PermissionGate.check(
    new OnCallDutyPolicy(),
    ModelAction.Read,
  );

  // When an on-call policy is required, every open incident declared by hand pages.
  const isDeclaredByHandAcknowledgedActive: boolean =
    declareDefaults.isDeclaredByHandAcknowledged &&
    !declareDefaults.isOnCallPolicyRequired;

  const getEffectiveStartingStage: (
    values: FormValues<Incident>,
  ) => StartingStage = (values: FormValues<Incident>): StartingStage => {
    const rawPickedState: unknown = (values as Record<string, unknown>)[
      "currentIncidentState"
    ];
    const pickedStateId: string =
      typeof rawPickedState === "string"
        ? rawPickedState.trim()
        : rawPickedState instanceof ObjectID
          ? rawPickedState.toString()
          : rawPickedState &&
              typeof rawPickedState === "object" &&
              "_id" in rawPickedState
            ? String((rawPickedState as { _id?: unknown })._id || "").trim()
            : "";

    const effectiveStateId: string =
      pickedStateId || templateInitialStateId || "";

    if (!effectiveStateId || incidentStates.length === 0) {
      return StartingStage.Open;
    }

    return (
      StartingStageUtil.getStage({
        definition: STATE_LISTS[StateListType.IncidentState],
        states: incidentStates,
        stateId: effectiveStateId,
      }) || StartingStage.Open
    );
  };

  /*
   * Whether On-Call Policy is required for the incident as the form stands
   * (#11488): true when the project switch is on and the incident starts open;
   * false when recording an already acknowledged or resolved incident.
   */
  const isOnCallPolicyRequiredForValues: IncidentFormPredicate = (
    values: FormValues<Incident>,
  ): boolean => {
    return IncidentOnCallPolicyRequirement.isRequiredForDeclaration({
      isSwitchOn: declareDefaults.isOnCallPolicyRequired,
      startingStage: getEffectiveStartingStage(values),
    });
  };

  /*
   * Whether the incident, declared as the form stands, starts acknowledged:
   * the switch is on, an on-call policy is not required, no state is picked
   * (or named by the template), and no on-call policy is picked to page - the
   * rule the server applies (IncidentDeclaredByHandStart).
   */
  const startsAcknowledged: IncidentFormPredicate = (
    values: FormValues<Incident>,
  ): boolean => {
    return IncidentDeclaredByHandStart.startsAcknowledged({
      isSwitchOn: declareDefaults.isDeclaredByHandAcknowledged,
      isOnCallPolicyRequired: declareDefaults.isOnCallPolicyRequired,
      hasStartingState:
        Boolean((values as Record<string, unknown>)["currentIncidentState"]) ||
        doesTemplateNameState,
      onCallPolicyCount: IncidentDeclaredByHandStart.countOnCallPolicies(
        (values as Record<string, unknown>)["onCallDutyPolicies"],
      ),
    });
  };

  /*
   * The form, for "Change to Yes" on its summary step to tick the notify
   * box, and that line of the summary, which takes the focus once the link
   * pressed is gone - without a ring, as an event header's value takes it
   * once its Assign is done (EventPeopleFacts): the line itself turning to
   * "Yes · Preview" shows where the keyboard is, and Tab goes on from it.
   */
  const formRef: MutableRefObject<FormProps<FormValues<Incident>>> = useRef<
    FormProps<FormValues<Incident>>
  >(null) as MutableRefObject<FormProps<FormValues<Incident>>>;
  const notifyReviewLineRef: RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  /*
   * Whether the summary offers "Change to Yes" beside the notify box's
   * "No": only where the project starts the box unticked (where it starts
   * ticked, whoever unticked it saw it), and not for a private incident,
   * which no status page shows.
   */
  const canTickNotifyOnReview: IncidentFormPredicate = (
    values: FormValues<Incident>,
  ): boolean => {
    return (
      !declareDefaults.isNotifyTickedByDefault &&
      !isNotifyTicked(values) &&
      (values as Record<string, unknown>)["isPrivate"] !== true
    );
  };

  const tickNotifyOnReview: () => void = (): void => {
    (formRef.current as unknown as BasicFormHandle | null)?.setFieldValue(
      "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
      true,
    );

    // The link pressed is gone: the line it was on keeps the focus.
    window.setTimeout(() => {
      notifyReviewLineRef.current?.focus();
    }, 0);
  };

  useEffect(() => {
    loadCustomFieldDefinitions();

    const incidentTemplateId: string | null =
      Navigation.getQueryStringByName("incidentTemplateId");

    const parsedAlertIds: ParsedAlertIds =
      IncidentFromAlerts.parseAlertIdsQueryParam(
        Navigation.getQueryStringByName(INCIDENT_CREATE_ALERT_IDS_QUERY_PARAM),
      );

    if (parsedAlertIds.alertIds.length > 0) {
      fetchInitialValuesFromAlerts(
        parsedAlertIds,
        incidentTemplateId ? new ObjectID(incidentTemplateId) : null,
      );
    } else if (incidentTemplateId) {
      fetchIncidentTemplate(new ObjectID(incidentTemplateId));
    } else {
      /*
       * Nothing to fetch: the state an incident starts in is left empty, and
       * the server then uses the project's starting state.
       */
      setIsLoading(false);
    }
  }, []);

  const loadCustomFieldDefinitions: () => Promise<void> =
    async (): Promise<void> => {
      try {
        setCustomFieldDefinitions(await fetchIncidentCustomFieldDefinitions());
      } catch {
        // Declaring an incident never waits on its custom fields.
        setCustomFieldDefinitions([]);
      }

      setIsLoadingCustomFieldDefinitions(false);
    };

  const fetchIncidentTemplate: (id: ObjectID) => Promise<void> = async (
    id: ObjectID,
  ): Promise<void> => {
    setError("");
    setIsLoading(true);

    try {
      const initialValue: JSONObject | null =
        await getIncidentTemplateInitialValues(id);

      if (initialValue) {
        setInitialValuesForIncident(initialValue);
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  /*
   * Declaring from alerts: everything is fetched before the loader comes
   * down, because the form latches its initial values on first render and
   * ignores later changes to them.
   */
  const fetchInitialValuesFromAlerts: (
    parsedAlertIds: ParsedAlertIds,
    incidentTemplateId: ObjectID | null,
  ) => Promise<void> = async (
    parsedAlertIds: ParsedAlertIds,
    incidentTemplateId: ObjectID | null,
  ): Promise<void> => {
    setError("");
    setIsLoading(true);

    try {
      let initialValues: JSONObject = {};

      if (incidentTemplateId) {
        initialValues =
          (await getIncidentTemplateInitialValues(incidentTemplateId)) || {};
      }

      const [
        alerts,
        alertSeverities,
        incidentSeverities,
        alertStates,
        existingLinks,
        alertOwners,
      ]: [
        Array<Alert>,
        Array<SeverityForMapping>,
        Array<SeverityForMapping>,
        Array<AlertStateForAcknowledgement> | null,
        Map<string, Array<Incident>>,
        AlertOwnersRead | null,
      ] = await Promise.all([
        fetchAlertsToLink(parsedAlertIds.alertIds),
        fetchAlertSeverities(),
        fetchIncidentSeverities(),
        fetchAlertStates(),
        fetchIncidentsLinkedToAlerts(parsedAlertIds.alertIds),
        fetchAlertOwners(parsedAlertIds.alertIds),
      ]);

      const prefill: IncidentPrefillFromAlerts =
        IncidentFromAlerts.buildIncidentPrefill({
          alerts: alerts.map(toAlertForPrefill),
          alertSeverities: alertSeverities,
          incidentSeverities: incidentSeverities,
        });

      const toAcknowledge: AlertsToAcknowledge | null = alertStates
        ? IncidentFromAlerts.getAlertsToAcknowledge({
            alerts: alerts.map((alert: Alert) => {
              return {
                id: alert._id?.toString() || "",
                currentAlertStateId: alert.currentAlertStateId?.toString(),
              };
            }),
            alertStates: alertStates,
          })
        : null;

      setAlertsToLink(alerts);
      setIncidentsLinkedToAlerts(existingLinks);
      setAlertsToAcknowledge(
        toAcknowledge && toAcknowledge.alertIds.length > 0
          ? toAcknowledge
          : null,
      );
      setMissingAlertCount(parsedAlertIds.alertIds.length - alerts.length);
      setWereAlertIdsTruncated(parsedAlertIds.wasTruncated);
      setIsPrivateFromAlerts(prefill.isPrivate);

      /*
       * Only the owners of the alerts that are linked: an alert that could
       * not be read is not declared from, and its owners do not carry over.
       */
      const ownersOnDeclare: AlertOwnersOnDeclare = getAlertOwnersOnDeclare({
        owners: alertOwners
          ? alertOwners.ownersOf(
              alerts.map((alert: Alert): string => {
                return alert._id?.toString() || "";
              }),
            )
          : null,
        mayAddOwnerUsers: PermissionGate.check(
          new IncidentOwnerUser(),
          ModelAction.Create,
        ).isAllowed,
        mayAddOwnerTeams: PermissionGate.check(
          new IncidentOwnerTeam(),
          ModelAction.Create,
        ).isAllowed,
      });

      setAlertOwnersOnDeclare(ownersOnDeclare);

      const prefilledValues: JSONObject =
        IncidentFromAlerts.applyPrefillToInitialValues(initialValues, prefill);

      setInitialValuesForIncident(
        isOwnersFieldTheAlertOwnersSource(ownersOnDeclare)
          ? IncidentFromAlerts.applyOwnersToInitialValues(
              prefilledValues,
              ownersOnDeclare.owners,
            )
          : prefilledValues,
      );
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  const fetchAlertsToLink: (
    alertIds: Array<string>,
  ) => Promise<Array<Alert>> = async (
    alertIds: Array<string>,
  ): Promise<Array<Alert>> => {
    const result: ListResult<Alert> = await ModelAPI.getList<Alert>({
      modelType: Alert,
      query: {
        _id: new Includes(alertIds),
      },
      limit: MAX_ALERTS_PER_INCIDENT_LINK_ACTION,
      skip: 0,
      select: {
        _id: true,
        title: true,
        description: true,
        alertNumber: true,
        alertNumberWithPrefix: true,
        alertSeverityId: true,
        currentAlertStateId: true,
        isPrivate: true,
        monitor: { _id: true, name: true },
        hosts: { _id: true, name: true },
        kubernetesClusters: { _id: true, name: true },
        dockerHosts: { _id: true, name: true },
        podmanHosts: { _id: true, name: true },
        services: { _id: true, name: true },
        // With the archive switch: an archived label is not carried over.
        labels: { _id: true, isArchived: true },
      },
      sort: {},
    });

    // Keep the order the link listed the alerts in.
    return alertIds
      .map((alertId: string): Alert | undefined => {
        return result.data.find((alert: Alert) => {
          return alert._id?.toString() === alertId;
        });
      })
      .filter((alert: Alert | undefined): boolean => {
        return Boolean(alert);
      }) as Array<Alert>;
  };

  /*
   * Who owns the alerts (#10867): their owner rows, as the declarer may read
   * them, and which of those people are still members of the project - an
   * owner who left does not carry over. Null when the owners could not be
   * read (no permission to read them, say): OneUptime then adds them itself
   * as the incident is declared, and the page does not name them. A failed
   * read of who is a member leaves the people as read: the server skips one
   * who left whatever it is sent.
   */
  const fetchAlertOwners: (
    alertIds: Array<string>,
  ) => Promise<AlertOwnersRead | null> = async (
    alertIds: Array<string>,
  ): Promise<AlertOwnersRead | null> => {
    let ownerUsers: Array<AlertOwnerUser> = [];
    let ownerTeams: Array<AlertOwnerTeam> = [];

    try {
      const [usersResult, teamsResult]: [
        ListResult<AlertOwnerUser>,
        ListResult<AlertOwnerTeam>,
      ] = await Promise.all([
        ModelAPI.getList<AlertOwnerUser>({
          modelType: AlertOwnerUser,
          query: { alertId: new Includes(alertIds) },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: { alertId: true, userId: true, createdAt: true },
          sort: { createdAt: SortOrder.Ascending },
        }),
        ModelAPI.getList<AlertOwnerTeam>({
          modelType: AlertOwnerTeam,
          query: { alertId: new Includes(alertIds) },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: { alertId: true, teamId: true, createdAt: true },
          sort: { createdAt: SortOrder.Ascending },
        }),
      ]);

      ownerUsers = usersResult.data;
      ownerTeams = teamsResult.data;
    } catch {
      return null;
    }

    // Each person once, however many of the alerts they own.
    const userIds: Array<string> = Array.from(
      new Set<string>(
        ownerUsers
          .map((owner: AlertOwnerUser): string => {
            return owner.userId?.toString().toLowerCase() || "";
          })
          .filter((userId: string): boolean => {
            return Boolean(userId);
          }),
      ),
    );

    let projectMemberUserIds: Array<string> | null = null;

    if (userIds.length > 0) {
      try {
        const members: ListResult<TeamMember> =
          await ModelAPI.getList<TeamMember>({
            modelType: TeamMember,
            query: {
              projectId: ProjectUtil.getCurrentProjectId()!,
              userId: new Includes(userIds),
              hasAcceptedInvitation: true,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: { userId: true },
            sort: {},
          });

        projectMemberUserIds = members.data.map(
          (member: TeamMember): string => {
            return member.userId?.toString() || "";
          },
        );
      } catch {
        projectMemberUserIds = null;
      }
    }

    return {
      ownersOf: (linkedAlertIds: Array<string>): AlertOwnerIds => {
        const isLinked: (alertId: ObjectID | undefined) => boolean = (
          alertId: ObjectID | undefined,
        ): boolean => {
          return linkedAlertIds.includes(alertId?.toString() || "");
        };

        return IncidentFromAlerts.getAlertOwnersToCarryOver({
          ownerUserIds: ownerUsers
            .filter((owner: AlertOwnerUser): boolean => {
              return isLinked(owner.alertId);
            })
            .map((owner: AlertOwnerUser): string | undefined => {
              return owner.userId?.toString();
            }),
          ownerTeamIds: ownerTeams
            .filter((owner: AlertOwnerTeam): boolean => {
              return isLinked(owner.alertId);
            })
            .map((owner: AlertOwnerTeam): string | undefined => {
              return owner.teamId?.toString();
            }),
          projectMemberUserIds: projectMemberUserIds,
        });
      },
    };
  };

  /*
   * Severities only steer the prefill. Without them the severity is simply
   * left for the user to pick, so a failed read must not block the page.
   */
  const fetchAlertSeverities: () => Promise<
    Array<SeverityForMapping>
  > = async (): Promise<Array<SeverityForMapping>> => {
    try {
      const result: ListResult<AlertSeverity> =
        await ModelAPI.getList<AlertSeverity>({
          modelType: AlertSeverity,
          query: {},
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: { _id: true, name: true, order: true },
          sort: { order: SortOrder.Ascending },
        });

      return result.data.map(toSeverityForMapping);
    } catch {
      return [];
    }
  };

  /*
   * Only a hint on the banner, so a failed read (or no permission to read
   * links) leaves it out rather than block the page. A private incident's
   * links are not returned to somebody who cannot see it.
   */
  const fetchIncidentsLinkedToAlerts: (
    alertIds: Array<string>,
  ) => Promise<Map<string, Array<Incident>>> = async (
    alertIds: Array<string>,
  ): Promise<Map<string, Array<Incident>>> => {
    const byAlertId: Map<string, Array<Incident>> = new Map();

    try {
      const result: ListResult<IncidentAlert> =
        await ModelAPI.getList<IncidentAlert>({
          modelType: IncidentAlert,
          query: {
            alertId: new Includes(alertIds),
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            alertId: true,
            incident: {
              _id: true,
              incidentNumber: true,
              incidentNumberWithPrefix: true,
            },
          },
          sort: {
            createdAt: SortOrder.Ascending,
          },
        });

      for (const link of result.data) {
        const alertId: string = link.alertId?.toString() || "";

        if (!alertId || !link.incident?._id) {
          continue;
        }

        const incidents: Array<Incident> = byAlertId.get(alertId) || [];
        incidents.push(link.incident);
        byAlertId.set(alertId, incidents);
      }
    } catch {
      return new Map();
    }

    return byAlertId;
  };

  /*
   * The alert states only decide whether to offer acknowledging the alerts.
   * A failed read leaves that offer out (null) rather than block the page.
   */
  const fetchAlertStates: () => Promise<Array<AlertStateForAcknowledgement> | null> =
    async (): Promise<Array<AlertStateForAcknowledgement> | null> => {
      try {
        const result: ListResult<AlertState> =
          await ModelAPI.getList<AlertState>({
            modelType: AlertState,
            query: {},
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              _id: true,
              order: true,
              isAcknowledgedState: true,
              isResolvedState: true,
            },
            sort: { order: SortOrder.Ascending },
          });

        return result.data.map(
          (state: AlertState): AlertStateForAcknowledgement => {
            return {
              id: state._id?.toString() || "",
              order: state.order,
              isAcknowledgedState: state.isAcknowledgedState,
              isResolvedState: state.isResolvedState,
            };
          },
        );
      } catch {
        return null;
      }
    };

  const fetchIncidentSeverities: () => Promise<
    Array<SeverityForMapping>
  > = async (): Promise<Array<SeverityForMapping>> => {
    try {
      const result: ListResult<IncidentSeverity> =
        await ModelAPI.getList<IncidentSeverity>({
          modelType: IncidentSeverity,
          // The severity is prefilled with one a new incident may take.
          query: { isArchived: false },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: { _id: true, name: true, order: true },
          sort: { order: SortOrder.Ascending },
        });

      return result.data.map(toSeverityForMapping);
    } catch {
      return [];
    }
  };

  const getIncidentTemplateInitialValues: (
    id: ObjectID,
  ) => Promise<JSONObject | null> = async (
    id: ObjectID,
  ): Promise<JSONObject | null> => {
    //fetch incident template

    const incidentTemplate: IncidentTemplate | null =
      await ModelAPI.getItem<IncidentTemplate>({
        modelType: IncidentTemplate,
        id: id,
        select: {
          title: true,
          description: true,
          incidentSeverityId: true,
          initialIncidentStateId: true,
          /*
           * Whether the values the template names are archived: an archived
           * one is not prefilled - nobody can pick it for a new incident -
           * and its field is left for the declarer to pick.
           */
          incidentSeverity: { _id: true, isArchived: true },
          initialIncidentState: { _id: true, isArchived: true },
          changeMonitorStatusTo: { _id: true, isArchived: true },
          /*
           * Pull `name` alongside `_id` for every affected-resource
           * relation. `relation: true` on the server collapses to
           * `{ _id: true }` for security, which leaves the picker with
           * IDs only and forces its "Unnamed Monitor" fallback.
           */
          monitors: { _id: true, name: true },
          hosts: { _id: true, name: true },
          kubernetesClusters: { _id: true, name: true },
          dockerHosts: { _id: true, name: true },
          podmanHosts: { _id: true, name: true },
          services: { _id: true, name: true },
          onCallDutyPolicies: true,
          labels: { _id: true, isArchived: true },
          changeMonitorStatusToId: true,
          // Declaring from a template that has status pages scopes the incident.
          statusPages: true,
          isScopedToStatusPages: true,
          // Its custom field values: the Details step starts from them.
          customFields: true,
          // And which fields that step asks for, and requires.
          customFieldSettings: true,
        },
      });

    setDoesTemplateNameState(Boolean(incidentTemplate?.initialIncidentStateId));
    setTemplateInitialStateId(
      incidentTemplate?.initialIncidentStateId?.toString() || null,
    );

    setTemplateCustomFields(
      incidentTemplate?.customFields &&
        typeof incidentTemplate.customFields === "object" &&
        !Array.isArray(incidentTemplate.customFields)
        ? incidentTemplate.customFields
        : {},
    );

    /*
     * Read leniently: an entry the dashboard cannot make sense of leaves its
     * field on Default rather than keep the incident from being declared.
     */
    setTemplateCustomFieldSettings(
      readCustomFieldCreateSettings(incidentTemplate?.customFieldSettings),
    );

    /*
     * A template limited to status pages that have all been deleted since:
     * there is nothing to prefill, so the picker says why it is empty.
     */
    setIsTemplateScopedToDeletedStatusPages(
      Boolean(
        incidentTemplate &&
          isScopedToDeletedStatusPages({
            isScopedToStatusPages: incidentTemplate.isScopedToStatusPages,
            statusPages: incidentTemplate.statusPages,
          }),
      ),
    );

    const teamsListResult: ListResult<IncidentTemplateOwnerTeam> =
      await ModelAPI.getList<IncidentTemplateOwnerTeam>({
        modelType: IncidentTemplateOwnerTeam,
        query: {
          incidentTemplate: id,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: {
          _id: true,
          teamId: true,
        },
        sort: {},
      });

    const usersListResult: ListResult<IncidentTemplateOwnerUser> =
      await ModelAPI.getList<IncidentTemplateOwnerUser>({
        modelType: IncidentTemplateOwnerUser,
        query: {
          incidentTemplate: id,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: {
          _id: true,
          userId: true,
        },
        sort: {},
      });

    if (incidentTemplate) {
      const initialValue: JSONObject = {
        ...BaseModel.toJSONObject(incidentTemplate, IncidentTemplate),
        incidentSeverity: ArchivedValuePicker.isArchived(
          incidentTemplate.incidentSeverity,
        )
          ? undefined
          : incidentTemplate.incidentSeverityId?.toString(),
        currentIncidentState: ArchivedValuePicker.isArchived(
          incidentTemplate.initialIncidentState,
        )
          ? undefined
          : incidentTemplate.initialIncidentStateId?.toString(),
        /*
         * Keep `{_id, name}` shape (not bare ID strings) so the picker can
         * render the resource's real name on first paint and seed its
         * name cache for subsequent picker writes.
         */
        monitors: incidentTemplate.monitors?.map((monitor: Monitor) => {
          return {
            _id: monitor.id!.toString(),
            name: monitor.name || "",
          };
        }),
        hosts: incidentTemplate.hosts?.map((host: Host) => {
          return {
            _id: host.id!.toString(),
            name: host.name || "",
          };
        }),
        kubernetesClusters: incidentTemplate.kubernetesClusters?.map(
          (cluster: KubernetesCluster) => {
            return {
              _id: cluster.id!.toString(),
              name: cluster.name || "",
            };
          },
        ),
        dockerHosts: incidentTemplate.dockerHosts?.map(
          (dockerHost: DockerHost) => {
            return {
              _id: dockerHost.id!.toString(),
              name: dockerHost.name || "",
            };
          },
        ),
        podmanHosts: incidentTemplate.podmanHosts?.map(
          (podmanHost: PodmanHost) => {
            return {
              _id: podmanHost.id!.toString(),
              name: podmanHost.name || "",
            };
          },
        ),
        services: incidentTemplate.services?.map((service: Service) => {
          return {
            _id: service.id!.toString(),
            name: service.name || "",
          };
        }),
        labels: ArchivedValuePicker.getLiveValues(
          incidentTemplate.labels || [],
        ).map((label: Label) => {
          return label.id!.toString();
        }),
        statusPages: incidentTemplate.statusPages?.map(
          (statusPage: StatusPage) => {
            return statusPage.id!.toString();
          },
        ),
        changeMonitorStatusTo: ArchivedValuePicker.isArchived(
          incidentTemplate.changeMonitorStatusTo,
        )
          ? undefined
          : incidentTemplate.changeMonitorStatusToId?.toString(),
        onCallDutyPolicies: incidentTemplate.onCallDutyPolicies?.map(
          (onCallPolicy: OnCallDutyPolicy) => {
            return onCallPolicy.id!.toString();
          },
        ),
        /*
         * The template's owners start the Owners field under More fields -
         * shown, and changeable, like the template's labels - and are sent
         * with the incident's other owners (ownerUsers / ownerTeams misc
         * data, which the server adds once the incident exists).
         */
        ownerUsers: usersListResult.data
          .map((user: IncidentTemplateOwnerUser): string => {
            return user.userId?.toString() || "";
          })
          .filter((userId: string): boolean => {
            return Boolean(userId);
          }),
        ownerTeams: teamsListResult.data
          .map((team: IncidentTemplateOwnerTeam): string => {
            return team.teamId?.toString() || "";
          })
          .filter((teamId: string): boolean => {
            return Boolean(teamId);
          }),
      };

      /*
       * The template's custom field values reach the form through the
       * Details step's own inputs (see formInitialValues), and the incident
       * through onBeforeCreate, which merges them - not as a bag the form
       * would carry along unseen. Its custom field settings only decide
       * which inputs that step has (see detailsStepDefinitions).
       */
      delete initialValue["customFields"];
      delete initialValue["customFieldSettings"];

      return initialValue;
    }

    return null;
  };

  /*
   * A missing permission is shown - the box locked, saying why - and an
   * unknown answer (the permission snapshot has not loaded) leaves the box
   * out, like every other gate. The server checks again, per alert.
   */
  const acknowledgeGate: PermissionGateResult = getAcknowledgeAlertsGate();

  const isAcknowledgeOffered: boolean =
    alertsToAcknowledge !== null &&
    (acknowledgeGate.isAllowed || Boolean(acknowledgeGate.disabledReason));

  const willAcknowledgeAlerts: boolean =
    alertsToAcknowledge !== null &&
    acknowledgeGate.isAllowed &&
    shouldAcknowledgeAlerts;

  /*
   * The fields the Details step asks for: the project's "Show on Create"
   * fields, as the template's Custom Fields on Create change them - Required
   * and Optional ask for a field whatever the project says, Hidden leaves it
   * out, Default leaves it be. Everything below follows from this one list:
   * the step itself, its inputs and which are required, their starting
   * values, and what is packed on declare and in the subscriber preview. A
   * field left out keeps the template's value, like any field not asked.
   */
  const detailsStepDefinitions: Array<IncidentCustomFieldDefinition> =
    useMemo(() => {
      return getDetailsStepDefinitions(
        applyTemplateCustomFieldCreateSettings(
          customFieldDefinitions,
          templateCustomFieldSettings,
        ),
      );
    }, [customFieldDefinitions, templateCustomFieldSettings]);

  /*
   * What the incident's custom fields start as: the template's values, less
   * any that no longer fit their field (an option removed since, say). Sent
   * as they are, one stale value would refuse the declaration over a field
   * the person may not even be asked about.
   */
  const startingCustomFields: JSONObject = useMemo(() => {
    return keepValidCustomFieldValues({
      definitions: customFieldDefinitions,
      customFields: templateCustomFields,
    }) as JSONObject;
  }, [customFieldDefinitions, templateCustomFields]);

  const telemetryPrefill: TelemetryIncidentPrefill = useMemo(() => {
    return readTelemetryIncidentPrefill((name: string): string | null => {
      return Navigation.getQueryStringByName(name);
    });
  }, []);

  /*
   * One identity per load: the form latches its initial values once, and a
   * new object on every render would only make it look again.
   */
  const formInitialValues: JSONObject = useMemo(() => {
    const withRecord: JSONObject = pickRecordToCreateFrom({
      values: initialValuesForIncident,
      record: recordToCreateFrom.record,
      created: CreatedRecordKind.Incident,
    });
    return {
      ...applyTelemetryIncidentPrefill(withRecord, telemetryPrefill),
      ...getCustomFieldFormInitialValues({
        definitions: detailsStepDefinitions,
        customFields: startingCustomFields,
      }),
    };
  }, [
    initialValuesForIncident,
    recordToCreateFrom.record,
    telemetryPrefill,
    detailsStepDefinitions,
    startingCustomFields,
  ]);

  /*
   * The Details step: each "Show on Create" field, in its order, required
   * where it is "Required on Create" - a required yes/no field must be
   * ticked. A field mapped from a monitor field is not asked once the
   * incident has a monitor, since the value is copied from the monitor.
   */
  const detailsStepFields: Array<ModelField<Incident>> = useMemo(() => {
    return buildCustomFieldModelFormFields<Incident>({
      definitions: detailsStepDefinitions,
      enforceRequiredOnCreate: true,
      stepId: INCIDENT_DETAILS_STEP_ID,
      isShown: isAskedOnIncidentForm,
    });
  }, [detailsStepDefinitions]);

  // No step at all when there is nothing to ask.
  const detailsSteps: Array<FormStep<Incident>> =
    detailsStepDefinitions.length > 0
      ? [
          {
            title: INCIDENT_DETAILS_STEP_TITLE,
            id: INCIDENT_DETAILS_STEP_ID,
            showIf: (values: FormValues<Incident>): boolean => {
              return detailsStepDefinitions.some(
                (definition: IncidentCustomFieldDefinition): boolean => {
                  return isAskedOnIncidentForm(
                    definition,
                    (values || {}) as JSONObject,
                  );
                },
              );
            },
          },
        ]
      : [];

  // The banner's sentence about the alerts' owners, if there is one.
  const alertOwnersSentence: string | null = getAlertOwnersOnDeclareSentence(
    alertOwnersOnDeclare,
    alertsToLink.length,
  );

  const isPageLoading: boolean =
    isLoading ||
    isLoadingCustomFieldDefinitions ||
    recordToCreateFrom.isLoading ||
    declareDefaults.isLoading ||
    (declareDefaults.isOnCallPolicyRequired && !hasLoadedIncidentStates);

  return (
    <Fragment>
      <Card
        title="Declare New Incident"
        description={
          "Declare a new incident to let your team know what's going on and how to respond."
        }
        className="mb-10"
      >
        <div>
          {isPageLoading && <DetailListSkeleton fields={4} columns={1} />}
          {error && <ErrorMessage message={error} />}
          {!isPageLoading && !error && alertsToLink.length > 0 && (
            <AlertBanner
              className="mb-5"
              dataTestId="incident-create-alerts-to-link"
              type={AlertType.INFO}
              icon={IconProp.Link}
              strongTitle="Declaring this incident from alerts"
              title={
                <div>
                  <p>
                    {translator.translateText(
                      "These alerts are linked to the incident when you declare it. The form below is prefilled from them - review and change anything before you declare.",
                    )}
                  </p>
                  <ul className="mt-2 list-disc space-y-1 pl-5">
                    {alertsToLink.map((alert: Alert): ReactElement => {
                      const linkedIncidents: Array<Incident> =
                        incidentsLinkedToAlerts.get(
                          alert._id?.toString() || "",
                        ) || [];

                      return (
                        <li key={alert._id?.toString()}>
                          <span className="mr-1 font-medium">
                            {IncidentFromAlerts.getAlertReference(
                              toAlertForPrefill(alert),
                            )}
                            :
                          </span>
                          <AlertElement alert={alert} />
                          {linkedIncidents.length > 0 && (
                            <span
                              className="ml-1"
                              data-testid="incident-create-alert-already-linked"
                            >
                              <TranslatedSentence
                                template="(already linked to {{incidents}})"
                                slots={{
                                  incidents: linkedIncidents.map(
                                    (
                                      incident: Incident,
                                      index: number,
                                    ): ReactElement => {
                                      return (
                                        <Fragment
                                          key={incident._id?.toString()}
                                        >
                                          {index > 0 ? ", " : ""}
                                          <Link
                                            className="font-medium underline"
                                            openInNewTab={true}
                                            to={RouteUtil.populateRouteParams(
                                              RouteMap[
                                                PageMap.INCIDENT_VIEW
                                              ] as Route,
                                              {
                                                modelId: new ObjectID(
                                                  incident._id!.toString(),
                                                ),
                                              },
                                            )}
                                          >
                                            {getIncidentReference(incident)}
                                          </Link>
                                        </Fragment>
                                      );
                                    },
                                  ),
                                }}
                              />
                            </span>
                          )}
                        </li>
                      );
                    })}
                  </ul>
                  {alertsToLink.some((alert: Alert): boolean => {
                    return (
                      (
                        incidentsLinkedToAlerts.get(
                          alert._id?.toString() || "",
                        ) || []
                      ).length > 0
                    );
                  }) && (
                    <p
                      className="mt-2"
                      data-testid="incident-create-alerts-already-linked-note"
                    >
                      {getAlreadyLinkedNote(
                        alertsToLink,
                        incidentsLinkedToAlerts,
                      )}
                    </p>
                  )}
                  {alertOwnersSentence && (
                    <div
                      className="mt-3"
                      data-testid="incident-create-alert-owners"
                      data-mode={alertOwnersOnDeclare.mode}
                    >
                      <p>{translator.translateText(alertOwnersSentence)}</p>
                      {alertOwnersOnDeclare.areOwnersKnown &&
                        IncidentFromAlerts.countAlertOwners(
                          alertOwnersOnDeclare.owners,
                        ) > 0 && (
                          <div className="mt-2">
                            <PeopleListFromIds
                              kinds={ALERT_OWNER_KINDS}
                              value={{
                                [PeoplePickerKind.User]:
                                  alertOwnersOnDeclare.owners.userIds,
                                [PeoplePickerKind.Team]:
                                  alertOwnersOnDeclare.owners.teamIds,
                              }}
                              dataTestId="incident-create-alert-owners-list"
                            />
                          </div>
                        )}
                    </div>
                  )}
                  {isPrivateFromAlerts && (
                    <p
                      className="mt-2"
                      data-testid="incident-create-private-from-alerts"
                    >
                      {translator.translateText(PRIVATE_INCIDENT_FROM_ALERTS)}
                    </p>
                  )}
                  {wereAlertIdsTruncated && (
                    <p className="mt-2">
                      {translator.translateTemplate(
                        "Only the first {{max}} alerts are linked. Link the rest from the incident's Linked Alerts page after you declare it.",
                        { max: MAX_ALERTS_PER_INCIDENT_LINK_ACTION },
                      )}
                    </p>
                  )}
                  {missingAlertCount > 0 && (
                    <p className="mt-2">
                      {translator.translateText(
                        "Some alerts could not be found, so they are not linked. They may have been deleted, or you may not have access to them.",
                      )}
                    </p>
                  )}
                  {isAcknowledgeOffered && alertsToAcknowledge && (
                    <div
                      className="mt-3"
                      data-testid="incident-create-acknowledge-alerts"
                    >
                      <CheckboxElement
                        dataTestId="incident-create-acknowledge-alerts-checkbox"
                        title={getAcknowledgeAlertsTitle(
                          alertsToAcknowledge,
                          alertsToLink.length,
                          translator,
                        )}
                        description={getAcknowledgeAlertsDescription(
                          alertsToAcknowledge,
                          acknowledgeGate.disabledReason,
                          translator,
                        )}
                        value={willAcknowledgeAlerts}
                        disabled={!acknowledgeGate.isAllowed}
                        hoverText={acknowledgeGate.disabledReason}
                        onChange={(value: boolean) => {
                          setShouldAcknowledgeAlerts(value);
                        }}
                      />
                    </div>
                  )}
                  {alertsToAcknowledge && !willAcknowledgeAlerts && (
                    <p
                      className="mt-2"
                      data-testid="incident-create-alerts-keep-escalating"
                    >
                      {getAlertsKeepEscalatingNote(
                        alertsToAcknowledge,
                        alertsToLink.length,
                        translator,
                      )}
                    </p>
                  )}
                </div>
              }
            />
          )}
          {!isPageLoading &&
            !error &&
            alertsToLink.length === 0 &&
            missingAlertCount > 0 && (
              <AlertBanner
                className="mb-5"
                dataTestId="incident-create-alerts-not-found"
                type={AlertType.WARNING}
                strongTitle="The alerts could not be found"
                title="None of the alerts this incident was being declared from could be found, so none will be linked. They may have been deleted, or you may not have access to them."
              />
            )}
          {!isPageLoading && !error && (
            <ModelForm<Incident>
              modelType={Incident}
              initialValues={formInitialValues}
              name="Create New Incident"
              id="create-incident-form"
              formRef={formRef}
              onBeforeCreate={async (
                item: Incident,
                miscDataProps: JSONObject,
                formValues: JSONObject,
              ): Promise<Incident> => {
                /*
                 * The Details step's answers, from the values the form
                 * submitted - a Number of 0 and an unticked box included -
                 * over the template's values, which fill in every field the
                 * step does not ask about. They travel in customFields only.
                 */
                const customFields: JSONObject | undefined =
                  packCustomFieldFormValues({
                    definitions: detailsStepDefinitions,
                    formValues: formValues,
                    startingCustomFields: startingCustomFields,
                    isShown: isAskedOnIncidentForm,
                  });

                removeCustomFieldFormKeys(miscDataProps);

                if (customFields) {
                  item.customFields = customFields;
                }

                /*
                 * Change Monitor Status to is asked only once a monitor is
                 * picked. Without one, a status the form still holds - a
                 * template's, or one picked before the last monitor was
                 * removed - is not sent: there is no monitor for it to
                 * change.
                 */
                omitMonitorStatusWithoutMonitors({
                  item: item,
                  formValues: formValues,
                });

                /*
                 * The owners - picked under More fields, a template's and
                 * the alerts' to start with - travel as the misc data
                 * ModelForm builds from the Owners field (ownerUsers /
                 * ownerTeams): the server asks whether the declarer may add
                 * them before the incident is saved, and adds them once it
                 * exists, marked as already notified - they hear of it from
                 * its "Incident Created" notification, once.
                 */

                /*
                 * ModelForm sends this same object as the request's
                 * miscDataProps. The server checks the ids before it creates
                 * the incident and links them once it exists.
                 */
                if (alertsToLink.length > 0) {
                  miscDataProps[INCIDENT_ALERT_IDS_TO_LINK_KEY] =
                    alertsToLink.map((alert: Alert): string => {
                      return alert._id?.toString() || "";
                    });

                  /*
                   * Only sent when the box is on screen, allowed and
                   * ticked: the server then acknowledges the alerts (the
                   * ones not acknowledged yet) as this user once they are
                   * linked.
                   */
                  if (willAcknowledgeAlerts) {
                    miscDataProps[INCIDENT_ACKNOWLEDGE_ALERTS_TO_LINK_KEY] =
                      true;
                  }

                  /*
                   * The Owners field started with the alerts' owners, so
                   * what it holds now is who owns the incident: the server
                   * adds no alert owner of its own, and one the declarer
                   * took out stays out (#10867).
                   */
                  if (isOwnersFieldTheAlertOwnersSource(alertOwnersOnDeclare)) {
                    miscDataProps[INCIDENT_CARRY_OVER_ALERT_OWNERS_KEY] = false;
                  }
                }

                /*
                 * Declared by hand: where nothing names its state, the
                 * server starts it as the project starts incidents declared
                 * by hand - acknowledged, with the switch on and no on-call
                 * policy to page (#11137). Sent whatever the switch says:
                 * the server reads the switch as it is now.
                 */
                miscDataProps[INCIDENT_DECLARED_BY_HAND_KEY] = true;

                return item;
              }}
              fields={[
                {
                  field: {
                    title: true,
                  },
                  title: "Title",
                  fieldType: FormFieldSchemaType.Text,
                  stepId: "incident-details",
                  required: true,
                  placeholder: "Incident Title",
                  // Its column's description only says the title again.
                  hideColumnDescription: true,
                  validation: {
                    minLength: 2,
                  },
                },
                {
                  field: {
                    incidentSeverity: true,
                  },
                  title: "Incident Severity",
                  stepId: "incident-details",
                  description: "How serious is it?",
                  glossaryTerm: GlossaryTerm.Severity,
                  fieldType: FormFieldSchemaType.Dropdown,
                  dropdownModal: {
                    type: IncidentSeverity,
                    labelField: "name",
                    valueField: "_id",
                    sort: {
                      order: SortOrder.Ascending,
                    },
                  },
                  required: true,
                  placeholder: "Incident Severity",
                  getSummaryElement: (item: FormValues<Incident>) => {
                    if (!item.incidentSeverity) {
                      return (
                        <p>
                          {translator.translateText(
                            "No incident severity selected.",
                          )}
                        </p>
                      );
                    }

                    return (
                      <FetchIncidentSeverities
                        incidentSeverityIds={[
                          new ObjectID(item.incidentSeverity.toString()),
                        ]}
                      />
                    );
                  },
                },
                {
                  field: {
                    description: true,
                  },
                  title: "Description",
                  stepId: "incident-details",
                  fieldType: FormFieldSchemaType.Markdown,
                  required: false,
                  description: "Describe the incident details here.",
                },
                /*
                 * Advanced: what most declarations leave alone. Declared At
                 * starts at the moment the page opened; back-date it to
                 * record an incident that began earlier.
                 */
                {
                  field: {
                    declaredAt: true,
                  },
                  title: "Declared At",
                  stepId: "incident-details",
                  description: "When was this incident first declared?",
                  fieldType: FormFieldSchemaType.DateTime,
                  required: true,
                  placeholder: "Pick date and time",
                  defaultValue: formOpenedAt,
                  collapsibleSection: advancedSection,
                },
                /*
                 * Left empty, the incident starts where every new incident
                 * does - the project's starting state, or the template's -
                 * which is what the server picks when it is not sent. In a
                 * project that starts incidents declared by hand
                 * acknowledged, it starts acknowledged instead, unless an
                 * on-call policy is picked to page: its help says so, and
                 * the review always lists where it starts. Never prefilled
                 * with the acknowledged state - a state picked wins, and the
                 * policies picked on the last step would page nobody.
                 */
                {
                  field: {
                    currentIncidentState: true,
                  },
                  title: "Initial State",
                  stepId: "incident-details",
                  description: getInitialStateDescription(
                    isDeclaredByHandAcknowledgedActive,
                  ),
                  glossaryTerm: GlossaryTerm.State,
                  fieldType: FormFieldSchemaType.Dropdown,
                  dropdownModal: {
                    type: IncidentState,
                    labelField: "name",
                    valueField: "_id",
                    sort: {
                      order: SortOrder.Ascending,
                    },
                  },
                  required: false,
                  placeholder: "Select Initial State",
                  collapsibleSection: advancedSection,
                  /*
                   * Folded, but always on the review while the project
                   * starts incidents declared by hand acknowledged: whether
                   * the incident pages anyone is the one thing to read
                   * before declaring.
                   */
                  alwaysInSummary: isDeclaredByHandAcknowledgedActive,
                  getSummaryElement: (item: FormValues<Incident>) => {
                    if (!item.currentIncidentState) {
                      if (startsAcknowledged(item)) {
                        return (
                          <p data-testid="incident-create-starts-acknowledged">
                            {translator.translateText(
                              STARTS_ACKNOWLEDGED_SUMMARY,
                            )}
                          </p>
                        );
                      }

                      // Started where incidents usually start, to page.
                      if (
                        isDeclaredByHandAcknowledgedActive &&
                        !doesTemplateNameState
                      ) {
                        return (
                          <p>
                            {translator.translateText(
                              STARTS_WHERE_POLICIES_PAGE_SUMMARY,
                            )}
                          </p>
                        );
                      }

                      return (
                        <p>
                          {translator.translateText(
                            "The usual starting state.",
                          )}
                        </p>
                      );
                    }

                    return (
                      <FetchIncidentState
                        incidentStateId={
                          new ObjectID(item.currentIncidentState.toString())
                        }
                      />
                    );
                  },
                },
                getLabelsFormField<Incident>({
                  stepId: "incident-details",
                  collapsibleSection: advancedSection,
                  getSummaryElement: (item: FormValues<Incident>) => {
                    if (!item.labels || !Array.isArray(item.labels)) {
                      return (
                        <p>{translator.translateText("No labels assigned.")}</p>
                      );
                    }

                    const labelIds: Array<ObjectID> = [];

                    for (const label of item.labels) {
                      if (typeof label === "string") {
                        labelIds.push(new ObjectID(label));
                        continue;
                      }

                      if (label instanceof ObjectID) {
                        labelIds.push(label);
                        continue;
                      }

                      if (label instanceof Label) {
                        labelIds.push(
                          new ObjectID(label._id?.toString() || ""),
                        );
                        continue;
                      }
                    }

                    return (
                      <div>
                        <FetchLabels labelIds={labelIds} />
                      </div>
                    );
                  },
                }),
                {
                  field: {
                    isPrivate: true,
                  },
                  title: "Private Incident",
                  stepId: "incident-details",
                  description:
                    "Only the incident's owners, Project Admins and Project Owners can see it. It never shows on status pages and takes no public notes.",
                  fieldType: FormFieldSchemaType.Checkbox,
                  defaultValue: false,
                  required: false,
                  collapsibleSection: advancedSection,
                  // Private wins over the status pages it is limited to.
                  getFooterElement: (values: FormValues<Incident>) => {
                    return getPrivateScopeWarning(values);
                  },
                },
                /*
                 * Who owns the incident besides the declarer, who becomes an
                 * owner anyway: their teams one click away under the picker.
                 * Always on the review step, with the owner rules that will
                 * add more.
                 */
                getOwnersFormField<Incident>({
                  stepId: "incident-details",
                  collapsibleSection: advancedSection,
                  ...getOwnersOnCreateFieldOptions<Incident>(
                    OwnerRulePreviewEvent.Incident,
                  ),
                }),
                /*
                 * The incident's monitors, on their own: status pages show
                 * the incident, and tell their subscribers, through them,
                 * and Change Monitor Status to right below acts on them.
                 */
                {
                  field: {
                    monitors: true,
                  },
                  title: "Monitors",
                  stepId: "resources-affected",
                  description:
                    "Search and attach the monitors affected by this incident. The status pages that list them show it.",
                  fieldType: FormFieldSchemaType.CustomComponent,
                  required: false,
                  getCustomElement: (
                    values: FormValues<Incident>,
                    elementProps: CustomElementProps,
                  ) => {
                    return (
                      <AffectedResourcesPicker
                        monitors={values.monitors as Array<Monitor>}
                        resourceTypes={MONITOR_RESOURCE_TYPES}
                        placeholder="Search monitors..."
                        ariaLabelledby={elementProps.ariaLabelledby}
                        onChange={(payload: unknown) => {
                          elementProps.onChange?.(payload);
                        }}
                      />
                    );
                  },
                  onChange: (
                    value: unknown,
                    currentValues: FormValues<Incident>,
                    setNewFormValues: (values: FormValues<Incident>) => void,
                  ) => {
                    /*
                     * Defer the split so it runs after FormField's internal
                     * setFieldValue overwrites the field with our payload.
                     * Only the monitors are this picker's to write.
                     */
                    if (isAffectedResourcesPayload(value)) {
                      const payload: typeof value = value;
                      queueMicrotask(() => {
                        setNewFormValues({
                          ...currentValues,
                          monitors: payload.monitors,
                        } as FormValues<Incident>);
                      });
                    }
                  },
                  /*
                   * Bare IDs once the picker has written to the form, or
                   * {_id, name} objects from a template, an alert or the
                   * monitor the page was opened from: the read-only picker
                   * names both, looking up any name it lacks.
                   */
                  getSummaryElement: (item: FormValues<Incident>) => {
                    if (!hasMonitors(item)) {
                      return (
                        <p>
                          {translator.translateText(
                            "No monitors affected by this incident.",
                          )}
                        </p>
                      );
                    }

                    return (
                      <AffectedResourcesPicker
                        readOnly={true}
                        monitors={item.monitors as Array<Monitor>}
                        resourceTypes={MONITOR_RESOURCE_TYPES}
                        onChange={() => {
                          // Read-only: nothing to change.
                        }}
                      />
                    );
                  },
                },
                /*
                 * Right under the monitors it acts on, and only once one is
                 * picked: without a monitor there is nothing for it to
                 * change. Hidden, it keeps what it holds - a template's
                 * status, or one picked before the last monitor was removed
                 * - and shows it again with the next monitor; onBeforeCreate
                 * never sends it without one.
                 */
                {
                  field: {
                    changeMonitorStatusTo: true,
                  },
                  title: "Change Monitor Status to",
                  stepId: "resources-affected",
                  description:
                    "This will change the status of all the monitors attached to this incident.",
                  fieldType: FormFieldSchemaType.Dropdown,
                  dropdownModal: {
                    type: MonitorStatus,
                    labelField: "name",
                    valueField: "_id",
                    sort: {
                      priority: SortOrder.Ascending,
                    },
                  },
                  required: false,
                  placeholder: "Monitor Status",
                  showIf: hasMonitors,
                  /*
                   * Monitor status is not scoped: every status page that
                   * lists the monitor shows it.
                   */
                  getFooterElement: (values: FormValues<Incident>) => {
                    if (
                      !values.changeMonitorStatusTo ||
                      getIdsFromFormValue(values.statusPages).length === 0
                    ) {
                      return undefined;
                    }

                    return (
                      <TranslatedScopeNotice
                        text={
                          IncidentStatusPageScopeCopy.changeMonitorStatusWarning
                        }
                        dataTestId="incident-create-monitor-status-scope-warning"
                      />
                    );
                  },
                  getSummaryElement: (item: FormValues<Incident>) => {
                    if (!item.changeMonitorStatusTo) {
                      return (
                        <p>
                          {translator.translateText(
                            "Status of the monitors will not be changed when this incident is created.",
                          )}
                        </p>
                      );
                    }

                    return (
                      <FetchMonitorStatuses
                        monitorStatusIds={[
                          new ObjectID(item.changeMonitorStatusTo.toString()),
                        ]}
                        shouldAnimate={false}
                      />
                    );
                  },
                },
                /*
                 * Whether the incident pauses its monitors' checks (#11141):
                 * under the monitors and the status it puts them in, and only
                 * once a monitor is picked, so declaring never pauses a
                 * monitor without the person seeing it. Ticked, as every
                 * incident declared by hand always paused them; unticked,
                 * they keep being checked. A monitor set to keep monitoring
                 * during incidents is never paused.
                 */
                {
                  field: {
                    pauseMonitoring: true,
                  },
                  title: "Pause Monitoring",
                  stepId: "resources-affected",
                  description:
                    "Stops checking these monitors until the incident is resolved. Monitors set to keep monitoring during incidents keep being checked.",
                  fieldType: FormFieldSchemaType.Checkbox,
                  defaultValue: true,
                  required: false,
                  showIf: hasMonitors,
                  getSummaryElement: (item: FormValues<Incident>) => {
                    return (
                      <BooleanValue
                        value={item.pauseMonitoring !== false}
                        dataTestId="incident-create-pause-monitoring-value"
                      />
                    );
                  },
                },
                /*
                 * Everything else the incident affects. Anchored on `hosts`;
                 * its payload is split back into each relation by the
                 * onChange below, and the hidden registrations further down
                 * load and send the rest.
                 */
                {
                  field: {
                    hosts: true,
                  },
                  title: "Other Affected Resources",
                  stepId: "resources-affected",
                  description:
                    "Search and attach the hosts, network devices, clusters, databases, cloud resources or services this incident affects.",
                  fieldType: FormFieldSchemaType.CustomComponent,
                  required: false,
                  getCustomElement: (
                    values: FormValues<Incident>,
                    elementProps: CustomElementProps,
                  ) => {
                    return (
                      <AffectedResourcesPicker
                        hosts={values.hosts as Array<Host>}
                        networkDevices={
                          values.networkDevices as Array<NetworkDevice>
                        }
                        kubernetesClusters={
                          values.kubernetesClusters as Array<KubernetesCluster>
                        }
                        dockerHosts={values.dockerHosts as Array<DockerHost>}
                        podmanHosts={values.podmanHosts as Array<PodmanHost>}
                        proxmoxClusters={
                          values.proxmoxClusters as Array<ProxmoxCluster>
                        }
                        openStackClouds={
                          values.openStackClouds as Array<OpenStackCloud>
                        }
                        vmwareVCenters={
                          values.vmwareVCenters as Array<VMwareVCenter>
                        }
                        xcpNgPools={values.xcpNgPools as Array<XcpNgPool>}
                        cephClusters={values.cephClusters as Array<CephCluster>}
                        storageArrays={
                          values.storageArrays as Array<StorageArray>
                        }
                        dockerSwarmClusters={
                          values.dockerSwarmClusters as Array<DockerSwarmCluster>
                        }
                        iotFleets={values.iotFleets as Array<IoTFleet>}
                        databaseServers={
                          values.databaseServers as Array<DatabaseServer>
                        }
                        cloudResources={
                          values.cloudResources as Array<CloudResource>
                        }
                        services={values.services as Array<Service>}
                        resourceTypes={OTHER_AFFECTED_RESOURCE_TYPES}
                        monitorFieldTitle="Monitors"
                        ariaLabelledby={elementProps.ariaLabelledby}
                        onChange={(payload: unknown) => {
                          elementProps.onChange?.(payload);
                        }}
                      />
                    );
                  },
                  onChange: (
                    value: unknown,
                    currentValues: FormValues<Incident>,
                    setNewFormValues: (values: FormValues<Incident>) => void,
                  ) => {
                    /*
                     * Defer the split so it runs after FormField's internal
                     * setFieldValue overwrites the field with our payload.
                     * The monitors are the other picker's: not written here.
                     */
                    if (isAffectedResourcesPayload(value)) {
                      const payload: typeof value = value;
                      queueMicrotask(() => {
                        setNewFormValues({
                          ...currentValues,
                          hosts: payload.hosts,
                          networkDevices: payload.networkDevices,
                          kubernetesClusters: payload.kubernetesClusters,
                          dockerHosts: payload.dockerHosts,
                          podmanHosts: payload.podmanHosts,
                          proxmoxClusters: payload.proxmoxClusters,
                          openStackClouds: payload.openStackClouds,
                          vmwareVCenters: payload.vmwareVCenters,
                          xcpNgPools: payload.xcpNgPools,
                          cephClusters: payload.cephClusters,
                          storageArrays: payload.storageArrays,
                          dockerSwarmClusters: payload.dockerSwarmClusters,
                          iotFleets: payload.iotFleets,
                          databaseServers: payload.databaseServers,
                          cloudResources: payload.cloudResources,
                          services: payload.services,
                        } as FormValues<Incident>);
                      });
                    }
                  },
                  /*
                   * What the picked monitors are linked to, added here
                   * (MonitorLinkedResourcesPrefill).
                   */
                  getFooterElement: (
                    values: FormValues<Incident>,
                    _error?: string,
                    footer?: FieldFooterProps,
                  ) => {
                    return (
                      <MonitorLinkedResourcesPrefill
                        monitorIds={values.monitors}
                        values={values as Record<string, unknown>}
                        footer={footer}
                        payloadKeys={INCIDENT_PREFILL_PAYLOAD_KEYS}
                        state={linkedResourcesPrefill}
                      />
                    );
                  },
                  /*
                   * The form holds bare IDs once the picker has written to
                   * it, or {_id, name} objects from a template or alert
                   * prefill the user has not touched. The read-only picker
                   * takes both and looks up any name it lacks, so the review
                   * step names every resource the user picked instead of
                   * counting them.
                   */
                  getSummaryElement: (item: FormValues<Incident>) => {
                    const hasResources: boolean = [
                      item.hosts,
                      item.networkDevices,
                      item.kubernetesClusters,
                      item.dockerHosts,
                      item.podmanHosts,
                      item.proxmoxClusters,
                      item.openStackClouds,
                      item.vmwareVCenters,
                      item.xcpNgPools,
                      item.cephClusters,
                      item.storageArrays,
                      item.dockerSwarmClusters,
                      item.iotFleets,
                      item.databaseServers,
                      item.cloudResources,
                      item.services,
                    ].some((resources: unknown): boolean => {
                      return Array.isArray(resources) && resources.length > 0;
                    });
                    if (!hasResources) {
                      return (
                        <p>
                          {translator.translateText(
                            "No other resources affected by this incident.",
                          )}
                        </p>
                      );
                    }
                    return (
                      <AffectedResourcesPicker
                        readOnly={true}
                        hosts={item.hosts as Array<Host>}
                        networkDevices={
                          item.networkDevices as Array<NetworkDevice>
                        }
                        kubernetesClusters={
                          item.kubernetesClusters as Array<KubernetesCluster>
                        }
                        dockerHosts={item.dockerHosts as Array<DockerHost>}
                        podmanHosts={item.podmanHosts as Array<PodmanHost>}
                        proxmoxClusters={
                          item.proxmoxClusters as Array<ProxmoxCluster>
                        }
                        openStackClouds={
                          item.openStackClouds as Array<OpenStackCloud>
                        }
                        vmwareVCenters={
                          item.vmwareVCenters as Array<VMwareVCenter>
                        }
                        xcpNgPools={item.xcpNgPools as Array<XcpNgPool>}
                        cephClusters={item.cephClusters as Array<CephCluster>}
                        storageArrays={
                          item.storageArrays as Array<StorageArray>
                        }
                        dockerSwarmClusters={
                          item.dockerSwarmClusters as Array<DockerSwarmCluster>
                        }
                        iotFleets={item.iotFleets as Array<IoTFleet>}
                        databaseServers={
                          item.databaseServers as Array<DatabaseServer>
                        }
                        cloudResources={
                          item.cloudResources as Array<CloudResource>
                        }
                        services={item.services as Array<Service>}
                        resourceTypes={OTHER_AFFECTED_RESOURCE_TYPES}
                        onChange={() => {
                          // Read-only: nothing to change.
                        }}
                      />
                    );
                  },
                },
                /*
                 * More fields: the status pages this incident is limited to.
                 * Left empty, it shows on and notifies every status page
                 * that lists its monitors, as always; picked, only those
                 * pages among them. The entity dropdown gives it a Labels
                 * tab, so every page with a label ('Region East') is one
                 * click.
                 */
                {
                  field: {
                    statusPages: true,
                  },
                  title: IncidentStatusPageScopeCopy.pickerTitle,
                  stepId: "resources-affected",
                  description: IncidentStatusPageScopeCopy.pickerDescription,
                  fieldType: FormFieldSchemaType.MultiSelectDropdown,
                  dropdownModal: {
                    type: StatusPage,
                    labelField: "name",
                    valueField: "_id",
                  },
                  required: false,
                  placeholder: IncidentStatusPageScopeCopy.pickerPlaceholder,
                  collapsibleSection: advancedSection,
                  getFooterElement: (values: FormValues<Incident>) => {
                    return (
                      <>
                        <StatusPagesNotListingMonitorsWarning
                          monitorIds={values.monitors}
                          statusPageIds={values.statusPages}
                        />
                        {isTemplateScopedToDeletedStatusPages &&
                        getIdsFromFormValue(values.statusPages).length === 0 ? (
                          <TranslatedScopeNotice
                            text={
                              IncidentStatusPageScopeCopy.declaringFromTemplateScopedToDeletedPagesWarning
                            }
                            dataTestId="incident-create-template-scoped-to-deleted-pages"
                          />
                        ) : (
                          <></>
                        )}
                        {getPrivateScopeWarning(values)}
                      </>
                    );
                  },
                  getSummaryElement: (item: FormValues<Incident>) => {
                    const statusPageIds: Array<string> = getIdsFromFormValue(
                      item.statusPages,
                    );

                    if (statusPageIds.length === 0) {
                      return (
                        <TranslatedScopeText
                          text={IncidentStatusPageScopeCopy.noScopeSummary}
                        />
                      );
                    }

                    return (
                      <FetchStatusPages
                        statusPageIds={statusPageIds.map(
                          (id: string): ObjectID => {
                            return new ObjectID(id);
                          },
                        )}
                      />
                    );
                  },
                },
                {
                  field: {
                    shouldStatusPageSubscribersBeNotifiedOnIncidentCreated:
                      true,
                  },

                  /*
                   * Starts as the project says (Incidents > Settings >
                   * Subscriber Notifications, #7606): ticked unless the
                   * project turned that off. Where it starts unticked, its
                   * question says so, here and on the summary.
                   */
                  title: "Notify Status Page Subscribers",
                  stepId: "resources-affected",
                  description: getNotifyBoxDescription(
                    declareDefaults.isNotifyTickedByDefault,
                  ),
                  fieldType: FormFieldSchemaType.Checkbox,
                  defaultValue: declareDefaults.isNotifyTickedByDefault,
                  required: false,
                  collapsibleSection: advancedSection,
                  /*
                   * Folded, but always on the review: whether subscribers
                   * are emailed, who that reaches and what they will be
                   * sent is the one folded default to read before
                   * declaring.
                   */
                  alwaysInSummary: true,
                  // Who that is, before anything is sent.
                  getFooterElement: (values: FormValues<Incident>) => {
                    return getAudienceSummary(values);
                  },
                  /*
                   * On the last step: whether the box is ticked, as every
                   * other box there says it, with what they will be sent
                   * beside it - 'Preview', each status page's email from
                   * the incident as declared here, on the same line as the
                   * Yes it belongs to ("Yes · Preview") - and who that
                   * reaches under them. There is nothing to preview when
                   * nothing will be sent: notifying is off, the incident
                   * will be private, or it is on no monitor.
                   *
                   * Where the project starts the box unticked, its "No" has
                   * "Change to Yes" beside it ("No · Change to Yes"):
                   * telling subscribers is one click on the last step,
                   * rather than going back two steps and opening More fields
                   * on Resources Affected (canTickNotifyOnReview).
                   */
                  getSummaryElement: (item: FormValues<Incident>) => {
                    return (
                      <>
                        <div
                          className="flex flex-wrap items-center gap-x-3 gap-y-1 focus:outline-none"
                          data-testid="incident-create-notify-subscribers-line"
                          ref={notifyReviewLineRef}
                          tabIndex={-1}
                        >
                          <BooleanValue
                            value={isNotifyTicked(item)}
                            dataTestId="incident-create-notify-subscribers-value"
                          />
                          {isNotifyingSubscribers(item) && hasMonitors(item) ? (
                            <SubscriberNotificationPreviewButton
                              dataTestId="incident-create-preview-notification"
                              getRequest={() => {
                                return getIncidentCreatedPreviewRequest({
                                  values: item as Record<string, unknown>,
                                  customFields: packCustomFieldFormValues({
                                    definitions: detailsStepDefinitions,
                                    formValues: item as JSONObject,
                                    startingCustomFields: startingCustomFields,
                                    isShown: isAskedOnIncidentForm,
                                  }),
                                });
                              }}
                            />
                          ) : (
                            <></>
                          )}
                          {canTickNotifyOnReview(item) ? (
                            <NotifySubscribersChangeToYes
                              onClick={tickNotifyOnReview}
                            />
                          ) : (
                            <></>
                          )}
                        </div>
                        {getAudienceSummary(item)}
                      </>
                    );
                  },
                },
                /*
                 * Hidden registrations so ModelForm.getSelectFields includes
                 * kubernetesClusters/dockerHosts/podmanHosts/
                 * proxmoxClusters/vmwareVCenters/xcpNgPools/cephClusters/
                 * storageArrays/dockerSwarmClusters/iotFleets/databaseServers/
                 * cloudResources/services on load and submit. (hosts is the
                 * Other Affected Resources picker's anchor, so it needs no
                 * registration of its own.)
                 */
                {
                  field: { networkDevices: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { kubernetesClusters: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { dockerHosts: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { podmanHosts: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { proxmoxClusters: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { openStackClouds: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { vmwareVCenters: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { xcpNgPools: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { cephClusters: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { storageArrays: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { dockerSwarmClusters: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { iotFleets: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { databaseServers: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { cloudResources: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                {
                  field: { services: true },
                  stepId: "resources-affected",
                  title: "",
                  fieldType: FormFieldSchemaType.Text,
                  required: false,
                  showIf: () => {
                    return false;
                  },
                },
                ...detailsStepFields,
                {
                  field: {
                    onCallDutyPolicies: true,
                  },
                  title: "On-Call Policy",
                  stepId: "on-call",
                  description:
                    "The on-call policies to page as soon as the incident is declared.",
                  glossaryTerm: GlossaryTerm.OnCallPolicy,
                  fieldType: FormFieldSchemaType.MultiSelectDropdown,
                  dropdownModal: {
                    type: OnCallDutyPolicy,
                    labelField: "name",
                    valueField: "_id",
                  },
                  required: isOnCallPolicyRequiredForValues,
                  placeholder: "Select on-call policies",
                  /*
                   * Where it is decided: says why it is optional when the
                   * project requires one but the incident starts acknowledged
                   * or resolved, warns when required and the declarer cannot
                   * read policies, or notes that leaving it empty starts
                   * acknowledged when that switch is active.
                   */
                  getFooterElement: (values: FormValues<Incident>) => {
                    if (
                      declareDefaults.isOnCallPolicyRequired &&
                      !isOnCallPolicyRequiredForValues(values)
                    ) {
                      return (
                        <p
                          role="note"
                          className="mt-2 text-sm text-gray-500"
                          data-testid={OPTIONAL_FOR_NON_OPEN_STATE_NOTE_TEST_ID}
                        >
                          {translator.translateText(
                            OPTIONAL_FOR_NON_OPEN_STATE_NOTE,
                          )}
                        </p>
                      );
                    }

                    if (
                      isOnCallPolicyRequiredForValues(values) &&
                      !canReadOnCallPolicies.isAllowed &&
                      Boolean(canReadOnCallPolicies.disabledReason) &&
                      IncidentOnCallPolicyRequirement.countOnCallPolicies(
                        (values as Record<string, unknown>)[
                          "onCallDutyPolicies"
                        ],
                      ) === 0
                    ) {
                      return (
                        <p
                          role="note"
                          className="mt-2 text-sm text-amber-700"
                          data-testid={
                            NO_ON_CALL_POLICY_READ_ACCESS_NOTE_TEST_ID
                          }
                        >
                          {translator.translateText(
                            NO_ON_CALL_POLICY_READ_ACCESS_NOTE,
                          )}
                        </p>
                      );
                    }

                    if (!startsAcknowledged(values)) {
                      return undefined;
                    }

                    return (
                      <p
                        role="note"
                        className="mt-2 text-sm text-gray-500"
                        data-testid={NO_POLICY_STARTS_ACKNOWLEDGED_NOTE_TEST_ID}
                      >
                        {translator.translateText(
                          NO_POLICY_STARTS_ACKNOWLEDGED_NOTE,
                        )}
                      </p>
                    );
                  },
                  getSummaryElement: (item: FormValues<Incident>) => {
                    if (
                      !item.onCallDutyPolicies ||
                      !Array.isArray(item.onCallDutyPolicies) ||
                      item.onCallDutyPolicies.length === 0
                    ) {
                      return (
                        <p>
                          {translator.translateText(
                            "No on-call policies will be executed when this incident is created.",
                          )}
                          {willAcknowledgeAlerts
                            ? ` ${translator.translateText(
                                ACKNOWLEDGED_ALERTS_NO_ON_CALL_NOTE,
                              )}`
                            : ""}
                        </p>
                      );
                    }

                    const onCallDutyPolicyIds: Array<ObjectID> = [];

                    for (const onCallDutyPolicy of item.onCallDutyPolicies) {
                      if (typeof onCallDutyPolicy === "string") {
                        onCallDutyPolicyIds.push(
                          new ObjectID(onCallDutyPolicy),
                        );
                        continue;
                      }

                      if (onCallDutyPolicy instanceof ObjectID) {
                        onCallDutyPolicyIds.push(onCallDutyPolicy);
                        continue;
                      }

                      if (onCallDutyPolicy instanceof OnCallDutyPolicy) {
                        onCallDutyPolicyIds.push(
                          new ObjectID(onCallDutyPolicy._id?.toString() || ""),
                        );
                        continue;
                      }
                    }

                    return (
                      <div>
                        <FetchOnCallDutyPolicies
                          onCallDutyPolicyIds={onCallDutyPolicyIds}
                        />
                      </div>
                    );
                  },
                },
                {
                  overrideField: {
                    incidentRoles: true,
                  },
                  showEvenIfPermissionDoesNotExist: true,
                  title: "Assign Incident Roles",
                  stepId: "on-call",
                  description:
                    "Who takes each role on this incident. You take any role marked Primary that you leave empty.",
                  fieldType: FormFieldSchemaType.CustomComponent,
                  required: false,
                  overrideFieldKey: "incidentRoles",
                  getCustomElement: (
                    _value: FormValues<Incident>,
                    props: CustomElementProps,
                  ) => {
                    return (
                      <IncidentRoleFormField
                        initialValue={roleAssignmentsRef.current}
                        onChange={(assignments: Array<RoleAssignment>) => {
                          roleAssignmentsRef.current = assignments;
                          if (props.onChange) {
                            props.onChange(assignments);
                          }
                        }}
                      />
                    );
                  },
                  getSummaryElement: (_item: FormValues<Incident>) => {
                    // Nobody picked: the person declaring takes the primary roles.
                    if (roleAssignmentsRef.current.length === 0) {
                      return (
                        <p>
                          {translator.translateText(
                            "Nobody picked. You take any role marked Primary.",
                          )}
                        </p>
                      );
                    }
                    return (
                      <FetchIncidentRoleAssignments
                        assignments={roleAssignmentsRef.current}
                      />
                    );
                  },
                },
              ]}
              steps={[
                {
                  title: "Incident Details",
                  id: "incident-details",
                },
                {
                  title: "Resources Affected",
                  id: "resources-affected",
                },
                ...detailsSteps,
                // Who is paged and who takes which role, on one step.
                {
                  title: "On-Call & Roles",
                  id: "on-call",
                },
              ]}
              onSuccess={async (createdItem: Incident) => {
                // Create incident member records for role assignments
                const projectId: ObjectID | null =
                  ProjectUtil.getCurrentProjectId();
                const incidentId: ObjectID = new ObjectID(
                  createdItem._id?.toString() || "",
                );
                const currentUserId: ObjectID | null = UserUtil.getUserId();

                if (projectId) {
                  // Create role assignments from form
                  if (roleAssignmentsRef.current.length > 0) {
                    for (const assignment of roleAssignmentsRef.current) {
                      for (const userId of assignment.userIds) {
                        try {
                          const incidentMember: IncidentMember =
                            new IncidentMember();
                          incidentMember.projectId = projectId;
                          incidentMember.incidentId = incidentId;
                          incidentMember.incidentRoleId = new ObjectID(
                            assignment.roleId,
                          );
                          incidentMember.userId = new ObjectID(userId);

                          await ModelAPI.create({
                            model: incidentMember,
                            modelType: IncidentMember,
                          });
                        } catch {
                          // Continue with other assignments even if one fails
                        }
                      }
                    }
                  }

                  // Assign creator to primary roles if no one is assigned
                  if (currentUserId) {
                    try {
                      // Fetch primary roles
                      const primaryRolesResult: ListResult<IncidentRole> =
                        await ModelAPI.getList<IncidentRole>({
                          modelType: IncidentRole,
                          query: {
                            projectId: projectId,
                            isPrimaryRole: true,
                          },
                          limit: LIMIT_PER_PROJECT,
                          skip: 0,
                          select: {
                            _id: true,
                          },
                          sort: {},
                        });

                      // Get the role IDs that already have assignments
                      const assignedRoleIds: Set<string> = new Set(
                        roleAssignmentsRef.current
                          .filter((a: RoleAssignment) => {
                            return a.userIds.length > 0;
                          })
                          .map((a: RoleAssignment) => {
                            return a.roleId;
                          }),
                      );

                      // Assign creator to primary roles that don't have anyone assigned
                      for (const primaryRole of primaryRolesResult.data) {
                        const roleId: string = primaryRole.id!.toString();
                        if (!assignedRoleIds.has(roleId)) {
                          try {
                            const incidentMember: IncidentMember =
                              new IncidentMember();
                            incidentMember.projectId = projectId;
                            incidentMember.incidentId = incidentId;
                            incidentMember.incidentRoleId = primaryRole.id!;
                            incidentMember.userId = currentUserId;

                            await ModelAPI.create({
                              model: incidentMember,
                              modelType: IncidentMember,
                            });
                          } catch {
                            // Continue even if assignment fails
                          }
                        }
                      }
                    } catch {
                      // Continue even if fetching primary roles fails
                    }
                  }
                }

                Navigation.navigate(
                  RouteUtil.populateRouteParams(
                    RouteUtil.populateRouteParams(
                      RouteMap[PageMap.INCIDENT_VIEW] as Route,
                      {
                        modelId: createdItem._id,
                      },
                    ),
                  ),
                );
              }}
              submitButtonText={"Declare Incident"}
              formType={FormType.Create}
              summary={{
                enabled: true,
              }}
            />
          )}
        </div>
      </Card>
    </Fragment>
  );
};

export default IncidentCreate;
