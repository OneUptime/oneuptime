import { JSONObject } from "../../Types/JSON";
import WorkingHours, {
  SimpleWorkingHours,
} from "../../Types/OnCallDutyPolicy/WorkingHours";
import { Hcl, HclExpression, HclObjectAttribute } from "./Hcl";
import {
  isJSONObject,
  isMonitorSecretReference,
  isSecretHeaderName,
  jsonencodeWithSecretVariables,
  TerraformVariableCollector,
  unwrapApiNumber,
  unwrapApiString,
} from "./TerraformValues";

/*
 * A monitor's steps as the provider's typed `monitor_steps` attribute.
 *
 * This is the provider's MonitorStepsFromAPI
 * (Scripts/TerraformProvider/StaticFiles/monitorsteps.go), ported field for
 * field: the provider stores exactly that conversion of the API's value in
 * its state, so configuration written from the same conversion matches the
 * state and `terraform plan` stays clean after an import. Like the provider:
 *
 *   - server-generated ids, `defaultMonitorStatusId` and the server-hydrated
 *     `snmpMonitor` are dropped, as is any key the schema does not model;
 *   - empty strings and empty lists or maps count as unset;
 *   - a filter's value is written as a string ("200", "99.5");
 *   - the per-monitor-type configuration objects (log_monitor, sql_monitor,
 *     ...) are raw JSON, written with jsonencode().
 *
 * Unlike the provider, secrets never reach the page: a TLS client key, its
 * passphrase, a credential header and any secret inside the raw JSON objects
 * are read from a Terraform variable instead (see TerraformVariableCollector).
 * Monitor secret references ({{monitorSecrets.name}}) are kept: they are not
 * the secret itself.
 */

const DESTINATION_TYPES: ReadonlyArray<string> = ["URL", "IP", "Hostname"];

// Per-monitor-type configuration objects: provider attribute, API key.
export const MONITOR_STEP_SUB_CONFIGS: ReadonlyArray<{
  attributeName: string;
  apiKey: string;
}> = [
  { attributeName: "log_monitor", apiKey: "logMonitor" },
  // A Security Events monitor's step (#10984).
  {
    attributeName: "security_events_monitor",
    apiKey: "securityEventsMonitor",
  },
  { attributeName: "trace_monitor", apiKey: "traceMonitor" },
  { attributeName: "llm_monitor", apiKey: "llmMonitor" },
  { attributeName: "metric_monitor", apiKey: "metricMonitor" },
  { attributeName: "exception_monitor", apiKey: "exceptionMonitor" },
  { attributeName: "profile_monitor", apiKey: "profileMonitor" },
  { attributeName: "network_device_monitor", apiKey: "networkDeviceMonitor" },
  { attributeName: "dns_monitor", apiKey: "dnsMonitor" },
  { attributeName: "domain_monitor", apiKey: "domainMonitor" },
  { attributeName: "dnssec_monitor", apiKey: "dnssecMonitor" },
  { attributeName: "sql_monitor", apiKey: "sqlMonitor" },
  { attributeName: "database_monitor", apiKey: "databaseMonitor" },
  {
    attributeName: "external_status_page_monitor",
    apiKey: "externalStatusPageMonitor",
  },
  { attributeName: "kubernetes_monitor", apiKey: "kubernetesMonitor" },
  { attributeName: "docker_monitor", apiKey: "dockerMonitor" },
  { attributeName: "host_monitor", apiKey: "hostMonitor" },
  { attributeName: "podman_monitor", apiKey: "podmanMonitor" },
  { attributeName: "proxmox_monitor", apiKey: "proxmoxMonitor" },
  { attributeName: "openstack_monitor", apiKey: "openstackMonitor" },
  { attributeName: "vmware_monitor", apiKey: "vmwareMonitor" },
  { attributeName: "xcp_ng_monitor", apiKey: "xcpNgMonitor" },
  { attributeName: "docker_swarm_monitor", apiKey: "dockerSwarmMonitor" },
  { attributeName: "ceph_monitor", apiKey: "cephMonitor" },
  { attributeName: "storage_array_monitor", apiKey: "storageArrayMonitor" },
  { attributeName: "iot_monitor", apiKey: "iotMonitor" },
  { attributeName: "probe_status_monitor", apiKey: "probeStatusMonitor" },
  // A Cron Job monitor's schedule, grace period and max duration.
  { attributeName: "cron_job_monitor", apiKey: "cronJobMonitor" },
];

/*
 * Filter options that are raw JSON, like the step sub-configs: provider
 * attribute, CriteriaFilter key. A filter option CriteriaFilterSchema accepts
 * with no attribute here (nor a typed one, like disk_path) is dropped by the
 * provider and by this export (TerraformMonitorStepFilterOptions.test.ts).
 */
export const FILTER_JSON_OPTIONS: ReadonlyArray<{
  attributeName: string;
  apiKey: string;
}> = [
  { attributeName: "metric_monitor_options", apiKey: "metricMonitorOptions" },
  { attributeName: "snmp_monitor_options", apiKey: "snmpMonitorOptions" },
  {
    attributeName: "database_monitor_options",
    apiKey: "databaseMonitorOptions",
  },
  // A Result Value filter's field path (resultValuePath).
  {
    attributeName: "custom_code_monitor_options",
    apiKey: "customCodeMonitorOptions",
  },
];

const INCIDENT_AND_ALERT_ID_LISTS: ReadonlyArray<{
  attributeName: string;
  apiKey: string;
}> = [
  { attributeName: "on_call_policy_ids", apiKey: "onCallPolicyIds" },
  { attributeName: "label_ids", apiKey: "labelIds" },
  { attributeName: "owner_team_ids", apiKey: "ownerTeamIds" },
  { attributeName: "owner_user_ids", apiKey: "ownerUserIds" },
];

export interface MonitorStepsHclContext {
  variables: TerraformVariableCollector;
  // Prefix of the variables secrets are read from, e.g. the resource's local name.
  variablePrefix: string;
  // How the monitor is called in variable descriptions.
  monitorLabel: string;
  /*
   * The name of the record an id stands for (a monitor status, a severity),
   * written in a comment after it. Comments are not part of the value, so
   * they never change what Terraform reads.
   */
  describeId?: ((id: string) => string | undefined) | undefined;
}

// `{_type: ..., value: {...}}` -> the inner object; anything else as it is.
function unwrapEnvelope(value: JSONObject): JSONObject {
  if (typeof value["_type"] === "string" && isJSONObject(value["value"])) {
    return value["value"] as JSONObject;
  }

  return value;
}

function apiBool(value: unknown): boolean | null {
  return typeof value === "boolean" ? value : null;
}

function apiInteger(value: unknown): number | null {
  const number: number | null = unwrapApiNumber(value);

  return number === null ? null : Math.trunc(number);
}

const DECIMAL: RegExp = /^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/;

/*
 * A number that may have a fraction (a change of 12.5 %): a JSON number, or
 * its digits as text, as the provider's monitorStepsAPIFloat64 reads one.
 */
function apiFloat(value: unknown): number | null {
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }

  if (typeof value === "string" && DECIMAL.test(value.trim())) {
    const number: number = Number(value.trim());

    return Number.isFinite(number) ? number : null;
  }

  return null;
}

// A filter value: strings as they are, numbers as JSON writes them.
function apiNumberOrString(value: unknown): string | null {
  if (typeof value === "string") {
    return value.length > 0 ? value : null;
  }

  if (typeof value === "number" && Number.isFinite(value)) {
    return JSON.stringify(value);
  }

  return null;
}

function apiStringList(value: unknown): Array<string> | null {
  if (!Array.isArray(value) || value.length === 0) {
    return null;
  }

  const strings: Array<string> = value
    .map((item: unknown): string | null => {
      return unwrapApiString(item);
    })
    .filter((item: string | null): item is string => {
      return item !== null;
    });

  return strings.length > 0 ? strings : null;
}

class AttributeList {
  public readonly attributes: Array<HclObjectAttribute> = [];

  public constructor(
    private readonly describeId?:
      | ((id: string) => string | undefined)
      | undefined,
  ) {}

  public add(
    key: string,
    value: HclExpression | null,
    comment?: string | undefined,
  ): void {
    if (value) {
      this.attributes.push(comment ? { key, value, comment } : { key, value });
    }
  }

  public addString(key: string, value: string | null): void {
    this.add(key, value === null ? null : Hcl.string(value));
  }

  // An id, with the name of its record in a comment when it is known.
  public addId(key: string, value: string | null): void {
    this.add(
      key,
      value === null ? null : Hcl.string(value),
      value === null ? undefined : this.describeId?.(value),
    );
  }

  // A list of ids, each with the name of its record.
  public addIdList(key: string, value: Array<string> | null): void {
    if (value === null) {
      return;
    }

    const names: Array<string | undefined> = value.map(
      (id: string): string | undefined => {
        return this.describeId?.(id);
      },
    );

    if (value.length === 1) {
      this.add(key, Hcl.tuple([Hcl.string(value[0] as string)]), names[0]);
      return;
    }

    this.add(
      key,
      Hcl.tuple(
        value.map((id: string, index: number) => {
          return { value: Hcl.string(id), comment: names[index] };
        }),
      ),
    );
  }

  public addBool(key: string, value: boolean | null): void {
    this.add(key, value === null ? null : Hcl.bool(value));
  }

  public addNumber(key: string, value: number | null): void {
    this.add(key, value === null ? null : Hcl.number(value));
  }

  public addStringList(key: string, value: Array<string> | null): void {
    this.add(
      key,
      value === null
        ? null
        : Hcl.tuple(
            value.map((item: string): HclExpression => {
              return Hcl.string(item);
            }),
          ),
    );
  }

  public toObject(): HclExpression {
    return Hcl.object(this.attributes);
  }
}

// A raw-JSON option: present only when the API holds an object for it.
function rawJsonOption(
  value: unknown,
  attributeName: string,
  context: MonitorStepsHclContext,
): HclExpression | null {
  if (!isJSONObject(value)) {
    return null;
  }

  return jsonencodeWithSecretVariables({
    value,
    variables: context.variables,
    variablePrefix: `${context.variablePrefix}_${attributeName}`,
    describe: (key: string): string => {
      return `The ${key} in the ${attributeName} settings of ${context.monitorLabel}.`;
    },
  });
}

/*
 * A secret string: read from a variable, unless it is a reference to a
 * monitor secret.
 */
function secretString(
  value: string | null,
  attributeName: string,
  description: string,
  context: MonitorStepsHclContext,
): HclExpression | null {
  if (value === null) {
    return null;
  }

  if (isMonitorSecretReference(value)) {
    return Hcl.string(value);
  }

  return context.variables.add(
    `${context.variablePrefix}_${attributeName}`,
    description,
  );
}

function filterToHcl(
  value: unknown,
  context: MonitorStepsHclContext,
): HclExpression | null {
  if (!isJSONObject(value)) {
    return null;
  }

  const filter: JSONObject = unwrapEnvelope(value);
  const attributes: AttributeList = new AttributeList();

  attributes.addString("check_on", unwrapApiString(filter["checkOn"]));
  attributes.addString("filter_type", unwrapApiString(filter["filterType"]));
  attributes.addString("value", apiNumberOrString(filter["value"]));
  attributes.addBool("evaluate_over_time", apiBool(filter["evaluateOverTime"]));

  const overTime: unknown = filter["evaluateOverTimeOptions"];

  if (isJSONObject(overTime)) {
    attributes.addNumber(
      "evaluate_over_time_minutes",
      apiInteger(overTime["timeValueInMinutes"]),
    );
    attributes.addString(
      "evaluate_over_time_type",
      unwrapApiString(overTime["evaluateOverTimeType"]),
    );
    attributes.addString(
      "evaluate_over_time_no_data_policy",
      unwrapApiString(overTime["onNoDataPolicy"]),
    );
    // A percentile, and how a count of the window's checks is compared (#10355).
    attributes.addNumber(
      "evaluate_over_time_percentile",
      apiInteger(overTime["percentile"]),
    );
    attributes.addString(
      "evaluate_over_time_count_filter_type",
      unwrapApiString(overTime["countFilterType"]),
    );
    attributes.addNumber(
      "evaluate_over_time_count_value",
      apiInteger(overTime["countValue"]),
    );
    // How far from the previous check a value has to move (#10821).
    attributes.addString(
      "evaluate_over_time_change_type",
      unwrapApiString(overTime["changeType"]),
    );
    attributes.addNumber(
      "evaluate_over_time_change_value",
      apiFloat(overTime["changeValue"]),
    );
  }

  const serverOptions: unknown = filter["serverMonitorOptions"];

  if (isJSONObject(serverOptions)) {
    attributes.addString(
      "disk_path",
      unwrapApiString(serverOptions["diskPath"]),
    );
  }

  for (const option of FILTER_JSON_OPTIONS) {
    attributes.add(
      option.attributeName,
      rawJsonOption(filter[option.apiKey], option.attributeName, context),
    );
  }

  return attributes.toObject();
}

function incidentOrAlertToHcl(
  value: unknown,
  kind: "incident" | "alert",
  context: MonitorStepsHclContext,
): HclExpression | null {
  if (!isJSONObject(value)) {
    return null;
  }

  const template: JSONObject = unwrapEnvelope(value);
  const attributes: AttributeList = new AttributeList(context.describeId);

  attributes.addString("title", unwrapApiString(template["title"]));
  attributes.addString("description", unwrapApiString(template["description"]));

  if (kind === "incident") {
    attributes.addId(
      "incident_severity_id",
      unwrapApiString(template["incidentSeverityId"]),
    );
    attributes.addBool(
      "auto_resolve_incident",
      apiBool(template["autoResolveIncident"]),
    );
  } else {
    attributes.addId(
      "alert_severity_id",
      unwrapApiString(template["alertSeverityId"]),
    );
    attributes.addBool(
      "auto_resolve_alert",
      apiBool(template["autoResolveAlert"]),
    );
  }

  attributes.addString(
    "remediation_notes",
    unwrapApiString(template["remediationNotes"]),
  );

  for (const list of INCIDENT_AND_ALERT_ID_LISTS) {
    attributes.addIdList(
      list.attributeName,
      apiStringList(template[list.apiKey]),
    );
  }

  if (kind === "incident") {
    attributes.add(
      "incident_member_roles",
      incidentMemberRolesToHcl(template["incidentMemberRoles"], context),
    );
    attributes.addBool(
      "show_incident_on_status_page",
      apiBool(template["showIncidentOnStatusPage"]),
    );
  }

  attributes.addBool("is_private", apiBool(template["isPrivate"]));

  return attributes.toObject();
}

/*
 * The people an incident template gives a role (#10984): one
 * { role_id, user_id } per person and role, each id a string or an
 * ObjectID wrapper, as the provider reads them. A pair without both is left
 * out, as the provider leaves it out.
 */
function incidentMemberRolesToHcl(
  value: unknown,
  context: MonitorStepsHclContext,
): HclExpression | null {
  return objectList(value, (item: unknown): HclExpression | null => {
    if (!isJSONObject(item)) {
      return null;
    }

    const roleId: string | null = unwrapApiString(item["roleId"]);
    const userId: string | null = unwrapApiString(item["userId"]);

    if (roleId === null || userId === null) {
      return null;
    }

    const role: AttributeList = new AttributeList(context.describeId);
    role.addId("role_id", roleId);
    role.addId("user_id", userId);

    return role.toObject();
  });
}

function objectList(
  value: unknown,
  convert: (item: unknown) => HclExpression | null,
): HclExpression | null {
  if (!Array.isArray(value) || value.length === 0) {
    return null;
  }

  const items: Array<HclExpression> = value
    .map(convert)
    .filter((item: HclExpression | null): item is HclExpression => {
      return item !== null;
    });

  return items.length > 0 ? Hcl.tuple(items) : null;
}

const DAY_NAMES: ReadonlyArray<string> = [
  "Monday",
  "Tuesday",
  "Wednesday",
  "Thursday",
  "Friday",
  "Saturday",
  "Sunday",
];

// "Monday to Friday", "Monday, Wednesday, Sunday": the days, for a comment.
function describeDays(days: Array<number>): string {
  const runs: Array<Array<number>> = [];

  for (const day of days) {
    const run: Array<number> | undefined = runs[runs.length - 1];

    if (run && run[run.length - 1] === day - 1) {
      run.push(day);
    } else {
      runs.push([day]);
    }
  }

  return runs
    .map((run: Array<number>): string => {
      const first: string = DAY_NAMES[run[0]!] || String(run[0]);
      const last: string =
        DAY_NAMES[run[run.length - 1]!] || String(run[run.length - 1]);

      if (run.length === 1) {
        return first;
      }

      return run.length === 2 ? `${first}, ${last}` : `${first} to ${last}`;
    })
    .join(", ");
}

/*
 * A criteria's active hours as the provider reads them (#10822): the same
 * hours on the days picked, read with the server's own WorkingHours. Hours
 * that are not alike on each day - or in a zone nobody knows - are left out,
 * as the provider leaves them (with a warning that an apply removes them).
 */
function activeHoursToHcl(
  value: unknown,
  timezone: string | null,
): HclExpression | null {
  if (!isJSONObject(value)) {
    return null;
  }

  const hours: SimpleWorkingHours | null = WorkingHours.toSimpleHours({
    hours: value,
    timezone: timezone,
  });

  if (!hours) {
    return null;
  }

  const attributes: AttributeList = new AttributeList();

  attributes.add(
    "days",
    Hcl.tuple(
      hours.days.map((day: number): HclExpression => {
        return Hcl.number(day);
      }),
    ),
    describeDays(hours.days),
  );
  attributes.addString("from", hours.from);
  attributes.addString("to", hours.to);

  return attributes.toObject();
}

function criteriaToHcl(
  value: unknown,
  context: MonitorStepsHclContext,
): HclExpression | null {
  if (!isJSONObject(value)) {
    return null;
  }

  const criteria: JSONObject = unwrapEnvelope(value);
  const attributes: AttributeList = new AttributeList(context.describeId);

  attributes.addString("name", unwrapApiString(criteria["name"]));
  attributes.addString("description", unwrapApiString(criteria["description"]));
  attributes.addString(
    "filter_condition",
    unwrapApiString(criteria["filterCondition"]),
  );
  attributes.addId(
    "monitor_status_id",
    unwrapApiString(criteria["monitorStatusId"]),
  );
  attributes.addBool(
    "change_monitor_status",
    apiBool(criteria["changeMonitorStatus"]),
  );
  attributes.addBool("create_incidents", apiBool(criteria["createIncidents"]));
  attributes.addBool("create_alerts", apiBool(criteria["createAlerts"]));
  attributes.addBool("is_enabled", apiBool(criteria["isEnabled"]));
  attributes.addBool(
    "open_for_every_email",
    apiBool(criteria["openForEveryEmail"]),
  );
  attributes.add(
    "incident_grouping",
    rawJsonOption(criteria["incidentGrouping"], "incident_grouping", context),
  );
  attributes.add(
    "filters",
    objectList(criteria["filters"], (item: unknown): HclExpression | null => {
      return filterToHcl(item, context);
    }),
  );
  // What has to hold before what the criteria opened resolves (#10822).
  attributes.add(
    "recovery_filters",
    objectList(
      criteria["recoveryFilters"],
      (item: unknown): HclExpression | null => {
        return filterToHcl(item, context);
      },
    ),
  );
  attributes.addString(
    "recovery_filter_condition",
    unwrapApiString(criteria["recoveryFilterCondition"]),
  );
  // When the criteria is judged, on its time zone's clock (#10822).
  const timezone: string | null = unwrapApiString(
    criteria["activeHoursTimezone"],
  );
  attributes.add(
    "active_hours",
    activeHoursToHcl(criteria["activeHours"], timezone),
  );
  attributes.addString("active_hours_timezone", timezone);
  attributes.add(
    "incidents",
    objectList(criteria["incidents"], (item: unknown): HclExpression | null => {
      return incidentOrAlertToHcl(item, "incident", context);
    }),
  );
  attributes.add(
    "alerts",
    objectList(criteria["alerts"], (item: unknown): HclExpression | null => {
      return incidentOrAlertToHcl(item, "alert", context);
    }),
  );

  return attributes.toObject();
}

function requestHeadersToHcl(
  value: unknown,
  context: MonitorStepsHclContext,
): HclExpression | null {
  if (!isJSONObject(value)) {
    return null;
  }

  const attributes: Array<HclObjectAttribute> = [];

  for (const name of Object.keys(value)) {
    const headerValue: unknown = value[name];

    // The provider keeps string values only (an empty one included).
    if (typeof headerValue !== "string") {
      continue;
    }

    if (
      headerValue.length > 0 &&
      isSecretHeaderName(name) &&
      !isMonitorSecretReference(headerValue)
    ) {
      attributes.push({
        key: name,
        value: context.variables.add(
          `${context.variablePrefix}_header_${name}`,
          `The ${name} header ${context.monitorLabel} sends.`,
        ),
      });
      continue;
    }

    attributes.push({ key: name, value: Hcl.string(headerValue) });
  }

  return attributes.length > 0 ? Hcl.object(attributes) : null;
}

function stepToHcl(
  value: unknown,
  context: MonitorStepsHclContext,
): HclExpression | null {
  if (!isJSONObject(value)) {
    return null;
  }

  const step: JSONObject = unwrapEnvelope(value);
  const attributes: AttributeList = new AttributeList();

  const destination: unknown = step["monitorDestination"];

  if (isJSONObject(destination)) {
    const destinationValue: string | null = unwrapApiString(
      destination["value"],
    );
    const destinationType: unknown = destination["_type"];

    if (
      destinationValue !== null &&
      typeof destinationType === "string" &&
      DESTINATION_TYPES.includes(destinationType)
    ) {
      attributes.addString("monitor_destination", destinationValue);
      attributes.addString("monitor_destination_type", destinationType);
    }
  }

  attributes.addNumber("port", apiInteger(step["monitorDestinationPort"]));
  attributes.addString("request_type", unwrapApiString(step["requestType"]));
  attributes.add(
    "request_headers",
    requestHeadersToHcl(step["requestHeaders"], context),
  );
  attributes.addString("request_body", unwrapApiString(step["requestBody"]));
  attributes.addString(
    "request_body_format",
    unwrapApiString(step["requestBodyFormat"]),
  );
  attributes.addBool(
    "do_not_follow_redirects",
    apiBool(step["doNotFollowRedirects"]),
  );
  attributes.addBool(
    "allow_self_signed_certificates",
    apiBool(step["allowSelfSignedCertificates"]),
  );
  attributes.addString(
    "tls_client_certificate",
    unwrapApiString(step["tlsClientCertificate"]),
  );
  attributes.add(
    "tls_client_key",
    secretString(
      unwrapApiString(step["tlsClientKey"]),
      "tls_client_key",
      `The TLS client key ${context.monitorLabel} uses.`,
      context,
    ),
  );
  attributes.add(
    "tls_client_key_passphrase",
    secretString(
      unwrapApiString(step["tlsClientKeyPassphrase"]),
      "tls_client_key_passphrase",
      `The passphrase of the TLS client key ${context.monitorLabel} uses.`,
      context,
    ),
  );
  attributes.addString("custom_code", unwrapApiString(step["customCode"]));
  attributes.addStringList(
    "screen_size_types",
    apiStringList(step["screenSizeTypes"]),
  );
  attributes.addStringList(
    "browser_types",
    apiStringList(step["browserTypes"]),
  );
  attributes.addNumber(
    "retry_count_on_error",
    apiInteger(step["retryCountOnError"]),
  );
  attributes.addNumber(
    "request_timeout_in_ms",
    apiInteger(step["requestTimeoutInMs"]),
  );
  attributes.addNumber("retry_count", apiInteger(step["retryCount"]));
  // What a template's monitors keep as their own when it syncs (#10984).
  attributes.addStringList(
    "do_not_sync_fields",
    apiStringList(step["doNotSyncFields"]),
  );

  for (const subConfig of MONITOR_STEP_SUB_CONFIGS) {
    attributes.add(
      subConfig.attributeName,
      rawJsonOption(step[subConfig.apiKey], subConfig.attributeName, context),
    );
  }

  const criteria: unknown = step["monitorCriteria"];

  if (isJSONObject(criteria)) {
    attributes.add(
      "criteria",
      objectList(
        unwrapEnvelope(criteria)["monitorCriteriaInstanceArray"],
        (item: unknown): HclExpression | null => {
          return criteriaToHcl(item, context);
        },
      ),
    );
  }

  return attributes.toObject();
}

/*
 * The `monitor_steps` value for a monitor's API value, or null when the
 * monitor has no steps (or the value is not a MonitorSteps object), in which
 * case the attribute is left out and the provider keeps what the server has.
 */
export function monitorStepsToHcl(
  value: unknown,
  context: MonitorStepsHclContext,
): HclExpression | null {
  if (!isJSONObject(value)) {
    return null;
  }

  const inner: JSONObject = isJSONObject(value["value"])
    ? (value["value"] as JSONObject)
    : value;

  return objectList(
    inner["monitorStepsInstanceArray"],
    (item: unknown): HclExpression | null => {
      return stepToHcl(item, context);
    },
  );
}
