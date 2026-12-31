import AllModelTypes from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import Permission, { PermissionProps } from "../../../Types/Permission";
import { PermissionHelper } from "../../../Types/PermissionHelper";
import { describe, expect, test } from "@jest/globals";

/*
 * The per-domain role tiers (MonitorAdmin/Member/Viewer and the ten families
 * beside it) were rolled out family by family: one commit renamed the legacy
 * "Manager" role inside each model's own access lists, and nothing ever asked
 * which models a role holder also needs. Every gap that produced issue #3305 is
 * of that shape - a model filed under the wrong family, or under none.
 *
 * The gaps are invisible to review because they are gaps: the list looks
 * perfectly ordinary, it simply omits three entries that its sibling two files
 * over has. StatusPageOwnerTeam carried the StatusPage tiers while
 * StatusPageOwnerRule did not; nothing in either file hinted at the difference.
 *
 * So this sweeps every model whose name puts it in a domain and asks whether
 * its read list admits that domain's roles. Anything that legitimately does not
 * is listed below with the reason, and that list may only shrink.
 */

type ModelType = { new (): BaseModel };

const MODEL_TYPES: Array<ModelType> = AllModelTypes as Array<ModelType>;

/*
 * Model-name prefix -> role family, matched first-wins, so the order is part of
 * the mapping and not decoration. Two prefixes have to sit where they are:
 * IncomingCallPolicy* belongs to the on-call family rather than to a family of
 * its own, and ScheduledMaintenance* has to be tried before any shorter prefix
 * that is a prefix of it. Adding a family means thinking about where it goes in
 * this list, not appending to the end.
 */
const DOMAIN_PREFIXES: Array<[string, string]> = [
  ["ScheduledMaintenance", "ScheduledMaintenance"],
  ["IncomingCallPolicy", "OnCall"],
  ["OnCallDutyPolicy", "OnCall"],
  ["StatusPage", "StatusPage"],
  ["Telemetry", "Telemetry"],
  ["Incident", "Incident"],
  ["Alert", "Alert"],
  ["Monitor", "Monitor"],
  ["Workflow", "Workflow"],
  ["Runbook", "Runbook"],
  ["Security", "Security"],
  /*
   * Data Security (DSPM): which stores hold card numbers, and who can reach
   * them, is security data - read by the Security tiers, like the SIEM.
   */
  ["DataStore", "Security"],
  ["DataSecurity", "Security"],
];

/*
 * Models that belong to a domain but are not named for it, so no prefix will
 * ever reach them. A per-user saved view of logs, metrics or traces is a
 * telemetry object whatever its class is called - and all three were readable
 * only by the project-wide roles, so a Telemetry Admin could not open a view
 * they had saved themselves.
 *
 * This is the sweep's blind spot written down. A name-based sweep cannot find
 * these on its own; the only defence is naming them.
 */
const DOMAIN_BY_MODEL: Record<string, string> = {
  LogSavedView: "Telemetry",
  MetricSavedView: "Telemetry",
  TraceSavedView: "Telemetry",
  ExceptionSavedView: "Telemetry",

  /*
   * The whole SIEM, and not one table of it is named for its domain: a Sigma
   * rule, a TAXII subscription and a managed security source connection. They
   * shipped reading through the Telemetry tiers because they arrived beside
   * logs and traces in ClickHouse, which made "can read every log in the
   * project" and "can read the security events" one decision. Splitting them is
   * what the Security tiers are for, and naming the models here is what keeps
   * another from quietly shipping back under Telemetry.
   */
  DetectionRule: "Security",
  ThreatIntelFeed: "Security",
  /*
   * The managed connector framework, Google SecOps (Chronicle) included: one
   * row per polled security product plus its run history. Same domain for the
   * same reason.
   */
  SecurityEventConnection: "Security",
  SecurityEventConnectionRun: "Security",
};

/*
 * Models in a domain whose read list deliberately does not admit that domain's
 * roles, and why. Every entry here is a table a domain role holder is meant to
 * be kept out of, not a table nobody got round to.
 *
 * This list may only shrink. A new entry means either a real omission of the
 * #3305 kind, or a new table that has to justify itself here.
 */
const NOT_READABLE_BY_THEIR_DOMAIN_ROLES: Array<string> = [
  /*
   * The telemetry ingestion key is the credential a collector authenticates
   * with: not telemetry data. (TelemetryUsageBilling left this list when
   * usage was counted where billing is off too, issue #5916: how much
   * telemetry a project sends is read by the Telemetry roles now, and only
   * its cost column stays with the billing readers.)
   */
  "TelemetryIngestionKey",

  /*
   * What ingest refused from an ingestion key (issue #6378) is read with
   * the key, by the same people: a row names the key and what was refused
   * from it, so a role kept from the keys is kept from their refusals too.
   */
  "TelemetryIngestionKeyRefusal",

  /*
   * Secrets and credentials. These hold the values a monitor or runbook step
   * authenticates with; the whole point of them is that the people who
   * configure the resource cannot read them back. (Runbook credentials were
   * one, until they were removed.)
   */
  "MonitorSecret",
  /*
   * Which network devices each Network Device monitor's steps name, kept by
   * Postgres from the steps for the poll and trap fan-out to look monitors
   * up by device. Nobody reads it but the server, as root: the monitors'
   * readers read the same thing in the steps themselves.
   */
  "MonitorNetworkDevice",
  /*
   * A change of many monitors' template, and how far it got (#11260,
   * #11266). Nobody reads this table through the API: its access lists are
   * empty, the server writes every row as root, and the change's own route
   * (MonitorTemplateChangeAPI) reads it and decides who may see and act on
   * which change, as NetworkDeviceDiscoveryImport's does.
   */
  "MonitorTemplateChange",
  /*
   * Runbook variables hold the secrets runbook steps sign in with (runbook
   * secrets became variables). A Runbook Admin reads them, to name them in
   * the steps it writes; Runbook Members and Viewers do not.
   */
  "RunbookVariable",

  /*
   * Identity configuration for a status page, and the audit trail of the
   * directory syncs against it. Administering who may sign in to a status page
   * is a project-administration job, not a status-page-authoring one, which is
   * why these sit on the Settings tiers instead.
   */
  "StatusPageOIDC",
  "StatusPageSCIM",
  "StatusPageSCIMLog",
  "StatusPageSSO",

  /*
   * Session rows for status page visitors. Nobody reads this table through the
   * API at all - its access lists are empty and the service reaches it as root.
   */
  "StatusPagePrivateUserSession",

  /*
   * The groups of Data Security issues one mistake made (#10370). Nobody
   * reads this table through the API either: its access lists are empty, and
   * Data Security's own route (Server/Utils/DataSecurity/DataSecurityIssueGroups)
   * reads it as root and answers it to whoever reads Data Security issues -
   * the Security tiers among them - across the whole project. A group's name
   * and facts come from many stores' tags and names, so a reader held to some
   * labels gets none: a generic read would tell them of stores they may not
   * read.
   */
  "DataSecurityIssueGroup",

  /*
   * When each blocklist destination was last read back (#12499). Nobody
   * reads this table through the API: its access lists are empty, and the
   * blocklist's enforcement rows - which the Security tiers read - carry it
   * to their readers as each row's confirmation
   * (SecurityBlockEnforcementService).
   */
  "SecurityBlockDestinationConfirmation",

  /*
   * The live document an incident's postmortem is written in together
   * (#12071). Nobody reads this table through the API: its access lists are
   * empty, and the postmortem editor's realtime channel reads it as root for
   * whoever reads the incident (PostmortemCollaboration), the incident's own
   * read deciding it.
   */
  "IncidentPostmortemDocument",

  /*
   * That document's edits, each kept as it is made until it is folded into
   * the document (#12174): read and written only by OneUptime, as root,
   * like the document itself.
   */
  "IncidentPostmortemDocumentEdit",

  /*
   * What a source map holds, kept once for its service (#12293). Nobody
   * reads this table through the API: its access lists are empty, and a
   * map's content is read through its TelemetrySourceMap row, with that
   * row's permissions (TelemetrySourceMapService, as root).
   */
  "TelemetrySourceMapContent",

  /*
   * The inbound call policy, its attached phone numbers, and its escalation
   * rules are configured under Settings -> Calls rather than alongside on-call
   * schedules, so they follow the Settings tiers. So do its owners, which are
   * read through the policy they own (OwnerTablesReadThroughResource): an
   * on-call role, which reads no incoming call policy, sees and changes none
   * of their owners. Its label and owner rules, which only project owners
   * and admins write, are read by the on-call tiers.
   */
  "IncomingCallPolicy",
  "IncomingCallPolicyEscalationRule",
  "IncomingCallPolicyOwnerTeam",
  "IncomingCallPolicyOwnerUser",
  "IncomingCallPolicyPhoneNumber",
];

/*
 * Columns inside an in-domain table whose read list deliberately stops short of
 * the domain's full tier set, and why. The table-level list above is about
 * whole tables a role holder is kept out of; this is the same idea one level
 * down, for a table they are otherwise welcome in.
 *
 * Entries are the exact `<table>.<column> is missing <tier>` strings the sweep
 * produces, so the list is self-policing: widen one of these read lists again
 * and the entry stops being produced and the assertion fails.
 *
 * https://github.com/OneUptime/oneuptime/issues/3360 - Monitor's three secret
 * keys are bearer credentials, not monitor data. Reading one is gated on being
 * able to ROTATE it, which is what separates MonitorMember (may edit a monitor,
 * so may see and reset its key) from MonitorViewer (read-only, so may not).
 * Viewer used to be on these lists, which made "read-only" mean "can read a
 * live credential for every agent in the project" -- the same reasoning that
 * keeps MonitorSecret out of the table list above.
 *
 * incomingEmailCustomLocalPart is not a key, but while it is set it IS the
 * monitor's inbound email address (it replaces the key-derived one), so it is
 * gated exactly like incomingEmailSecretKey.
 */
const COLUMNS_NOT_READABLE_BY_THEIR_DOMAIN_ROLES: Array<string> = [
  "Monitor.incomingEmailCustomLocalPart is missing MonitorViewer",
  "Monitor.incomingEmailSecretKey is missing MonitorViewer",
  "Monitor.incomingRequestSecretKey is missing MonitorViewer",
  "Monitor.serverMonitorSecretKey is missing MonitorViewer",
  // The webhook's address: whoever has it can post there as OneUptime does.
  "StatusPageSubscriber.subscriberWebhook is missing StatusPageViewer",
];

type ModelNameFunction = (modelType: ModelType) => string;

const modelName: ModelNameFunction = (modelType: ModelType): string => {
  return new modelType().tableName || modelType.name;
};

type DomainOfFunction = (name: string) => string | null;

const domainOf: DomainOfFunction = (name: string): string | null => {
  if (DOMAIN_BY_MODEL[name]) {
    return DOMAIN_BY_MODEL[name] as string;
  }

  for (const [prefix, family] of DOMAIN_PREFIXES) {
    if (name.startsWith(prefix)) {
      return family;
    }
  }

  return null;
};

type TiersOfFunction = (family: string) => Array<Permission>;

const tiersOf: TiersOfFunction = (family: string): Array<Permission> => {
  return [
    `${family}Admin` as Permission,
    `${family}Member` as Permission,
    `${family}Viewer` as Permission,
  ];
};

describe("Domain role tier coverage", () => {
  /*
   * Guards the table above: every family it names has to be a real set of role
   * permissions. A typo would silently make the whole sweep vacuous for that
   * family, and the sweep would keep passing while covering nothing.
   */
  test("every family named here really has three role tiers", () => {
    const rolePermissions: Set<string> = new Set(
      PermissionHelper.getRolePermissionProps().map(
        (props: PermissionProps) => {
          return props.permission.toString();
        },
      ),
    );

    const unknown: Array<string> = [];

    const families: Array<string> = [
      ...DOMAIN_PREFIXES.map(([, family]: [string, string]) => {
        return family;
      }),
      ...Object.values(DOMAIN_BY_MODEL),
    ];

    for (const family of families) {
      for (const tier of tiersOf(family)) {
        if (!rolePermissions.has(tier.toString())) {
          unknown.push(tier.toString());
        }
      }
    }

    expect(unknown.sort()).toEqual([]);
  });

  test("a model in a domain is readable by that domain's roles", () => {
    const missing: Array<string> = [];
    let checked: number = 0;

    for (const modelType of MODEL_TYPES) {
      const name: string = modelName(modelType);
      const family: string | null = domainOf(name);

      if (!family) {
        continue;
      }

      checked++;

      const read: Array<Permission> =
        new modelType().readRecordPermissions || [];

      const absent: Array<Permission> = tiersOf(family).filter(
        (tier: Permission) => {
          return !read.includes(tier);
        },
      );

      if (absent.length > 0) {
        missing.push(name);
      }
    }

    expect(missing.sort()).toEqual(
      NOT_READABLE_BY_THEIR_DOMAIN_ROLES.slice().sort(),
    );

    /*
     * A sweep that stops matching anything passes just as quietly as one that
     * finds nothing wrong. Renaming a model family, or reordering
     * DOMAIN_PREFIXES so a longer prefix hides behind a shorter one, would do
     * exactly that.
     */
    expect(checked).toBeGreaterThan(100);
  });

  /*
   * The exemptions have to stay honest. If somebody gives one of these tables
   * its domain's roles, the entry must go with it - otherwise it sits there
   * excusing a model that no longer needs excusing, and the next real omission
   * hides behind a list nobody trusts any more.
   */
  test("no exemption is stale", () => {
    const modelsByName: Map<string, ModelType> = new Map(
      MODEL_TYPES.map((modelType: ModelType): [string, ModelType] => {
        return [modelName(modelType), modelType];
      }),
    );

    const stale: Array<string> = [];

    for (const name of NOT_READABLE_BY_THEIR_DOMAIN_ROLES) {
      const modelType: ModelType | undefined = modelsByName.get(name);

      if (!modelType) {
        stale.push(`${name} (no such model)`);
        continue;
      }

      const family: string | null = domainOf(name);

      if (!family) {
        stale.push(`${name} (no longer resolves to a domain)`);
        continue;
      }

      const read: Array<Permission> =
        new modelType().readRecordPermissions || [];

      if (
        tiersOf(family).every((tier: Permission) => {
          return read.includes(tier);
        })
      ) {
        stale.push(`${name} (now readable by ${family} roles)`);
      }
    }

    expect(stale.sort()).toEqual([]);
  });

  /*
   * Same reason as the shared-resource sweep: the table gate is the first of
   * two. A column that an ordinary project member can read but the domain's own
   * roles cannot turns a working list request into a permission error on
   * whichever field the page selects.
   */
  test("columns follow their table into the domain's roles", () => {
    const missing: Array<string> = [];
    let checked: number = 0;

    for (const modelType of MODEL_TYPES) {
      const name: string = modelName(modelType);
      const family: string | null = domainOf(name);

      if (!family) {
        continue;
      }

      const model: BaseModel = new modelType();
      const tiers: Array<Permission> = tiersOf(family);

      const tableIsInDomain: boolean = tiers.every((tier: Permission) => {
        return (model.readRecordPermissions || []).includes(tier);
      });

      if (!tableIsInDomain) {
        continue;
      }

      for (const column of model.getTableColumns().columns) {
        const accessControl: ColumnAccessControl | null =
          model.getColumnAccessControlFor(column);

        if (!accessControl?.read?.includes(Permission.ProjectMember)) {
          continue;
        }

        checked++;

        for (const tier of tiers) {
          if (!accessControl.read.includes(tier)) {
            missing.push(`${name}.${column} is missing ${tier}`);
          }
        }
      }
    }

    expect(missing.sort()).toEqual(
      COLUMNS_NOT_READABLE_BY_THEIR_DOMAIN_ROLES.slice().sort(),
    );
    expect(checked).toBeGreaterThan(500);
  });
});
