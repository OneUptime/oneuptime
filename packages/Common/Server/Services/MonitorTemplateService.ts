import ProjectReferencesService from "./ProjectReferencesService";
import MonitorService from "./MonitorService";
import MonitorStatusService from "./MonitorStatusService";
import NetworkAlertPolicyEngineService from "./NetworkAlertPolicyEngineService";
import NetworkAlertPolicyService from "./NetworkAlertPolicyService";
import NetworkDeviceAutoImportRuleService from "./NetworkDeviceAutoImportRuleService";
import NetworkAlertPolicy from "../../Models/DatabaseModels/NetworkAlertPolicy";
import NetworkDeviceAutoImportRule from "../../Models/DatabaseModels/NetworkDeviceAutoImportRule";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import MonitorStepsProjectValidator from "../Utils/Monitor/MonitorStepsProjectValidator";
import MonitoringIntervalValidator from "../Utils/Monitor/MonitoringIntervalValidator";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../Types/Exception/BadDataException";
import Includes from "../../Types/BaseDatabase/Includes";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import { JSONObject } from "../../Types/JSON";
import MonitorSteps from "../../Types/Monitor/MonitorSteps";
import MonitorTemplateSyncFieldUtil from "../../Types/Monitor/MonitorTemplateSyncField";
import MonitorType from "../../Types/Monitor/MonitorType";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import Model from "../../Models/DatabaseModels/MonitorTemplate";
import Monitor from "../../Models/DatabaseModels/Monitor";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import MonitorTemplateCustomFieldUtil from "../../Utils/Monitor/MonitorTemplateCustomFieldUtil";
import NetworkDeviceMonitorTemplateUtil from "../../Utils/Monitor/NetworkDeviceMonitorTemplateUtil";
import DeviceMonitorTemplateUtil, {
  isDeviceTargetMonitorType,
} from "../../Utils/Monitor/DeviceMonitorTemplateUtil";
import MonitorTemplateSyncUtil from "../../Utils/Monitor/MonitorTemplateSyncUtil";
import {
  getFieldNotSyncableRefusal,
  getMonitorTypeMismatchRefusal,
  MONITOR_IN_ANOTHER_PROJECT_REFUSAL,
  MONITOR_NOT_FOUND_REFUSAL,
  MONITOR_NOT_LINKED_REFUSAL,
  SYNC_SETTINGS_WITHOUT_TYPE_REFUSAL,
  TEMPLATE_NOT_FOUND_REFUSAL,
  TEMPLATE_WITHOUT_PROJECT_REFUSAL,
  TEMPLATE_WITHOUT_TYPE_REFUSAL,
} from "../../Utils/Monitor/MonitorTemplateLinkRefusal";
import QueryHelper from "../Types/Database/QueryHelper";
import MonitorStepsIdentityUtil from "../../Utils/Monitor/MonitorStepsIdentityUtil";
import MetricQueryCloudAggregation from "../../Utils/Metrics/MetricQueryCloudAggregation";
import SyntheticMonitorStepsUtil from "../../Utils/Monitor/SyntheticMonitorStepsUtil";
import MonitorStepsValuesUtil from "../../Utils/Monitor/MonitorStepsValuesUtil";
import MonitorStepsActiveHoursDays from "../../Utils/Monitor/MonitorStepsActiveHoursDays";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import ModelPermission from "../Types/Database/Permissions/Index";
import Query from "../Types/Database/Query";
import MonitorTemplateChangeProvenance from "../../Utils/Monitor/MonitorTemplateChangeProvenance";
import MonitorCriteriaClear from "../../Utils/Monitor/MonitorCriteriaClear";
import {
  MONITOR_NO_LONGER_THE_POLICYS,
  MonitorTemplateChangeOutcome,
  MonitorTemplateLinkResult,
} from "../../Types/Monitor/MonitorTemplateChange";
import MonitorCriteriaReplaced, {
  CriteriaChangeResolved,
  CriteriaReplacedBecause,
} from "../Utils/Monitor/MonitorCriteriaReplaced";

export interface SyncLinkedMonitorsResult {
  totalLinkedMonitors: number;
  syncedMonitors: number;
  /*
   * The open incidents and alerts resolved because the template no longer
   * has the criteria that opened them (MonitorCriteriaReplaced, #11453):
   * said only when the sync resolved any, so a sync that resolved nothing
   * answers as it always did.
   */
  resolvedIncidentCount?: number | undefined;
  resolvedAlertCount?: number | undefined;
}

// What a sync of one monitor resolved, as a sync of them all says it.
export interface SyncToMonitorResult {
  resolvedIncidentCount?: number | undefined;
  resolvedAlertCount?: number | undefined;
}

// The counts a sync says, each only when it is not zero.
function getResolvedCounts(
  resolved: CriteriaChangeResolved,
): SyncToMonitorResult {
  return {
    ...(resolved.resolvedIncidentCount > 0
      ? { resolvedIncidentCount: resolved.resolvedIncidentCount }
      : {}),
    ...(resolved.resolvedAlertCount > 0
      ? { resolvedAlertCount: resolved.resolvedAlertCount }
      : {}),
  };
}

/**
 * Subset of Monitor fields that a template push can overwrite. Anything
 * outside this set (name, description, monitorType, etc.) is intentionally
 * never touched by sync — those are per-monitor concerns.
 */
export type SyncableTemplateField =
  | "monitorSteps"
  | "monitoringInterval"
  | "minimumProbeAgreement"
  | "labels"
  | "customFields";

const SYNCABLE_FIELDS: ReadonlyArray<SyncableTemplateField> = [
  "monitorSteps",
  "monitoringInterval",
  "minimumProbeAgreement",
  "labels",
  "customFields",
];

/*
 * What an UNSCOPED sync pushes — every syncable field except custom field
 * defaults.
 *
 * Custom fields are the one syncable thing whose per-monitor value is
 * ordinarily typed in by hand: a monitor's Configuration Item or Vendor is
 * about that device, not about the template. A caller that names no fields is
 * saying "push the template", not "and also rewrite every operator-entered
 * value in the fleet", so custom fields ship only when asked for by name —
 * which is what the dedicated button on the template's Custom Field Defaults
 * card does. The dashboard always scopes its syncs, so this only decides what
 * an API caller gets by default.
 */
const DEFAULT_SYNCABLE_FIELDS: ReadonlyArray<SyncableTemplateField> = [
  "monitorSteps",
  "monitoringInterval",
  "minimumProbeAgreement",
  "labels",
];

/*
 * How many times an alert policy's own move of one monitor is tried, read
 * and written at the version it read, before the last try writes it by its
 * id (linkMonitor). Another write of the monitor between a read and its
 * write - its status changed by a check - is what a try loses to.
 */
const POLICY_MOVE_ATTEMPTS: number = 5;

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  private validateSyncFields(
    steps: MonitorSteps | JSONObject | undefined,
    monitorType: MonitorType | undefined,
  ): void {
    if (!steps) {
      return;
    }

    for (const step of MonitorSteps.fromJSON(steps).data
      ?.monitorStepsInstanceArray || []) {
      const fields: Array<string> | undefined =
        MonitorTemplateSyncFieldUtil.parse(
          step.data?.doNotSyncFields,
          monitorType,
        );
      if (fields?.length && !monitorType) {
        throw new BadDataException(SYNC_SETTINGS_WITHOUT_TYPE_REFUSAL);
      }
    }
  }

  /*
   * A template's monitorSteps embeds the same reference ids a monitor's does,
   * and every one of them reaches a real monitor eventually — through "create
   * monitor from template" and through syncLinkedMonitors, which pushes the
   * blob onto every linked monitor. Validating it here is what makes the error
   * land on the template the bad id was typed into, rather than on a monitor
   * sync days later. Without this the template is the one place a dangling id
   * can still enter the system.
   */
  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    /*
     * A template's interval is copied onto every monitor it creates or syncs,
     * so an unvalidated value here becomes many broken monitors later.
     */
    if (createBy.data.monitoringInterval !== undefined) {
      (createBy.data as unknown as Record<string, unknown>)[
        "monitoringInterval"
      ] = MonitoringIntervalValidator.validateAndNormalize(
        createBy.data.monitoringInterval,
      );
    }

    this.validateSyncFields(
      createBy.data.monitorSteps,
      createBy.data.monitorType,
    );

    /*
     * A Synthetic template whose step has no browser or no screen size
     * would give every monitor made or synced from it a step that runs
     * nothing.
     */
    SyntheticMonitorStepsUtil.assertRunsSomewhere({
      monitorType: createBy.data.monitorType,
      monitorSteps: createBy.data.monitorSteps,
    });

    /*
     * Nor a value no check reads - a rolling time or a filter condition
     * that means none - which every monitor made or synced from it would
     * take (MonitorStepsValuesUtil).
     */
    MonitorStepsValuesUtil.assertValuesReadable({
      monitorType: createBy.data.monitorType,
      monitorSteps: createBy.data.monitorSteps,
    });

    await MonitorStepsProjectValidator.validateMonitorStepsBelongToProject({
      monitorSteps: createBy.data.monitorSteps,
      projectId: createBy.props.tenantId || createBy.data.projectId,
      props: createBy.props,
    });

    /*
     * Every monitor made or synced from a template takes its steps, ids and
     * all, so the template's ids are given here exactly as a monitor's are
     * (see MonitorService.onBeforeCreate).
     */
    if (createBy.data.monitorSteps) {
      createBy.data.monitorSteps = await this.assignWrittenMonitorStepIds({
        monitorSteps: createBy.data.monitorSteps as MonitorSteps | JSONObject,
        storedMonitorSteps: undefined,
        projectId: createBy.props.tenantId || createBy.data.projectId,
      });

      // A Metrics query written without an aggregation, as on a monitor.
      MetricQueryCloudAggregation.fillMissingAggregationsOfSteps(
        createBy.data.monitorSteps as MonitorSteps,
      );

      /*
       * Each criteria's active hours on the days they name (#11522), which
       * every monitor made or synced from the template takes.
       */
      MonitorStepsActiveHoursDays.holdToTheirDays({
        monitorSteps: createBy.data.monitorSteps as MonitorSteps,
      });
    }

    return { createBy, carryForward: null };
  }

  /*
   * See MonitorService.assignWrittenMonitorStepIds: a template's steps keep
   * their stored ids across a write that resends them without ids, so the
   * monitors synced from it keep matching it step for step.
   */
  private async assignWrittenMonitorStepIds(data: {
    monitorSteps: MonitorSteps | JSONObject;
    storedMonitorSteps: MonitorSteps | undefined;
    projectId: ObjectID | undefined;
  }): Promise<MonitorSteps> {
    const monitorSteps: MonitorSteps = MonitorSteps.fromJSON(data.monitorSteps);

    const defaultMonitorStatusId: ObjectID | null =
      !monitorSteps.data?.defaultMonitorStatusId &&
      !data.storedMonitorSteps?.data?.defaultMonitorStatusId &&
      data.projectId
        ? await MonitorStatusService.findDefaultOperationalStatusIdOrNull(
            data.projectId,
          )
        : null;

    return MonitorStepsIdentityUtil.assignIds({
      monitorSteps,
      storedMonitorSteps: data.storedMonitorSteps,
      defaultMonitorStatusId,
    });
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    /*
     * Ahead of the early return below: an update that touches only the
     * interval must still be validated, and key presence is the test for the
     * same reason it is in MonitorService.onBeforeUpdate.
     */
    if (Object.keys(updateBy.data || {}).includes("monitoringInterval")) {
      (updateBy.data as unknown as Record<string, unknown>)[
        "monitoringInterval"
      ] = MonitoringIntervalValidator.validateAndNormalize(
        updateBy.data.monitoringInterval as string | null | undefined,
      );
    }

    if (!updateBy.data.monitorSteps && !updateBy.data.monitorType) {
      return { updateBy, carryForward: null };
    }

    /*
     * Per matched template, so each is checked against its own project and its
     * own currently-stored ids — see MonitorService.onBeforeUpdate for why the
     * stored ids matter.
     */
    const templates: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        projectId: true,
        monitorSteps: true,
        monitorType: true,
      },
    );

    if (updateBy.data.monitorSteps) {
      const projectIds: Set<string> = new Set<string>(
        templates
          .map((template: Model) => {
            return template.projectId?.toString() || "";
          })
          .filter(Boolean),
      );

      (updateBy.data as unknown as Record<string, unknown>)["monitorSteps"] =
        await this.assignWrittenMonitorStepIds({
          monitorSteps: updateBy.data.monitorSteps as MonitorSteps | JSONObject,
          storedMonitorSteps:
            templates.length === 1 ? templates[0]!.monitorSteps : undefined,
          /*
           * The templates' own project. Templates of more than one project -
           * a write of OneUptime's or a master admin's - share none.
           */
          projectId:
            projectIds.size === 1
              ? new ObjectID(Array.from(projectIds)[0]!)
              : projectIds.size === 0
                ? updateBy.props.tenantId
                : undefined,
        });

      // A Metrics query written without an aggregation, as on a monitor.
      MetricQueryCloudAggregation.fillMissingAggregationsOfSteps(
        updateBy.data.monitorSteps as MonitorSteps,
      );
    }

    for (const template of templates) {
      this.validateSyncFields(
        updateBy.data.monitorSteps === undefined
          ? template.monitorSteps
          : (updateBy.data.monitorSteps as MonitorSteps | JSONObject),
        (updateBy.data.monitorType as MonitorType | undefined) ||
          template.monitorType,
      );
      // The steps and type this write leaves (see onBeforeCreate).
      SyntheticMonitorStepsUtil.assertRunsSomewhere({
        monitorType:
          (updateBy.data.monitorType as MonitorType | undefined) ||
          template.monitorType,
        monitorSteps:
          updateBy.data.monitorSteps === undefined
            ? template.monitorSteps
            : (updateBy.data.monitorSteps as MonitorSteps | JSONObject),
      });
      if (!updateBy.data.monitorSteps) {
        continue;
      }
      // The steps this write leaves, as on create.
      MonitorStepsValuesUtil.assertValuesReadable({
        monitorType:
          (updateBy.data.monitorType as MonitorType | undefined) ||
          template.monitorType,
        monitorSteps: updateBy.data.monitorSteps as MonitorSteps | JSONObject,
      });
      /*
       * Their active hours on the days they name (#11522), against the
       * windows the template holds.
       */
      MonitorStepsActiveHoursDays.holdToTheirDays({
        monitorSteps: updateBy.data.monitorSteps as MonitorSteps,
        heldBefore: [template.monitorSteps],
      });
      await MonitorStepsProjectValidator.validateMonitorStepsBelongToProject({
        monitorSteps: updateBy.data.monitorSteps as MonitorSteps | JSONObject,
        projectId: Service.getProjectToCheckRowIn(
          updateBy.props,
          template.projectId,
        ),
        alreadyStoredMonitorSteps: template.monitorSteps,
        props: updateBy.props,
      });
    }

    return { updateBy, carryForward: null };
  }

  /*
   * A template that something PROVISIONS FROM cannot be deleted.
   *
   * Both foreign keys pointing here are ON DELETE SET NULL, so without this
   * guard the delete succeeds and the damage is silent and deferred:
   *
   *   - A NETWORK ALERT POLICY loses its template and stops provisioning.
   *     Its existing monitors stay (they are the fleet's incident history)
   *     but nothing new is ever covered, and the settings table shows a
   *     policy that looks live and is not. The operator finds out when a
   *     switch they added last month turns out never to have been alerted
   *     on. There is no undo either: pointing the policy at a replacement
   *     template makes the engine tear the old fleet down and re-clone it.
   *   - An AUTO-IMPORT RULE loses its template and quietly imports devices
   *     with no monitor at all, which is the same failure one scan later.
   *
   * So the delete is refused, by name and by count, and the operator is
   * told which thing to detach first. This is the same contract
   * NetworkDeviceOidTemplateService.onBeforeDelete enforces for OID
   * templates, and it is the reason the policy's SET NULL branch is a
   * backstop rather than a path anything takes on purpose.
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    /*
     * The templates the delete removes - the ones the caller may delete, in
     * the delete's own window - and the delete held to them: a refusal names
     * only policies and rules of the caller's own templates.
     */
    const templatesToDelete: Array<Model> =
      await this.findRowsAndHoldDeleteToThem(deleteBy, {
        _id: true,
        templateName: true,
        projectId: true,
      });

    for (const template of templatesToDelete) {
      await this.assertNothingProvisionsFrom(template);
    }

    return { deleteBy, carryForward: null };
  }

  /*
   * Refuses, naming them, when a network alert policy or an auto import
   * rule provisions from the template: what a delete of it is refused for
   * (onBeforeDelete). A change that clears the template's criteria from its
   * monitors and then deletes it asks this first, so it never clears them
   * for a delete that would be refused (MonitorTemplateChangeRunner).
   */
  public async assertNothingProvisionsFrom(
    template: Pick<Model, "id" | "projectId" | "templateName">,
  ): Promise<void> {
    if (!template.id || !template.projectId) {
      return;
    }

    const templateName: string =
      template.templateName || "This monitor template";

    const policies: Array<NetworkAlertPolicy> =
      await NetworkAlertPolicyService.findBy({
        query: {
          projectId: template.projectId,
          monitorTemplateId: template.id,
        },
        select: {
          _id: true,
          name: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    if (policies.length > 0) {
      throw new BadDataException(
        `${templateName} is used by ${policies.length} network alert ${
          policies.length === 1 ? "policy" : "policies"
        } (${this.describeNames(
          policies.map((policy: NetworkAlertPolicy): string => {
            return policy.name || policy.id?.toString() || "unnamed";
          }),
        )}). Point ${
          policies.length === 1 ? "it" : "them"
        } at another template, or delete ${
          policies.length === 1 ? "it" : "them"
        }, before deleting this template.`,
      );
    }

    const rules: Array<NetworkDeviceAutoImportRule> =
      await NetworkDeviceAutoImportRuleService.findBy({
        query: {
          projectId: template.projectId,
          monitorTemplateId: template.id,
        },
        select: {
          _id: true,
          name: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    if (rules.length > 0) {
      throw new BadDataException(
        `${templateName} is used by ${rules.length} network device auto-import ${
          rules.length === 1 ? "rule" : "rules"
        } (${this.describeNames(
          rules.map((rule: NetworkDeviceAutoImportRule): string => {
            return rule.name || rule.id?.toString() || "unnamed";
          }),
        )}). Clear it from ${
          rules.length === 1 ? "that rule" : "those rules"
        } before deleting this template, or devices they import will have no monitor.`,
      );
    }
  }

  /*
   * "Warehouse switches", "Warehouse switches and Core routers",
   * "Warehouse switches, Core routers and 3 more" — enough for the operator
   * to recognise what they have to detach, without pasting a hundred names
   * into a toast.
   */
  private describeNames(names: Array<string>): string {
    const MAX_NAMED: number = 3;

    if (names.length <= MAX_NAMED) {
      if (names.length === 1) {
        return names[0] as string;
      }

      return `${names.slice(0, names.length - 1).join(", ")} and ${
        names[names.length - 1]
      }`;
    }

    return `${names.slice(0, MAX_NAMED).join(", ")} and ${
      names.length - MAX_NAMED
    } more`;
  }

  /**
   * Count monitors created from this template.
   * Caller must already have read access on the template via the API layer.
   */
  @CaptureSpan()
  public async countLinkedMonitors(data: {
    monitorTemplateId: ObjectID;
    projectId: ObjectID;
  }): Promise<number> {
    const count: PositiveNumber = await MonitorService.countBy({
      query: {
        monitorTemplateId: data.monitorTemplateId,
        projectId: data.projectId,
      },
      props: {
        isRoot: true,
      },
    });

    return count.toNumber();
  }

  /*
   * Whether any monitor linked to this target template - Ping, IP, Port,
   * NTP, Website, API or SSL Certificate - was made for a network device by
   * a discovery import or an auto import rule (issues #5145, #9546): those
   * check their device's address, or a URL on it, so a criteria sync must
   * write them one at a time to keep it. Always false for every other kind
   * of template, which no device's monitor is made from this way - and for
   * a Network Device template, whose sync is row by row already.
   */
  @CaptureSpan()
  public async hasMonitorsMadeForDevices(template: Model): Promise<boolean> {
    if (
      !isDeviceTargetMonitorType(template.monitorType) ||
      !template.id ||
      !template.projectId
    ) {
      return false;
    }

    const count: PositiveNumber = await MonitorService.countBy({
      query: {
        monitorTemplateId: template.id,
        projectId: template.projectId,
        autoProvisionedNetworkDeviceId: QueryHelper.notNull(),
      },
      props: {
        isRoot: true,
      },
    });

    return count.toNumber() > 0;
  }

  /**
   * Validate and narrow a list of field names to the syncable subset.
   * Anything not in the whitelist throws — we never silently drop a field the
   * caller asked for, that would mask UI bugs.
   */
  private validateSyncableFields(
    fields: Array<string> | undefined,
  ): Array<SyncableTemplateField> {
    if (!fields || fields.length === 0) {
      return [...DEFAULT_SYNCABLE_FIELDS];
    }

    const allowed: Set<string> = new Set(SYNCABLE_FIELDS);
    for (const field of fields) {
      if (!allowed.has(field)) {
        throw new BadDataException(getFieldNotSyncableRefusal(field));
      }
    }
    return fields as Array<SyncableTemplateField>;
  }

  /*
   * The part of the push that is identical for every linked monitor, so it can
   * ride a single bulk update.
   *
   * `customFields` is deliberately absent: a template's custom fields are
   * DEFAULTS overlaid on whatever the monitor already holds, which is a
   * different value per monitor and therefore cannot be one shared payload.
   * The two sync entry points below compute it per monitor instead — see
   * buildCustomFieldsUpdate.
   */
  private buildUpdateData(
    template: Model,
    fields: Array<SyncableTemplateField>,
  ): Partial<Monitor> {
    const updateData: Partial<Monitor> = {};

    for (const field of fields) {
      if (field === "customFields") {
        continue;
      }

      const value: unknown = (template as unknown as Record<string, unknown>)[
        field
      ];
      if (value === undefined) {
        continue;
      }
      (updateData as unknown as Record<string, unknown>)[field] = value;
    }

    return updateData;
  }

  /*
   * Does this push carry custom field defaults that are worth a write?
   *
   * A template whose bag is absent, empty, or holds nothing but blanks has no
   * defaults to give, and saying so here is what stops a custom-fields-only
   * sync from taking the per-monitor path (and reporting a fleet-wide write)
   * to push nothing at all.
   */
  private hasCustomFieldDefaultsToSync(
    template: Model,
    fields: Array<SyncableTemplateField>,
  ): boolean {
    return (
      fields.includes("customFields") &&
      MonitorTemplateCustomFieldUtil.hasDefaults(template.customFields)
    );
  }

  /*
   * One monitor's custom field bag after the template's defaults are laid over
   * it: the template wins every field it actually defaults, and every other
   * value the operator entered on that monitor survives untouched.
   */
  private buildCustomFieldsUpdate(data: {
    template: Model;
    monitor: Monitor;
  }): JSONObject {
    return MonitorTemplateCustomFieldUtil.applyDefaults({
      templateCustomFields: data.template.customFields,
      monitorCustomFields: data.monitor.customFields,
    });
  }

  /** Merge protected fields before applying the device ownership binding. */
  private buildMonitorStepsUpdate(
    template: Model,
    monitor: Monitor,
  ): MonitorSteps {
    let monitorSteps: MonitorSteps | undefined = template.monitorSteps;

    if (MonitorTemplateSyncUtil.hasExcludedFields(monitorSteps)) {
      if (!template.monitorType) {
        throw new BadDataException(TEMPLATE_WITHOUT_TYPE_REFUSAL);
      }
      monitorSteps = MonitorTemplateSyncUtil.buildSyncedMonitorSteps({
        templateMonitorSteps: monitorSteps,
        currentMonitorSteps: monitor.monitorSteps,
        monitorType: template.monitorType,
      });
    }

    if (template.monitorType === MonitorType.NetworkDevice) {
      monitorSteps = monitor.autoProvisionedNetworkDeviceId
        ? NetworkDeviceMonitorTemplateUtil.rebindMonitorSteps({
            monitorSteps,
            networkDeviceId: monitor.autoProvisionedNetworkDeviceId,
          })
        : NetworkDeviceMonitorTemplateUtil.buildSyncedMonitorSteps({
            templateMonitorSteps: monitorSteps,
            currentMonitorSteps: monitor.monitorSteps,
          });
    } else if (
      isDeviceTargetMonitorType(template.monitorType) &&
      monitor.autoProvisionedNetworkDeviceId
    ) {
      /*
       * A target monitor a discovery import made for a device checks that
       * device's address, not the template's (issue #5145) - or, for a
       * Website, API or SSL Certificate monitor, a URL on the device's
       * address (#9546): the sync brings the template's criteria and
       * settings, its URL's scheme, port and path included, and the monitor
       * keeps checking its own device.
       */
      monitorSteps = DeviceMonitorTemplateUtil.keepTargetAddress({
        templateMonitorSteps: monitorSteps,
        currentMonitorSteps: monitor.monitorSteps,
        monitorType: template.monitorType,
      });
    }

    if (!monitorSteps) {
      throw new BadDataException(
        "Monitor template steps are required to sync criteria.",
      );
    }

    return monitorSteps;
  }

  /**
   * Push the template's current configuration onto every monitor that was
   * created from it. Sync is intentionally explicit (button-triggered) so a
   * config tweak doesn't silently re-deploy across the whole fleet.
   *
   * Pass `fields` to scope the sync — e.g. `["monitorSteps"]` to push only the
   * criteria. If omitted, DEFAULT_SYNCABLE_FIELDS is pushed.
   */
  @CaptureSpan()
  public async syncLinkedMonitors(data: {
    monitorTemplateId: ObjectID;
    props: DatabaseCommonInteractionProps;
    fields?: Array<string>;
  }): Promise<SyncLinkedMonitorsResult> {
    const fields: Array<SyncableTemplateField> = this.validateSyncableFields(
      data.fields,
    );

    const template: Model | null = await this.findOneById({
      id: data.monitorTemplateId,
      select: {
        _id: true,
        projectId: true,
        monitorType: true,
        templateName: true,
        monitorSteps: true,
        monitoringInterval: true,
        minimumProbeAgreement: true,
        customFields: true,
        labels: {
          _id: true,
        },
      },
      props: data.props,
    });

    if (!template) {
      throw new BadDataException(TEMPLATE_NOT_FOUND_REFUSAL);
    }

    if (!template.projectId) {
      throw new BadDataException(TEMPLATE_WITHOUT_PROJECT_REFUSAL);
    }

    const totalLinkedMonitors: number = await this.countLinkedMonitors({
      monitorTemplateId: template.id!,
      projectId: template.projectId,
    });

    if (totalLinkedMonitors === 0) {
      return {
        totalLinkedMonitors: 0,
        syncedMonitors: 0,
      };
    }

    const updateData: Partial<Monitor> = this.buildUpdateData(template, fields);

    /*
     * Custom field defaults never ride in updateData — the value written
     * depends on what each monitor already holds — so they are their own
     * reason for this push to have work to do.
     */
    const syncCustomFields: boolean = this.hasCustomFieldDefaultsToSync(
      template,
      fields,
    );

    if (Object.keys(updateData).length === 0 && !syncCustomFields) {
      return {
        totalLinkedMonitors,
        syncedMonitors: 0,
      };
    }

    /*
     * A Network Device template contains a design-time device reference,
     * while each linked monitor has its own device. A bulk JSON assignment
     * would retarget the entire fleet to the template editor's device. Sync
     * those rows individually and rebind cloned template steps to each
     * monitor's current (or provenance-backed) device instead. Field exclusions
     * also require one merge per monitor so each keeps its own protected values.
     * So do the target monitors (Ping, IP, Port, NTP, Website, API, SSL
     * Certificate) a discovery import made for devices: each keeps checking
     * its own device's address (#5145, #9546). A template with none of those
     * keeps the bulk path.
     */
    const mergeMonitorSteps: boolean =
      fields.includes("monitorSteps") &&
      (template.monitorType === MonitorType.NetworkDevice ||
        MonitorTemplateSyncUtil.hasExcludedFields(template.monitorSteps) ||
        (updateData.monitorSteps !== undefined &&
          (await this.hasMonitorsMadeForDevices(template))));

    /*
     * Custom field defaults take the same row-at-a-time path for their own
     * reason: they are overlaid on the monitor's existing bag, so the payload
     * is read from the row being written and cannot be shared.
     */
    if (mergeMonitorSteps || syncCustomFields) {
      let syncedMonitors: number = 0;
      const linkedMonitorQuery: Query<Monitor> = {
        monitorTemplateId: template.id!,
        projectId: template.projectId,
      };

      /*
       * Resolve the caller's complete update-authorized set before the first
       * per-monitor write. Root-enumerating every linked row made a mixed
       * label scope order-dependent: accessible rows could update before a
       * later hidden row threw. This is the same permission-narrowed subset
       * the ordinary bulk update path applies atomically.
       *
       * The probe names `customFields` when this push writes them — the
       * per-monitor values are not known yet, and only the KEYS decide the
       * column check — so a caller who may not update that column is refused
       * up front rather than on an arbitrary row partway through the fleet.
       */
      const authorizedMonitorQuery: Query<Monitor> =
        await ModelPermission.checkUpdateQueryPermissions(
          Monitor,
          linkedMonitorQuery,
          {
            ...updateData,
            ...(syncCustomFields ? { customFields: {} } : {}),
          } as any,
          data.props,
        );
      const monitorsToSync: Array<Monitor> = [];

      for (let skip: number = 0; ; skip += LIMIT_MAX) {
        const monitors: Array<Monitor> = await MonitorService.findBy({
          query: authorizedMonitorQuery,
          select: {
            _id: true,
            monitorSteps: true,
            customFields: true,
            autoProvisionedNetworkDeviceId: true,
          },
          sort: { createdAt: SortOrder.Ascending, _id: SortOrder.Ascending },
          limit: LIMIT_MAX,
          skip: skip,
          props: { isRoot: true },
        });

        monitorsToSync.push(...monitors);

        if (monitors.length < LIMIT_MAX) {
          break;
        }
      }

      /* Validate and materialize every instance-specific rebind first. */
      const updates: Array<{
        monitor: Monitor;
        data: Partial<Monitor>;
      }> = monitorsToSync.map((monitor: Monitor) => {
        return {
          monitor,
          data: {
            ...updateData,
            ...(mergeMonitorSteps
              ? {
                  monitorSteps: this.buildMonitorStepsUpdate(template, monitor),
                }
              : {}),
            ...(syncCustomFields
              ? {
                  customFields: this.buildCustomFieldsUpdate({
                    template,
                    monitor,
                  }),
                }
              : {}),
          },
        };
      });

      /*
       * One change of criteria (MonitorCriteriaReplaced, #11453): a criteria
       * the template no longer has is taken off every monitor, and what it
       * opened and would have resolved on its own is resolved and counted.
       */
      const resolvedOfPerMonitorSync: CriteriaChangeResolved =
        await MonitorCriteriaReplaced.withinChange(
          {
            because: CriteriaReplacedBecause.SyncedFromTemplate,
            templateName: template.templateName || "",
          },
          async (): Promise<void> => {
            for (const update of updates) {
              syncedMonitors += await MonitorService.updateOneById({
                id: update.monitor.id!,
                data: update.data as any,
                props: data.props,
              });
            }
          },
        );

      await this.stampPolicyTemplateSync({
        monitorTemplateId: template.id!,
        projectId: template.projectId,
        totalLinkedMonitors,
        syncedMonitors,
      });

      return {
        totalLinkedMonitors,
        syncedMonitors,
        ...getResolvedCounts(resolvedOfPerMonitorSync),
      };
    }

    /*
     * A single updateBy is capped at its `limit`, so a template with more
     * linked monitors than LIMIT_MAX used to leave the remainder on the old
     * config and still return success. Offset paging cannot fix that here:
     * updateBy takes no sort, and rewriting a row moves its tuple, so a
     * second page at a higher skip can step over rows the first page moved.
     * Page the ids first instead, then update by id batch.
     *
     * `_id` rides along in the sort because skip/limit paging is only stable
     * over a total order: a fleet provisioned by one auto-import run shares a
     * createdAt, and without the tiebreaker a tie straddling a page boundary
     * returns one row twice and another never — which here would inflate
     * syncedMonitors by exactly the number of rows it dropped.
     */
    const linkedMonitorIds: Array<ObjectID> = [];

    for (let skip: number = 0; ; skip += LIMIT_MAX) {
      const monitors: Array<Monitor> = await MonitorService.findBy({
        query: {
          monitorTemplateId: template.id!,
          projectId: template.projectId,
        },
        select: { _id: true },
        sort: { createdAt: SortOrder.Ascending, _id: SortOrder.Ascending },
        limit: LIMIT_MAX,
        skip: skip,
        props: { isRoot: true },
      });

      for (const monitor of monitors) {
        linkedMonitorIds.push(monitor.id!);
      }

      if (monitors.length < LIMIT_MAX) {
        break;
      }
    }

    let syncedMonitors: number = 0;

    // One change of criteria, as on the per-monitor path above.
    const resolvedOfBulkSync: CriteriaChangeResolved =
      await MonitorCriteriaReplaced.withinChange(
        {
          because: CriteriaReplacedBecause.SyncedFromTemplate,
          templateName: template.templateName || "",
        },
        async (): Promise<void> => {
          for (
            let batchStart: number = 0;
            batchStart < linkedMonitorIds.length;
            batchStart += LIMIT_MAX
          ) {
            const batch: Array<ObjectID> = linkedMonitorIds.slice(
              batchStart,
              batchStart + LIMIT_MAX,
            );

            /*
             * Still scoped by template and project, so a stale id from the
             * paging read above cannot widen the write beyond this template's
             * fleet. props stays the caller's — updateBy narrows each batch
             * to what they may actually update.
             */
            syncedMonitors += await MonitorService.updateBy({
              query: {
                _id: new Includes(batch),
                monitorTemplateId: template.id!,
                projectId: template.projectId!,
              },
              data: updateData as any,
              limit: LIMIT_MAX,
              skip: 0,
              props: data.props,
            });
          }
        },
      );

    await this.stampPolicyTemplateSync({
      monitorTemplateId: template.id!,
      projectId: template.projectId,
      totalLinkedMonitors,
      syncedMonitors,
    });

    return {
      totalLinkedMonitors,
      syncedMonitors,
      ...getResolvedCounts(resolvedOfBulkSync),
    };
  }

  /*
   * "Template Synced" on the alert-policies table means one thing: every
   * monitor the policy owns is running the template's current
   * configuration. This push is what makes that true, so this is where the
   * column is stamped — not in the policy engine, which reconciles the
   * device SET and has no opinion about a criteria edit that left the set
   * unchanged.
   *
   * Only stamped when the push reached EVERY linked monitor. A caller whose
   * label scopes hide half the fleet has synced half the fleet, and a date
   * against that would read as "your criteria edit has landed" when it has
   * landed on some of the devices.
   */
  private async stampPolicyTemplateSync(data: {
    monitorTemplateId: ObjectID;
    projectId: ObjectID;
    totalLinkedMonitors: number;
    syncedMonitors: number;
  }): Promise<void> {
    if (
      data.syncedMonitors <= 0 ||
      data.syncedMonitors < data.totalLinkedMonitors
    ) {
      return;
    }

    await NetworkAlertPolicyEngineService.onMonitorTemplateSynced({
      monitorTemplateId: data.monitorTemplateId,
      projectId: data.projectId,
    });
  }

  /**
   * Sync the template's current configuration onto a single monitor that was
   * created from it. The monitor must be linked to this template — passing an
   * arbitrary monitor ID is rejected so the endpoint can't be tricked into
   * pushing config to an unrelated monitor.
   *
   * Pass `fields` to scope the sync; if omitted, every syncable field is
   * pushed.
   */
  @CaptureSpan()
  public async syncToMonitor(data: {
    monitorTemplateId: ObjectID;
    monitorId: ObjectID;
    props: DatabaseCommonInteractionProps;
    fields?: Array<string>;
  }): Promise<SyncToMonitorResult> {
    const fields: Array<SyncableTemplateField> = this.validateSyncableFields(
      data.fields,
    );

    const template: Model | null = await this.findOneById({
      id: data.monitorTemplateId,
      select: {
        _id: true,
        projectId: true,
        monitorType: true,
        templateName: true,
        monitorSteps: true,
        monitoringInterval: true,
        minimumProbeAgreement: true,
        customFields: true,
        labels: {
          _id: true,
        },
      },
      props: data.props,
    });

    if (!template) {
      throw new BadDataException(TEMPLATE_NOT_FOUND_REFUSAL);
    }

    if (!template.projectId) {
      throw new BadDataException(TEMPLATE_WITHOUT_PROJECT_REFUSAL);
    }

    const monitor: Monitor | null = await MonitorService.findOneById({
      id: data.monitorId,
      select: {
        _id: true,
        projectId: true,
        monitorTemplateId: true,
        monitorSteps: true,
        customFields: true,
        autoProvisionedNetworkDeviceId: true,
      },
      props: { isRoot: true },
    });

    if (!monitor) {
      throw new BadDataException(MONITOR_NOT_FOUND_REFUSAL);
    }

    if (
      !monitor.monitorTemplateId ||
      monitor.monitorTemplateId.toString() !== template.id!.toString()
    ) {
      throw new BadDataException(MONITOR_NOT_LINKED_REFUSAL);
    }

    if (
      !monitor.projectId ||
      monitor.projectId.toString() !== template.projectId.toString()
    ) {
      throw new BadDataException(MONITOR_IN_ANOTHER_PROJECT_REFUSAL);
    }

    const updateData: Partial<Monitor> = this.buildUpdateData(template, fields);

    if (updateData.monitorSteps !== undefined) {
      updateData.monitorSteps = this.buildMonitorStepsUpdate(template, monitor);
    }

    /*
     * Overlaid on this monitor's own bag, so a value the operator entered on
     * a field the template does not default survives the push.
     */
    if (this.hasCustomFieldDefaultsToSync(template, fields)) {
      updateData.customFields = this.buildCustomFieldsUpdate({
        template,
        monitor,
      });
    }

    if (Object.keys(updateData).length === 0) {
      return {};
    }

    // A change of criteria, as a sync of every linked monitor is (#11453).
    const resolved: CriteriaChangeResolved =
      await MonitorCriteriaReplaced.withinChange(
        {
          because: CriteriaReplacedBecause.SyncedFromTemplate,
          templateName: template.templateName || "",
        },
        async (): Promise<void> => {
          await MonitorService.updateOneById({
            id: data.monitorId,
            data: updateData as any,
            props: data.props,
          });
        },
      );

    return getResolvedCounts(resolved);
  }

  /*
   * The template a link or an unlink is about, read once as the person: its
   * project and type, and, for a link that brings its settings, the settings
   * (as a sync reads them), with its name for what a resolve says.
   */
  public async readTemplateToLinkOrUnlink(data: {
    monitorTemplateId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<Model> {
    const template: Model | null = await this.findOneById({
      id: data.monitorTemplateId,
      select: {
        _id: true,
        projectId: true,
        monitorType: true,
        templateName: true,
        monitorSteps: true,
        monitoringInterval: true,
        minimumProbeAgreement: true,
      },
      props: data.props,
    });

    if (!template) {
      throw new BadDataException(TEMPLATE_NOT_FOUND_REFUSAL);
    }
    if (!template.projectId) {
      throw new BadDataException(TEMPLATE_WITHOUT_PROJECT_REFUSAL);
    }
    if (!template.monitorType) {
      throw new BadDataException(TEMPLATE_WITHOUT_TYPE_REFUSAL);
    }

    return template;
  }

  /**
   * Link an existing monitor to this template. The monitor must be in the same
   * project AND have the same monitorType as the template — anything else is
   * rejected, so a user can't (e.g.) link an API monitor to a Server-monitor
   * template and then sync incompatible criteria onto it.
   *
   * A monitor linked to another template moves to this one, and so does one
   * an import, an auto import rule or an alert policy made for a network
   * device (issues #11260, #11266): it keeps the template it was created
   * from, so the rule that made it never makes it again
   * (MonitorTemplateChangeProvenance).
   *
   * `applyTemplateSettings` brings the template's criteria and step
   * settings (except the fields it protects, and each device monitor's own
   * device or address), its monitoring interval and its minimum probe
   * agreement onto the monitor in the same write, as Sync from Template
   * does; the monitor's name, description, labels, owners and custom field
   * values stay, and so does its history. The open incidents and alerts its
   * old criteria raised and would have resolved on their own are resolved
   * then: nothing else could (MonitorCriteriaReplaced). Left out, the
   * monitor keeps its settings until a sync, as before.
   *
   * `template` is the template already read (readTemplateToLinkOrUnlink), so
   * a change of many monitors reads it once.
   *
   * `whileOwnedByAlertPolicyId`: a network alert policy's own move of its
   * monitor (#11452, #11541). The monitor moves only while it is still the
   * policy's: one a person moved to another template or unlinked meanwhile
   * is theirs, and is refused with MONITOR_NO_LONGER_THE_POLICYS, left as
   * they chose. The move is written only while the monitor still holds the
   * version it was read at, so a person's move that lands between the read
   * and the write is never overwritten: the monitor is read again, and
   * found to be the person's. A monitor that other writes - its status,
   * its checks - keep changing under the move is moved by its id at the
   * last try, as any other link is.
   */
  @CaptureSpan()
  public async linkMonitor(data: {
    monitorTemplateId: ObjectID;
    monitorId: ObjectID;
    props: DatabaseCommonInteractionProps;
    applyTemplateSettings?: boolean | undefined;
    template?: Model | undefined;
    whileOwnedByAlertPolicyId?: ObjectID | undefined;
  }): Promise<MonitorTemplateLinkResult> {
    const template: Model =
      data.template ||
      (await this.readTemplateToLinkOrUnlink({
        monitorTemplateId: data.monitorTemplateId,
        props: data.props,
      }));

    for (let attempt: number = 1; ; attempt++) {
      const linked: MonitorTemplateLinkResult | null =
        await this.linkMonitorOnce({
          ...data,
          template: template,
          isHeldToVersion:
            Boolean(data.whileOwnedByAlertPolicyId) &&
            attempt < POLICY_MOVE_ATTEMPTS,
        });

      if (linked) {
        return linked;
      }
    }
  }

  /*
   * One try of linkMonitor: null when it was held to the version it read and
   * the monitor had moved on by its write, which then wrote nothing.
   */
  private async linkMonitorOnce(data: {
    monitorTemplateId: ObjectID;
    monitorId: ObjectID;
    props: DatabaseCommonInteractionProps;
    applyTemplateSettings?: boolean | undefined;
    template: Model;
    whileOwnedByAlertPolicyId?: ObjectID | undefined;
    isHeldToVersion: boolean;
  }): Promise<MonitorTemplateLinkResult | null> {
    const template: Model = data.template;

    const monitor: Monitor | null = await MonitorService.findOneById({
      id: data.monitorId,
      select: {
        _id: true,
        projectId: true,
        monitorType: true,
        name: true,
        monitorTemplateId: true,
        monitorSteps: true,
        autoProvisionedNetworkDeviceId: true,
        networkAlertPolicyId: true,
        version: true,
      },
      props: data.props,
    });

    if (!monitor) {
      throw new BadDataException(MONITOR_NOT_FOUND_REFUSAL);
    }
    if (
      !monitor.projectId ||
      monitor.projectId.toString() !== template.projectId!.toString()
    ) {
      throw new BadDataException(MONITOR_IN_ANOTHER_PROJECT_REFUSAL);
    }
    if (monitor.monitorType !== template.monitorType) {
      throw new BadDataException(
        getMonitorTypeMismatchRefusal({
          monitorType: monitor.monitorType || "",
          templateType: template.monitorType!,
        }),
      );
    }

    if (
      data.whileOwnedByAlertPolicyId &&
      !MonitorTemplateChangeProvenance.isSameTemplate(
        monitor.networkAlertPolicyId,
        data.whileOwnedByAlertPolicyId,
      )
    ) {
      throw new BadDataException(MONITOR_NO_LONGER_THE_POLICYS);
    }

    const isLinkedAlready: boolean =
      MonitorTemplateChangeProvenance.isSameTemplate(
        monitor.monitorTemplateId,
        template.id,
      );

    if (isLinkedAlready && !data.applyTemplateSettings) {
      return {
        outcome: MonitorTemplateChangeOutcome.Unchanged,
        resolvedIncidentCount: 0,
        resolvedAlertCount: 0,
      };
    }

    const updateData: Partial<Monitor> = {};

    if (!isLinkedAlready) {
      updateData.monitorTemplateId = template.id!;
    }

    if (data.applyTemplateSettings) {
      updateData.monitorSteps = this.buildMonitorStepsUpdate(template, monitor);

      if (template.monitoringInterval !== undefined) {
        updateData.monitoringInterval = template.monitoringInterval;
      }

      if (template.minimumProbeAgreement !== undefined) {
        updateData.minimumProbeAgreement = template.minimumProbeAgreement;
      }
    }

    /*
     * A change of criteria (MonitorCriteriaReplaced, #11453): the template's
     * criteria replace the monitor's, or are synced to it again when it is
     * linked to the template already, and what its old ones opened and
     * would have resolved on their own is resolved and counted.
     */
    const isHeldToVersion: boolean =
      data.isHeldToVersion && typeof monitor.version === "number";

    let written: number = 0;

    const resolved: CriteriaChangeResolved =
      await MonitorCriteriaReplaced.withinChange(
        {
          because: isLinkedAlready
            ? CriteriaReplacedBecause.SyncedFromTemplate
            : CriteriaReplacedBecause.LinkedToTemplate,
          templateName: template.templateName || "",
        },
        async (): Promise<void> => {
          written = isHeldToVersion
            ? await MonitorService.updateOneBy({
                query: {
                  _id: data.monitorId.toString(),
                  version: monitor.version,
                },
                data: updateData as any,
                props: data.props,
              })
            : await MonitorService.updateOneById({
                id: data.monitorId,
                data: updateData as any,
                props: data.props,
              });
        },
      );

    // Written meanwhile: nothing was written, so it is read again.
    if (isHeldToVersion && written === 0) {
      return null;
    }

    return {
      outcome: MonitorTemplateChangeOutcome.Changed,
      resolvedIncidentCount: resolved.resolvedIncidentCount,
      resolvedAlertCount: resolved.resolvedAlertCount,
    };
  }

  /**
   * Detach a monitor from this template. The monitor must currently be linked
   * to *this* template — passing a monitor linked elsewhere (or unlinked) is
   * rejected so a stale UI can't accidentally clear someone else's link.
   * Without a template (`monitorTemplateId` left out: Unlink from Template on
   * the Monitors list), the monitor is unlinked from whichever it is linked
   * to, and one linked to none is left as it is.
   *
   * Every monitor can be unlinked, one an import, an auto import rule or an
   * alert policy made for a network device too (issues #11260, #11266): it
   * keeps the template it was created from, so the rule that made it never
   * makes it again (MonitorTemplateChangeProvenance). Its history, labels,
   * owners and incidents stay either way. Two ways, as the person chooses:
   *
   *   - keep its settings (the default): it keeps the template's criteria
   *     and settings as its own, and keeps checking and alerting with them;
   *     it no longer gets the template's updates;
   *   - `clearTemplateSettings`: the template's criteria are removed from it
   *     (MonitorCriteriaClear), so it raises no incidents or alerts and sets
   *     no status until it is linked to a template again or given criteria
   *     of its own, and what those criteria opened and would have resolved
   *     on their own is resolved (MonitorCriteriaReplaced). It keeps
   *     checking: its device, address or URL, and the rest of its steps,
   *     stay.
   */
  @CaptureSpan()
  public async unlinkMonitor(data: {
    monitorTemplateId?: ObjectID | undefined;
    monitorId: ObjectID;
    props: DatabaseCommonInteractionProps;
    clearTemplateSettings?: boolean | undefined;
    // The template's name, read once by a change of many monitors.
    templateName?: string | undefined;
  }): Promise<MonitorTemplateLinkResult> {
    const monitor: Monitor | null = await MonitorService.findOneById({
      id: data.monitorId,
      select: {
        _id: true,
        projectId: true,
        name: true,
        monitorTemplateId: true,
        monitorSteps: true,
      },
      props: data.props,
    });

    if (!monitor) {
      throw new BadDataException(MONITOR_NOT_FOUND_REFUSAL);
    }

    if (data.monitorTemplateId) {
      if (
        !monitor.monitorTemplateId ||
        monitor.monitorTemplateId.toString() !==
          data.monitorTemplateId.toString()
      ) {
        throw new BadDataException(MONITOR_NOT_LINKED_REFUSAL);
      }
    } else if (!monitor.monitorTemplateId) {
      return {
        outcome: MonitorTemplateChangeOutcome.Unchanged,
        resolvedIncidentCount: 0,
        resolvedAlertCount: 0,
      };
    }

    const templateId: ObjectID = monitor.monitorTemplateId;

    const updateData: Partial<Monitor> = {
      monitorTemplateId: null as unknown as ObjectID,
    };

    const isClearing: boolean = Boolean(
      data.clearTemplateSettings &&
        monitor.monitorSteps &&
        MonitorCriteriaClear.hasCriteria(monitor.monitorSteps),
    );

    if (isClearing) {
      updateData.monitorSteps = MonitorCriteriaClear.clearCriteria(
        monitor.monitorSteps!,
      );
    }

    // What the resolves say: read before the write, which is what unlinks.
    const templateName: string = isClearing
      ? data.templateName ?? (await this.readTemplateName(templateId))
      : "";

    /*
     * A change of criteria when the template's are cleared
     * (MonitorCriteriaReplaced, #11453): what they opened and would have
     * resolved on their own is resolved and counted.
     */
    const resolved: CriteriaChangeResolved =
      await MonitorCriteriaReplaced.withinChange(
        {
          because: CriteriaReplacedBecause.ClearedOnUnlink,
          templateName: templateName,
        },
        async (): Promise<void> => {
          await MonitorService.updateOneById({
            id: data.monitorId,
            data: updateData as any,
            props: data.props,
          });
        },
      );

    return {
      outcome: MonitorTemplateChangeOutcome.Changed,
      resolvedIncidentCount: resolved.resolvedIncidentCount,
      resolvedAlertCount: resolved.resolvedAlertCount,
    };
  }

  // A template's name as OneUptime reads it, for a resolve's root cause.
  private async readTemplateName(monitorTemplateId: ObjectID): Promise<string> {
    const template: Model | null = await this.findOneById({
      id: monitorTemplateId,
      select: { _id: true, templateName: true },
      props: { isRoot: true },
    });

    return template?.templateName || "";
  }
}
export default new Service();
