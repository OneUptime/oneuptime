import ProjectReferencesService from "./ProjectReferencesService";
import Model from "../../Models/DatabaseModels/IncidentSla";
import IncidentSlaRule from "../../Models/DatabaseModels/IncidentSlaRule";
import Incident from "../../Models/DatabaseModels/Incident";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import IncidentSlaStatus from "../../Types/Incident/IncidentSlaStatus";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger, { LogAttributes } from "../Utils/Logger";
import { IsBillingEnabled } from "../EnvironmentConfig";
import IncidentSlaRuleService from "./IncidentSlaRuleService";
import IncidentService from "./IncidentService";
import QueryHelper from "../Types/Database/QueryHelper";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import { OnCreate, OnFind } from "../Types/Database/Hooks";
import FindBy from "../Types/Database/FindBy";
import CountBy from "../Types/Database/CountBy";
import PositiveNumber from "../../Types/PositiveNumber";
import { applyIncidentRelatedRecordPrivacyFilter } from "../Utils/Incident/IncidentPrivacyFilter";
import CreateBy from "../Types/Database/CreateBy";
import IncidentState from "../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../Models/DatabaseModels/IncidentStateTimeline";
import IncidentStateService from "./IncidentStateService";
import IncidentStateTimelineService from "./IncidentStateTimelineService";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import ServerSetColumns from "../Utils/Database/ServerSetColumns";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import IncidentSlaDue, {
  IncidentSlaDueStatement,
  IncidentSlaNoteKind,
} from "../Utils/Incident/IncidentSlaDue";
import IncidentSlaStartUtil, {
  IncidentSlaStart,
  IncidentSlaTimelineRow,
} from "../../Utils/Incident/IncidentSlaStart";

export class Service extends ProjectReferencesService<Model> {
  // countBy rewrites the query as onBeforeFind does: list and count run at once.
  public override supportsParallelListCount: boolean = true;

  public constructor() {
    super(Model);
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays("createdAt", 3 * 365); // 3 years
    }
  }

  /*
   * The SLA of a private incident are read only by those who see the
   * incident: its owners - the people named on it and the members of the
   * teams named on it - and the project's owners and admins
   * (applyIncidentRelatedRecordPrivacyFilter), as every other part of one is
   * (PrivateRecordParts.test). Changing or deleting them follows
   * the private record rule (PrivateRecordPermission).
   */
  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    findBy.query = applyIncidentRelatedRecordPrivacyFilter(
      findBy.query,
      findBy.props,
    );
    return { findBy, carryForward: null };
  }

  /*
   * AN SLA A PERSON ADDS TO AN INCIDENT names the incident and the rule:
   * Incidents > SLA > Add SLA rule, the API, Terraform. Everything else it
   * holds is OneUptime's to work out from those two (IncidentSlaStartUtil) -
   * when it started, its deadlines, whether the incident was already
   * responded to and resolved, and where it stands - and no create through
   * the API gives it (ColumnsOnlyOneUptimeWrites, #10053). The page used to
   * work it out in the browser and send it.
   *
   * Filled in only when the create leaves the start out: the SLA OneUptime
   * starts for the rule an incident matches (createSlaForIncident) comes
   * worked out already. An incident or a rule that is not the project's is
   * left for the create's checks to refuse.
   */
  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    // The incident and the rule are the project's first (ProjectReferencesService).
    await super.onBeforeCreate(createBy);
    const sla: Model = createBy.data;
    const record: Record<string, unknown> = sla as unknown as Record<
      string,
      unknown
    >;

    /*
     * The incident and the rule, under either of their names - an ID
     * column or the relation (`"incident": { "_id": ... }`) - which must
     * name the same record when both are sent (RelationIdUtil
     * .readConsistent, ReferenceNamesReadTogether).
     */
    const incidentId: ObjectID | null = RelationIdUtil.readConsistent(
      record,
      ["incidentId", "incident"],
      "incident",
    );
    const ruleId: ObjectID | null = RelationIdUtil.readConsistent(
      record,
      ["incidentSlaRuleId", "incidentSlaRule"],
      "SLA rule",
    );

    if (!sla.slaStartedAt && incidentId && ruleId) {
      const projectId: ObjectID | null | undefined =
        sla.projectId || createBy.props.tenantId;

      if (projectId) {
        await this.fillInFromRule({
          sla: sla,
          incidentId: incidentId,
          ruleId: ruleId,
          projectId: projectId,
        });
      }
    }

    return { createBy: createBy, carryForward: undefined };
  }

  /*
   * Fills in what an SLA starts with, from its incident and its rule, as
   * OneUptime's values (ServerSetColumns).
   */
  private async fillInFromRule(data: {
    sla: Model;
    incidentId: ObjectID;
    ruleId: ObjectID;
    projectId: ObjectID;
  }): Promise<void> {
    const incident: Incident | null = await IncidentService.findOneBy({
      query: { _id: data.incidentId, projectId: data.projectId },
      select: { _id: true, declaredAt: true, createdAt: true },
      props: { isRoot: true },
    });

    const rule: IncidentSlaRule | null = await IncidentSlaRuleService.findOneBy(
      {
        query: { _id: data.ruleId, projectId: data.projectId },
        select: {
          _id: true,
          responseTimeInMinutes: true,
          resolutionTimeInMinutes: true,
        },
        props: { isRoot: true },
      },
    );

    if (!incident || !rule) {
      return;
    }

    const timeline: Array<IncidentStateTimeline> =
      await IncidentStateTimelineService.findBy({
        query: { incidentId: incident.id!, projectId: data.projectId },
        select: {
          _id: true,
          startsAt: true,
          incidentStateId: true,
          incidentState: { _id: true, isCreatedState: true },
        },
        sort: { startsAt: SortOrder.Ascending },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: { isRoot: true },
      });

    const states: Array<IncidentState> = await IncidentStateService.findBy({
      query: { projectId: data.projectId },
      select: { _id: true, isResolvedState: true, order: true },
      sort: { order: SortOrder.Ascending },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: { isRoot: true },
    });

    const rows: Array<IncidentSlaTimelineRow> = timeline.map(
      (row: IncidentStateTimeline): IncidentSlaTimelineRow => {
        return {
          incidentStateId: row.incidentStateId,
          startsAt: row.startsAt,
          isCreatedState: Boolean(row.incidentState?.isCreatedState),
        };
      },
    );

    const start: IncidentSlaStart = IncidentSlaStartUtil.compute({
      declaredAt:
        incident.declaredAt ||
        incident.createdAt ||
        OneUptimeDate.getCurrentDate(),
      responseTimeInMinutes: rule.responseTimeInMinutes,
      resolutionTimeInMinutes: rule.resolutionTimeInMinutes,
      respondedAt: IncidentSlaStartUtil.getRespondedAt(rows),
      resolvedAt: IncidentSlaStartUtil.getResolvedAt({
        timeline: rows,
        states: states,
      }),
      now: OneUptimeDate.getCurrentDate(),
    });

    ServerSetColumns.set(data.sla, {
      slaStartedAt: start.slaStartedAt,
      status: start.status,
      responseDeadline: start.responseDeadline,
      resolutionDeadline: start.resolutionDeadline,
      respondedAt: start.respondedAt,
      resolvedAt: start.resolvedAt,
    });
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = applyIncidentRelatedRecordPrivacyFilter(
      countBy.query,
      countBy.props,
    );
    return super.countBy(countBy);
  }

  @CaptureSpan()
  public async createSlaForIncident(data: {
    incidentId: ObjectID;
    projectId: ObjectID;
    declaredAt: Date;
    incident?: Incident;
    /*
     * When the incident was already responded to as its SLA starts: an
     * incident declared already acknowledged (StartingStage) was responded
     * to the moment it was declared, so its response deadline is not
     * missed for it.
     */
    respondedAt?: Date | undefined;
  }): Promise<Model | null> {
    logger.debug(
      `Creating SLA record for incident ${data.incidentId} in project ${data.projectId}`,
      { projectId: data.projectId?.toString() } as LogAttributes,
    );

    // Find matching rule
    const matchingRuleArgs: {
      incidentId: ObjectID;
      projectId: ObjectID;
      incident?: Incident;
    } = {
      incidentId: data.incidentId,
      projectId: data.projectId,
    };

    if (data.incident) {
      matchingRuleArgs.incident = data.incident;
    }

    const matchingRule: IncidentSlaRule | null =
      await IncidentSlaRuleService.findMatchingRule(matchingRuleArgs);

    if (!matchingRule || !matchingRule.id) {
      logger.debug(
        `No matching SLA rule found for incident ${data.incidentId}`,
        { projectId: data.projectId?.toString() } as LogAttributes,
      );
      return null;
    }

    // Calculate deadlines
    const slaStartedAt: Date = data.declaredAt;
    let responseDeadline: Date | undefined = undefined;
    let resolutionDeadline: Date | undefined = undefined;

    if (matchingRule.responseTimeInMinutes) {
      responseDeadline = OneUptimeDate.addRemoveMinutes(
        slaStartedAt,
        matchingRule.responseTimeInMinutes,
      );
    }

    if (matchingRule.resolutionTimeInMinutes) {
      resolutionDeadline = OneUptimeDate.addRemoveMinutes(
        slaStartedAt,
        matchingRule.resolutionTimeInMinutes,
      );
    }

    // Create SLA record
    const sla: Model = new Model();
    sla.projectId = data.projectId;
    /*
     * The incident and the rule are OneUptime's to name here, so each is
     * written under its ID column alone (RelationIdUtil.stamp).
     */
    const record: Record<string, unknown> = sla as unknown as Record<
      string,
      unknown
    >;
    RelationIdUtil.stamp(record, ["incidentId", "incident"], data.incidentId);
    RelationIdUtil.stamp(
      record,
      ["incidentSlaRuleId", "incidentSlaRule"],
      matchingRule.id,
    );
    sla.slaStartedAt = slaStartedAt;
    sla.status = IncidentSlaStatus.OnTrack;

    if (responseDeadline) {
      sla.responseDeadline = responseDeadline;
    }

    if (resolutionDeadline) {
      sla.resolutionDeadline = resolutionDeadline;
    }

    if (data.respondedAt) {
      sla.respondedAt = data.respondedAt;
    }

    try {
      const createdSla: Model = await this.create({
        data: sla,
        props: {
          isRoot: true,
        },
      });

      logger.info(
        `Created SLA record ${createdSla.id} for incident ${data.incidentId} with rule ${matchingRule.name || matchingRule.id}`,
        { projectId: data.projectId?.toString() } as LogAttributes,
      );

      return createdSla;
    } catch (error) {
      logger.error(
        `Error creating SLA record for incident ${data.incidentId}: ${error}`,
        { projectId: data.projectId?.toString() } as LogAttributes,
      );
      return null;
    }
  }

  @CaptureSpan()
  public async markResponded(data: {
    incidentId: ObjectID;
    respondedAt: Date;
  }): Promise<void> {
    logger.debug(
      `Marking incident ${data.incidentId} as responded at ${data.respondedAt}`,
      { incidentId: data.incidentId?.toString() } as LogAttributes,
    );

    // Find all active SLA records for this incident
    const slaRecords: Array<Model> = await this.findBy({
      query: {
        incidentId: data.incidentId,
        resolvedAt: QueryHelper.isNull(),
      },
      select: {
        _id: true,
        respondedAt: true,
        status: true,
        responseDeadline: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    for (const sla of slaRecords) {
      // Only update if not already responded
      if (!sla.respondedAt && sla.id) {
        await this.updateOneById({
          id: sla.id,
          data: {
            respondedAt: data.respondedAt,
          },
          props: {
            isRoot: true,
          },
        });

        logger.info(
          `Marked SLA ${sla.id} as responded at ${data.respondedAt}`,
          { incidentId: data.incidentId?.toString() } as LogAttributes,
        );
      }
    }
  }

  @CaptureSpan()
  public async markResolved(data: {
    incidentId: ObjectID;
    resolvedAt: Date;
  }): Promise<void> {
    logger.debug(
      `Marking incident ${data.incidentId} as resolved at ${data.resolvedAt}`,
      { incidentId: data.incidentId?.toString() } as LogAttributes,
    );

    // Find all active SLA records for this incident
    const slaRecords: Array<Model> = await this.findBy({
      query: {
        incidentId: data.incidentId,
        resolvedAt: QueryHelper.isNull(),
      },
      select: {
        _id: true,
        status: true,
        resolutionDeadline: true,
        responseDeadline: true,
        respondedAt: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    for (const sla of slaRecords) {
      if (!sla.id) {
        continue;
      }

      // Determine final SLA status
      let finalStatus: IncidentSlaStatus = IncidentSlaStatus.Met;

      // Check if response deadline was breached
      if (sla.responseDeadline && !sla.respondedAt) {
        // Never responded, check if response deadline passed
        if (OneUptimeDate.isAfter(data.resolvedAt, sla.responseDeadline)) {
          finalStatus = IncidentSlaStatus.ResponseBreached;
        }
      } else if (
        sla.responseDeadline &&
        sla.respondedAt &&
        OneUptimeDate.isAfter(sla.respondedAt, sla.responseDeadline)
      ) {
        // Responded after deadline
        finalStatus = IncidentSlaStatus.ResponseBreached;
      }

      // Check if resolution deadline was breached (takes precedence)
      if (
        sla.resolutionDeadline &&
        OneUptimeDate.isAfter(data.resolvedAt, sla.resolutionDeadline)
      ) {
        finalStatus = IncidentSlaStatus.ResolutionBreached;
      }

      await this.updateOneById({
        id: sla.id,
        data: {
          resolvedAt: data.resolvedAt,
          status: finalStatus,
        },
        props: {
          isRoot: true,
        },
      });

      logger.info(
        `Marked SLA ${sla.id} as resolved with status ${finalStatus}`,
        { incidentId: data.incidentId?.toString() } as LogAttributes,
      );
    }
  }

  @CaptureSpan()
  public async recalculateDeadlines(data: {
    incidentId: ObjectID;
  }): Promise<void> {
    logger.debug(`Recalculating deadlines for incident ${data.incidentId}`, {
      incidentId: data.incidentId?.toString(),
    } as LogAttributes);

    // Get the incident to find the new severity and project
    const incident: Incident | null = await IncidentService.findOneById({
      id: data.incidentId,
      select: {
        projectId: true,
        declaredAt: true,
        incidentSeverityId: true,
        title: true,
        description: true,
        monitors: {
          _id: true,
          labels: {
            _id: true,
          },
        },
        labels: {
          _id: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident || !incident.projectId) {
      logger.warn(`Incident ${data.incidentId} not found`, {
        projectId: incident?.projectId?.toString(),
      } as LogAttributes);
      return;
    }

    // Find all active SLA records for this incident
    const slaRecords: Array<Model> = await this.findBy({
      query: {
        incidentId: data.incidentId,
        resolvedAt: QueryHelper.isNull(),
      },
      select: {
        _id: true,
        slaStartedAt: true,
        incidentSlaRuleId: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    // Find new matching rule (may be different due to severity change)
    const newMatchingRule: IncidentSlaRule | null =
      await IncidentSlaRuleService.findMatchingRule({
        incidentId: data.incidentId,
        projectId: incident.projectId,
        incident: incident,
      });

    for (const sla of slaRecords) {
      if (!sla.id || !sla.slaStartedAt) {
        continue;
      }

      // Check if the matching rule has changed
      if (
        newMatchingRule &&
        newMatchingRule.id?.toString() !== sla.incidentSlaRuleId?.toString()
      ) {
        // Rule has changed, recalculate with new rule
        let responseDeadline: Date | undefined = undefined;
        let resolutionDeadline: Date | undefined = undefined;

        if (newMatchingRule.responseTimeInMinutes) {
          responseDeadline = OneUptimeDate.addRemoveMinutes(
            sla.slaStartedAt,
            newMatchingRule.responseTimeInMinutes,
          );
        }

        if (newMatchingRule.resolutionTimeInMinutes) {
          resolutionDeadline = OneUptimeDate.addRemoveMinutes(
            sla.slaStartedAt,
            newMatchingRule.resolutionTimeInMinutes,
          );
        }

        await this.updateOneById({
          id: sla.id,
          data: {
            incidentSlaRuleId: newMatchingRule.id,
            responseDeadline: responseDeadline || null,
            resolutionDeadline: resolutionDeadline || null,
          },
          props: {
            isRoot: true,
          },
        });

        logger.info(
          `Recalculated SLA ${sla.id} with new rule ${newMatchingRule.name || newMatchingRule.id}`,
          { projectId: incident.projectId?.toString() } as LogAttributes,
        );
      } else if (!newMatchingRule) {
        // No matching rule anymore, but keep the existing SLA record
        logger.debug(
          `No matching SLA rule found after severity change for incident ${data.incidentId}, keeping existing SLA`,
          { projectId: incident.projectId?.toString() } as LogAttributes,
        );
      }
    }
  }

  /*
   * THE OPEN SLAs WITH SOMETHING DUE, A PAGE AT A TIME (#12331).
   *
   * The SLA jobs read, every minute, a page of the ids of the open SLAs
   * with something due (findIdsDueForBreachCheck, findIdsDueForNoteReminder:
   * Postgres works them out, IncidentSlaDue), in _id order, each page after
   * the last id of the one before. Then they read the SLAs of a page
   * (getSlasNeedingBreachCheck, getIncidentsNeedingInternalNoteReminder,
   * getIncidentsNeedingPublicNoteReminder) and decide each one as they
   * always did. Nothing is read when nothing is due, and every SLA due is
   * reached, however many are open.
   */

  // A page of the ids of the open SLAs a breach check is due for, after `afterId`.
  @CaptureSpan()
  public async findIdsDueForBreachCheck(data: {
    now: Date;
    afterId: ObjectID | null;
    limit: number;
  }): Promise<Array<ObjectID>> {
    return await this.findIdsDue(IncidentSlaDue.getBreachCheckStatement(data));
  }

  // A page of the ids of the open SLAs a note reminder of `kind` is due for, after `afterId`.
  @CaptureSpan()
  public async findIdsDueForNoteReminder(data: {
    kind: IncidentSlaNoteKind;
    now: Date;
    afterId: ObjectID | null;
    limit: number;
  }): Promise<Array<ObjectID>> {
    return await this.findIdsDue(IncidentSlaDue.getNoteReminderStatement(data));
  }

  private async findIdsDue(
    statement: IncidentSlaDueStatement,
  ): Promise<Array<ObjectID>> {
    const rows: Array<{ _id?: unknown }> =
      (await this.getRepository().manager.query(
        statement.sql,
        statement.parameters,
      )) as Array<{ _id?: unknown }>;

    const ids: Array<ObjectID> = [];

    for (const row of rows) {
      if (row._id) {
        ids.push(new ObjectID(String(row._id)));
      }
    }

    return ids;
  }

  // The SLAs of a page that are still open, with what an internal note reminder reads: those it is due for at `now`.
  @CaptureSpan()
  public async getIncidentsNeedingInternalNoteReminder(data: {
    ids: Array<ObjectID>;
    now: Date;
  }): Promise<Array<Model>> {
    if (data.ids.length === 0) {
      return [];
    }

    const slaRecords: Array<Model> = await this.findBy({
      query: {
        _id: QueryHelper.anyOfIds(data.ids),
        resolvedAt: QueryHelper.isNull(),
      },
      select: {
        _id: true,
        incidentId: true,
        projectId: true,
        incidentSlaRuleId: true,
        incidentSlaRule: {
          internalNoteReminderIntervalInMinutes: true,
          internalNoteReminderTemplate: true,
        },
        slaStartedAt: true,
        responseDeadline: true,
        resolutionDeadline: true,
        status: true,
        lastInternalNoteReminderSentAt: true,
      },
      sort: {
        _id: SortOrder.Ascending,
      },
      limit: data.ids.length,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    // Filter to only those needing reminders
    return slaRecords.filter((sla: Model): boolean => {
      return IncidentSlaDue.isNoteReminderDue({
        intervalInMinutes:
          sla.incidentSlaRule?.internalNoteReminderIntervalInMinutes,
        lastSentAt: sla.lastInternalNoteReminderSentAt,
        slaStartedAt: sla.slaStartedAt,
        now: data.now,
      });
    });
  }

  // The SLAs of a page that are still open, with what a public note reminder reads: those it is due for at `now`.
  @CaptureSpan()
  public async getIncidentsNeedingPublicNoteReminder(data: {
    ids: Array<ObjectID>;
    now: Date;
  }): Promise<Array<Model>> {
    if (data.ids.length === 0) {
      return [];
    }

    const slaRecords: Array<Model> = await this.findBy({
      query: {
        _id: QueryHelper.anyOfIds(data.ids),
        resolvedAt: QueryHelper.isNull(),
      },
      select: {
        _id: true,
        incidentId: true,
        projectId: true,
        incidentSlaRuleId: true,
        incidentSlaRule: {
          publicNoteReminderIntervalInMinutes: true,
          publicNoteReminderTemplate: true,
        },
        slaStartedAt: true,
        responseDeadline: true,
        resolutionDeadline: true,
        status: true,
        lastPublicNoteReminderSentAt: true,
      },
      sort: {
        _id: SortOrder.Ascending,
      },
      limit: data.ids.length,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    // Filter to only those needing reminders
    return slaRecords.filter((sla: Model): boolean => {
      return IncidentSlaDue.isNoteReminderDue({
        intervalInMinutes:
          sla.incidentSlaRule?.publicNoteReminderIntervalInMinutes,
        lastSentAt: sla.lastPublicNoteReminderSentAt,
        slaStartedAt: sla.slaStartedAt,
        now: data.now,
      });
    });
  }

  // The SLAs of a page that are still open and On Track or At Risk, with what a breach check reads.
  @CaptureSpan()
  public async getSlasNeedingBreachCheck(data: {
    ids: Array<ObjectID>;
  }): Promise<Array<Model>> {
    if (data.ids.length === 0) {
      return [];
    }

    return await this.findBy({
      query: {
        _id: QueryHelper.anyOfIds(data.ids),
        resolvedAt: QueryHelper.isNull(),
        status: QueryHelper.any([
          IncidentSlaStatus.OnTrack,
          IncidentSlaStatus.AtRisk,
        ]),
      },
      select: {
        _id: true,
        incidentId: true,
        projectId: true,
        incidentSlaRuleId: true,
        incidentSlaRule: {
          atRiskThresholdInPercentage: true,
          name: true,
        },
        slaStartedAt: true,
        responseDeadline: true,
        resolutionDeadline: true,
        respondedAt: true,
        status: true,
        breachNotificationSentAt: true,
      },
      sort: {
        _id: SortOrder.Ascending,
      },
      limit: data.ids.length,
      skip: 0,
      props: {
        isRoot: true,
      },
    });
  }

  @CaptureSpan()
  public async getActiveSlasForIncident(data: {
    incidentId: ObjectID;
  }): Promise<Array<Model>> {
    return await this.findBy({
      query: {
        incidentId: data.incidentId,
        resolvedAt: QueryHelper.isNull(),
      },
      select: {
        _id: true,
        incidentId: true,
        projectId: true,
        incidentSlaRuleId: true,
        incidentSlaRule: {
          name: true,
          responseTimeInMinutes: true,
          resolutionTimeInMinutes: true,
          atRiskThresholdInPercentage: true,
        },
        slaStartedAt: true,
        responseDeadline: true,
        resolutionDeadline: true,
        respondedAt: true,
        resolvedAt: true,
        status: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });
  }
}

export default new Service();
