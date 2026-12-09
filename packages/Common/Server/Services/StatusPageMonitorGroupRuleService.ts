import ProjectReferencesService from "./ProjectReferencesService";
import StatusPageMonitorGroupRuleEngineService from "./StatusPageMonitorGroupRuleEngineService";
import StatusPageGroupService from "./StatusPageGroupService";
import StatusPageResourceService from "./StatusPageResourceService";
import StatusPageService from "./StatusPageService";
import Model from "../../Models/DatabaseModels/StatusPageMonitorGroupRule";
import StatusPageGroup from "../../Models/DatabaseModels/StatusPageGroup";
import StatusPageResource from "../../Models/DatabaseModels/StatusPageResource";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import ObjectID from "../../Types/ObjectID";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ProjectScopedReferenceValidator from "../Utils/Database/ProjectScopedReferenceValidator";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import MonitorRulePatternValidator from "../Utils/Rules/MonitorRulePatternValidator";
import logger, { LogAttributes } from "../Utils/Logger";
import {
  getRuleCriteriaValidationError,
  isValidRuleCriteria,
} from "../../Utils/Rules/RuleCriteriaMatcher";

/*
 * The two names of a rule's page and of its group, ID column first. A write
 * may name each under either, and the two must agree
 * (RelationIdUtil.readConsistent), so the page and the group checked are the
 * ones stored.
 */
const STATUS_PAGE_KEYS: Array<string> = ["statusPageId", "statusPage"];
const STATUS_PAGE_GROUP_KEYS: Array<string> = [
  "statusPageGroupId",
  "statusPageGroup",
];

/*
 * A status page monitor group rule (#13167): the monitor rule's twin for
 * monitor groups. Its writes are checked, and its saves and deletes sync
 * the page, exactly as StatusPageMonitorRuleService does for monitor rules;
 * StatusPageMonitorGroupRuleEngineService does the syncing.
 */
export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * The page and its group are checked by assertReferencesAreInScope, which
   * also holds the group to the page. The generic check covers the rest.
   */
  protected override getRelationsCheckedByService(): Array<string> {
    return ["statusPage", "statusPageGroup"];
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    // The project's own records only, before anything here reads one.
    await super.onBeforeCreate(createBy);

    const createData: Record<string, unknown> =
      createBy.data as unknown as Record<string, unknown>;

    const statusPageId: ObjectID | null = RelationIdUtil.readConsistent(
      createData,
      STATUS_PAGE_KEYS,
      "Status Page",
    );

    const statusPageGroupId: ObjectID | null = RelationIdUtil.readConsistent(
      createData,
      STATUS_PAGE_GROUP_KEYS,
      "Status Page Group",
    );

    if (!statusPageId) {
      throw new BadDataException(
        "Status Page ID is required to create a status page monitor group rule.",
      );
    }

    Service.assertHasMatchCriteria({
      monitorGroupLabelCount: (createBy.data.monitorGroupLabels || []).length,
      monitorGroupNamePattern: createBy.data.monitorGroupNamePattern,
      criteria: createBy.data.criteria,
    });

    MonitorRulePatternValidator.validateMonitorGroupName(
      createBy.data.monitorGroupNamePattern,
    );

    await this.assertReferencesAreInScope({
      projectId: createBy.props.tenantId || createBy.data.projectId,
      statusPageId: statusPageId,
      statusPageGroupId: statusPageGroupId || undefined,
    });

    return {
      createBy: createBy,
      carryForward: null,
    };
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    _onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    // Backfill: the monitor groups that already match go on the page now.
    if (createdItem.id) {
      await this.syncQuietly(createdItem.id);
    }

    return createdItem;
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    // The project's own records only, before anything here reads one.
    await super.onBeforeUpdate(updateBy);

    MonitorRulePatternValidator.validateMonitorGroupName(
      updateBy.data.monitorGroupNamePattern as string | undefined,
    );

    // An edit may not empty a rule out: checked on the rule as it will be.
    await this.assertUpdateKeepsMatchCriteria(updateBy);

    /*
     * Re-pointing a rule at a different group is an ordinary edit, checked as
     * a create is. statusPageId is create-only, so only the group can move.
     */
    const nextGroupId: ObjectID | null = RelationIdUtil.readConsistent(
      updateBy.data as unknown as Record<string, unknown>,
      STATUS_PAGE_GROUP_KEYS,
      "Status Page Group",
    );

    if (nextGroupId) {
      for (const rule of await this.findRulesForQuery(updateBy)) {
        await this.assertReferencesAreInScope({
          projectId: Service.getProjectToCheckRowIn(
            updateBy.props,
            rule.projectId,
          ),
          statusPageId: rule.statusPageId,
          statusPageGroupId: nextGroupId,
        });
      }
    }

    return { updateBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    /*
     * Every editable field changes what the rule matches or how its rows are
     * shown, so any edit re-runs the rule. The sync is idempotent.
     */
    for (const id of updatedItemIds) {
      await this.syncQuietly(id);
    }

    return onUpdate;
  }

  /**
   * Deleting a rule undoes it: the rows it added go, and the monitor groups
   * it was showing are offered to the rules that stay - as disabling it
   * would. Here, after the delete, because only `itemIdsBeforeDelete` is
   * the permission-checked set (see StatusPageMonitorRuleService).
   */
  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    const monitorGroupIdsByRuleId: Record<string, Array<string>> = (
      onDelete.carryForward as {
        monitorGroupIdsByRuleId?: Record<string, Array<string>>;
      } | null
    )?.monitorGroupIdsByRuleId || {};

    for (const statusPageMonitorGroupRuleId of itemIdsBeforeDelete) {
      try {
        await StatusPageMonitorGroupRuleEngineService.removeResourcesAddedByRule(
          {
            statusPageMonitorGroupRuleId: statusPageMonitorGroupRuleId,
          },
        );
      } catch (error) {
        logger.error(
          `Error removing resources added by status page monitor group rule ${statusPageMonitorGroupRuleId.toString()}: ${error}`,
          {
            statusPageMonitorGroupRuleId:
              statusPageMonitorGroupRuleId.toString(),
          } as LogAttributes,
        );
      }

      for (const monitorGroupId of monitorGroupIdsByRuleId[
        statusPageMonitorGroupRuleId.toString()
      ] || []) {
        try {
          await StatusPageMonitorGroupRuleEngineService.syncRulesForMonitorGroup(
            {
              monitorGroupId: new ObjectID(monitorGroupId),
              projectId: onDelete.deleteBy.props.tenantId as
                | ObjectID
                | undefined,
            },
          );
        } catch (error) {
          logger.error(
            `Error re-homing monitor group ${monitorGroupId} after status page monitor group rule ${statusPageMonitorGroupRuleId.toString()} was deleted: ${error}`,
            { monitorGroupId: monitorGroupId } as LogAttributes,
          );
        }
      }
    }

    return onDelete;
  }

  /**
   * Notes down which monitor groups each rule the delete removes is showing,
   * for onDeleteSuccess: the StatusPageResource -> StatusPageMonitorGroupRule
   * key is ON DELETE CASCADE, so after the delete nothing is left to read
   * them off. Read only, and held to the rules the delete removes.
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    const monitorGroupIdsByRuleId: Record<string, Array<string>> = {};

    // The rules the delete removes, and the delete held to them.
    const rules: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
      },
    );

    try {
      for (const rule of rules) {
        if (!rule.id) {
          continue;
        }

        const resources: Array<StatusPageResource> =
          await StatusPageResourceService.findBy({
            query: {
              statusPageMonitorGroupRuleId: rule.id,
            },
            select: {
              monitorGroupId: true,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            props: {
              isRoot: true,
            },
          });

        monitorGroupIdsByRuleId[rule.id.toString()] = resources
          .map((resource: StatusPageResource) => {
            return resource.monitorGroupId?.toString() || "";
          })
          .filter((monitorGroupId: string) => {
            return monitorGroupId !== "";
          });
      }
    } catch (error) {
      // Best effort: a sibling rule re-adopts them on its next run instead.
      logger.error(
        `Error collecting monitor groups shown by status page monitor group rules before delete: ${error}`,
      );
    }

    return { deleteBy, carryForward: { monitorGroupIdsByRuleId } };
  }

  /**
   * The page must be the project's own, and the group, when there is one,
   * the page's own: another project's page would show this project's
   * monitor groups to its visitors, and another page's group would hold rows
   * that render nowhere.
   */
  private async assertReferencesAreInScope(data: {
    projectId: ObjectID | undefined;
    statusPageId: ObjectID | string | undefined;
    statusPageGroupId: ObjectID | string | undefined;
  }): Promise<void> {
    await ProjectScopedReferenceValidator.validateReferencesBelongToProject({
      projectId: data.projectId,
      subject: "status page monitor group rule",
      references: [
        {
          modelName: "Status Page",
          id: data.statusPageId,
          service: StatusPageService,
        },
        {
          modelName: "Status Page Group",
          id: data.statusPageGroupId,
          service: StatusPageGroupService,
        },
      ],
    });

    if (!data.statusPageGroupId || !data.statusPageId) {
      return;
    }

    const group: StatusPageGroup | null =
      await StatusPageGroupService.findOneById({
        id: new ObjectID(data.statusPageGroupId.toString()),
        select: {
          _id: true,
          statusPageId: true,
        },
        props: {
          isRoot: true,
        },
      });

    // A group id that matches no row is left to the foreign key to report.
    if (!group) {
      return;
    }

    if (group.statusPageId?.toString() !== data.statusPageId.toString()) {
      throw new BadDataException(
        "The group this rule adds monitor groups to belongs to a different status page. Pick a group on the status page the rule is for.",
      );
    }
  }

  /**
   * A rule with no condition would claim every monitor group in the project:
   * an empty form is far more likely unfinished, and the cost of guessing
   * wrong is a private monitor group on a public page.
   */
  public static assertHasMatchCriteria(data: {
    monitorGroupLabelCount: number;
    monitorGroupNamePattern?: string | undefined;
    criteria?: Model["criteria"];
  }): void {
    if (data.criteria !== undefined && data.criteria !== null) {
      const validationError: string | null = getRuleCriteriaValidationError(
        data.criteria,
      );

      if (validationError) {
        throw new BadDataException(validationError);
      }

      if (
        isValidRuleCriteria(data.criteria) &&
        data.criteria.filters.length > 0
      ) {
        return;
      }

      throw new BadDataException(
        "A status page monitor group rule needs at least one match condition.",
      );
    }

    if (data.monitorGroupLabelCount === 0 && !data.monitorGroupNamePattern) {
      throw new BadDataException(
        "A status page monitor group rule needs at least one match criterion: monitor group labels or a monitor group name pattern. Use .* as the name pattern to match every monitor group.",
      );
    }
  }

  /**
   * The rules an update touches, read for validation, with the update held
   * to them (findRowsAndHoldUpdateToThem).
   */
  private async findRulesForQuery(
    updateBy: UpdateBy<Model>,
  ): Promise<Array<Model>> {
    return await this.findRowsAndHoldUpdateToThem(updateBy, {
      _id: true,
      projectId: true,
      statusPageId: true,
      monitorGroupLabels: {
        _id: true,
      },
      monitorGroupNamePattern: true,
      criteria: true,
    });
  }

  // The create-time criteria check, on each rule as the edit leaves it.
  private async assertUpdateKeepsMatchCriteria(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    const touchesCriteria: boolean =
      updateBy.data.monitorGroupLabels !== undefined ||
      updateBy.data.monitorGroupNamePattern !== undefined ||
      updateBy.data.criteria !== undefined;

    if (!touchesCriteria) {
      return;
    }

    const rules: Array<Model> = await this.findRulesForQuery(updateBy);

    const nextLabels: Array<unknown> | undefined = updateBy.data
      .monitorGroupLabels as Array<unknown> | undefined;

    for (const rule of rules) {
      Service.assertHasMatchCriteria({
        monitorGroupLabelCount: (nextLabels === undefined
          ? rule.monitorGroupLabels || []
          : nextLabels
        ).length,
        monitorGroupNamePattern:
          updateBy.data.monitorGroupNamePattern === undefined
            ? rule.monitorGroupNamePattern
            : (updateBy.data.monitorGroupNamePattern as string | undefined),
        criteria:
          updateBy.data.criteria === undefined
            ? rule.criteria
            : (updateBy.data.criteria as Model["criteria"]),
      });
    }
  }

  /**
   * A rule's save must not fail because its sync did: the rule is saved, and
   * the next monitor group change, edit or Run now syncs it again.
   */
  private async syncQuietly(
    statusPageMonitorGroupRuleId: ObjectID,
  ): Promise<void> {
    try {
      await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
        statusPageMonitorGroupRuleId: statusPageMonitorGroupRuleId,
      });
    } catch (error) {
      logger.error(
        `Error syncing status page monitor group rule ${statusPageMonitorGroupRuleId.toString()}: ${error}`,
        {
          statusPageMonitorGroupRuleId: statusPageMonitorGroupRuleId.toString(),
        } as LogAttributes,
      );
    }
  }
}

export default new Service();
