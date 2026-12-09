import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import UpdateBy from "../Types/Database/UpdateBy";
import Sort from "../../Types/BaseDatabase/Sort";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import { getLabelListSort } from "../../Utils/LabelOrder";
import { getNaturalSortKey } from "../../Utils/NaturalOrder";
import DatabaseService from "./DatabaseService";
import ArchivableValueGuard from "../Utils/Database/ArchivableValueGuard";
import NameTakenBy from "../Utils/Database/NameTakenBy";
import UniqueNameInProject from "../Utils/Database/UniqueNameInProject";
import {
  ARCHIVABLE_VALUES,
  ArchivableValueType,
  isArchivedValue,
} from "../../Utils/ArchivableValues";
import {
  LABEL_NAME_TAKEN_REFUSAL,
  LABELS_RENAMED_TOGETHER_REFUSAL,
  getLabelNameTakenRefusal,
} from "../../Types/Database/UniqueName";
import ServiceLevelObjectiveMonitorRuleEngineService from "./ServiceLevelObjectiveMonitorRuleEngineService";
import ServiceLevelObjectiveMonitorRuleService from "./ServiceLevelObjectiveMonitorRuleService";
import StatusPageMonitorRuleEngineService from "./StatusPageMonitorRuleEngineService";
import StatusPageMonitorRuleService from "./StatusPageMonitorRuleService";
import StatusPageMonitorRule from "../../Models/DatabaseModels/StatusPageMonitorRule";
import StatusPageMonitorGroupRuleEngineService from "./StatusPageMonitorGroupRuleEngineService";
import StatusPageMonitorGroupRuleService from "./StatusPageMonitorGroupRuleService";
import StatusPageMonitorGroupRule from "../../Models/DatabaseModels/StatusPageMonitorGroupRule";
import BadDataException from "../../Types/Exception/BadDataException";
import NameTakenException from "../../Types/Exception/NameTakenException";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import ObjectID from "../../Types/ObjectID";
import { pickColorForName } from "../../Utils/DistinctColor";
import GlobalCache, { CacheStringEntry } from "../Infrastructure/GlobalCache";
import Model from "../../Models/DatabaseModels/Label";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger from "../Utils/Logger";
import PermissionRowsOfDeletedLabels from "../Utils/Permission/PermissionRowsOfDeletedLabels";

const AUTO_LABEL_ID_CACHE_NAMESPACE: string = "auto-label-id";
const AUTO_LABEL_ID_CACHE_TTL_SECONDS: number = 24 * 60 * 60;

/*
 * What a label's write may say about its order: the name it is written
 * with, and the key OneUptime writes from it (Label.nameSortKey).
 */
interface LabelOrderFields {
  name?: string | null | undefined;
  nameSortKey?: string | undefined;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * Labels are read in natural order by name - numbered labels first, by
   * their numbers, then the others alphabetically - when the caller asks
   * for no order, and whenever they ask for them by name
   * (Utils/LabelOrder.getLabelListSort). So Project Settings > Labels, every
   * label picker and the Slack and Teams pickers list them as the Dashboard
   * sorts a record's labels (OneUptime issue #5183).
   */
  protected override getReadSort(sort: Sort<Model> | undefined): Sort<Model> {
    return getLabelListSort(
      sort as Record<string, SortOrder | undefined> | undefined,
    ) as Sort<Model>;
  }

  /*
   * The key labels are put in order by, written from the name once the
   * create may be made. OneUptime's alone: nobody may write it (create: [],
   * update: []), and whatever a caller sent in its place is overwritten.
   */
  @CaptureSpan()
  protected override async onCreatePermitted(
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    await super.onCreatePermitted(onCreate);

    const fields: LabelOrderFields = onCreate.createBy
      .data as unknown as LabelOrderFields;

    fields.nameSortKey = getNaturalSortKey(fields.name);
  }

  /*
   * And again from a new name, once the rename may be made: written in
   * onBeforeUpdate, it would be held to the caller's column permissions,
   * and nobody may write the key, so every rename would be refused.
   */
  @CaptureSpan()
  protected override async onUpdatePermitted(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    await super.onUpdatePermitted(updateBy);

    const fields: LabelOrderFields =
      updateBy.data as unknown as LabelOrderFields;

    if (typeof fields.name === "string") {
      fields.nameSortKey = getNaturalSortKey(fields.name);
    }
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    let projectId: ObjectID | undefined = createBy.props.tenantId;

    if (createBy.props.isMasterAdmin || createBy.props.isRoot) {
      if (createBy.data.projectId) {
        projectId = createBy.data.projectId;
      }
    }

    if (!projectId) {
      throw new BadDataException("Project ID is required to create a label.");
    }

    // A name an archived label has: where to unarchive it. See ArchivableValueGuard.
    await ArchivableValueGuard.beforeCreate({
      service: this,
      definition: ARCHIVABLE_VALUES[ArchivableValueType.Label],
      createBy: createBy,
    });

    /*
     * A name another label of the project has, read as it reads: whatever
     * its case and spacing (Types/Database/UniqueName). Asked of every
     * create, OneUptime's own too: the labels telemetry names are looked up
     * the same way first (findOrCreateLabelByName).
     */
    let existingProjectWithSameNameCount: number = 0;

    existingProjectWithSameNameCount = (
      await this.countBy({
        query: {
          name: QueryHelper.findWithSameName(createBy.data.name!),
          projectId: projectId,
        },
        props: {
          isRoot: true,
        },
      })
    ).toNumber();

    if (existingProjectWithSameNameCount > 0) {
      /*
       * With its code beside its words: nothing was written (#9855). The
       * label in use that has the name goes beside them, by its id, where
       * the caller may read it (NameTakenBy, #11397); an archived one was
       * answered above, with where to unarchive it.
       */
      throw new NameTakenException(
        getLabelNameTakenRefusal(createBy.data.name),
        await NameTakenBy.find({
          service: this,
          query: {
            name: QueryHelper.findWithSameName(createBy.data.name!),
            projectId: projectId,
            isArchived: false,
          },
          props: createBy.props,
        }),
      );
    }

    return Promise.resolve({ createBy, carryForward: null });
  }

  /*
   * A RENAME TAKES A NAME NO OTHER LABEL HAS (#9674). A new label was
   * refused another label's name, and a renamed one was not, so two labels
   * read "Production" in every label picker and filter, each with its own
   * records. Refused once the caller may make the rename, with the
   * archived label's way back when that is the label named so
   * (UniqueNameInProject). A label written with its own name again - its
   * colour changed, its name in another case - is no rename.
   */
  @CaptureSpan()
  protected override async onBeforeUpdateUniqueCheck(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    await UniqueNameInProject.refuseRenameClash({
      rules: {
        service: this,
        takenRefusal: LABEL_NAME_TAKEN_REFUSAL,
        renamedTogetherRefusal: LABELS_RENAMED_TOGETHER_REFUSAL,
        clashSelect: {
          isArchived: true,
        },
        // A label in use is named before an archived one.
        clashSort: {
          isArchived: SortOrder.Ascending,
        },
        describeClash: (data: {
          clash: Model;
          name: string;
        }): string | null => {
          return isArchivedValue(data.clash)
            ? ArchivableValueGuard.getArchivedNamesakeRefusal({
                definition: ARCHIVABLE_VALUES[ArchivableValueType.Label],
                name: data.name,
              })
            : null;
        },
      },
      updateBy: updateBy,
    });
  }

  /*
   * A rename onto another label's name is refused above, in the label's
   * own words: the generic check of an update leaves the name out (#10318).
   */
  protected override getUniqueColumnsCheckedOnUpdate(): ReadonlyArray<string> {
    return ["name"];
  }

  /*
   * Deleting a label cascades its join rows away at the database level, so no
   * service hook ever fires for the SLO monitor rules or status page monitor
   * rules that referenced it. Those would keep the monitors the rule attached,
   * with nothing left to explain why. Note the affected SLOs and rules down
   * while the label still exists, and re-run the (now smaller) rules once it
   * is gone.
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    let serviceLevelObjectiveIds: Array<ObjectID> = [];
    let statusPageMonitorRuleIds: Array<ObjectID> = [];
    let statusPageMonitorGroupRuleIds: Array<ObjectID> = [];

    // The labels the delete removes, and the delete held to them.
    const labels: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
      },
    );

    const deletedLabelIds: Array<ObjectID> = labels
      .map((label: Model) => {
        return label.id;
      })
      .filter((id: ObjectID | null): id is ObjectID => {
        return Boolean(id);
      });

    /*
     * A permission limited to these labels alone would be left with none,
     * and a permission with no labels reaches the whole project: it goes
     * first, with the people and keys holding it refreshed. Not caught - a
     * label is never deleted while such a permission stays behind. See
     * PermissionRowsOfDeletedLabels.
     */
    if (deletedLabelIds.length > 0) {
      await PermissionRowsOfDeletedLabels.removeRowsLimitedOnlyTo({
        labelIds: deletedLabelIds,
      });
    }

    try {
      const labelIds: Array<ObjectID> = deletedLabelIds;

      if (labelIds.length > 0) {
        /*
         * SLO monitor rules refer to labels through their legacy join table
         * and inside criteria JSON alike; the rule service knows both shapes
         * and de-duplicates the SLOs. Collected in its own try, so an SLO
         * lookup that fails cannot cost the status page monitor rules below
         * their re-sync.
         */
        try {
          serviceLevelObjectiveIds =
            await ServiceLevelObjectiveMonitorRuleService.findServiceLevelObjectiveIdsForRulesUsingLabels(
              labelIds,
            );
        } catch (err) {
          logger.error(
            `Error collecting SLO monitor rules affected by a label delete: ${err}`,
          );
        }

        const legacyStatusPageMonitorRules: Array<StatusPageMonitorRule> =
          await StatusPageMonitorRuleService.findBy({
            query: {
              monitorLabels: labelIds,
            },
            select: {
              _id: true,
            },
            limit: LIMIT_MAX,
            skip: 0,
            props: {
              isRoot: true,
            },
          });

        const statusPageMonitorRuleIdsByValue: Map<string, ObjectID> =
          new Map();

        for (const rule of legacyStatusPageMonitorRules) {
          if (rule.id) {
            statusPageMonitorRuleIdsByValue.set(rule.id.toString(), rule.id);
          }
        }

        statusPageMonitorRuleIds = Array.from(
          statusPageMonitorRuleIdsByValue.values(),
        );

        /*
         * Configurable criteria keep relation ids inside jsonb rather than in
         * the legacy join table. Find those rules before the label disappears
         * as well; otherwise their existing status-page resources would never
         * be reconciled. This is deliberately a second bounded lookup so the
         * legacy relation query keeps using its index.
         */
        const criteriaStatusPageMonitorRules: Array<StatusPageMonitorRule> =
          await StatusPageMonitorRuleService.findBy({
            query: {
              criteria: QueryHelper.jsonArrayObjectsContainAnyArrayValue({
                arrayKey: "filters",
                discriminatorKey: "field",
                discriminatorValue: "monitorLabels",
                valueArrayKey: "value",
                values: labelIds,
              }),
            },
            select: {
              _id: true,
            },
            limit: LIMIT_MAX,
            skip: 0,
            props: {
              isRoot: true,
            },
          });

        for (const rule of criteriaStatusPageMonitorRules) {
          if (rule.id) {
            statusPageMonitorRuleIdsByValue.set(rule.id.toString(), rule.id);
          }
        }

        statusPageMonitorRuleIds = Array.from(
          statusPageMonitorRuleIdsByValue.values(),
        );

        /*
         * Status page monitor group rules refer to labels the same two ways
         * (#13167): re-run them too once the label is gone. In its own try,
         * so a lookup that fails here cannot cost the rules above their
         * re-sync.
         */
        try {
          statusPageMonitorGroupRuleIds =
            await this.findStatusPageMonitorGroupRuleIdsUsingLabels(labelIds);
        } catch (err) {
          logger.error(
            `Error collecting status page monitor group rules affected by a label delete: ${err}`,
          );
        }
      }
    } catch (err) {
      logger.error(
        `Error collecting label rules affected by a label delete: ${err}`,
      );
    }

    return {
      deleteBy,
      carryForward: {
        serviceLevelObjectiveIds: serviceLevelObjectiveIds,
        statusPageMonitorRuleIds: statusPageMonitorRuleIds,
        statusPageMonitorGroupRuleIds: statusPageMonitorGroupRuleIds,
      },
    };
  }

  // The monitor group rules naming any of these labels, in either shape.
  private async findStatusPageMonitorGroupRuleIdsUsingLabels(
    labelIds: Array<ObjectID>,
  ): Promise<Array<ObjectID>> {
    const ruleIdsByValue: Map<string, ObjectID> = new Map();

    const legacyRules: Array<StatusPageMonitorGroupRule> =
      await StatusPageMonitorGroupRuleService.findBy({
        query: {
          monitorGroupLabels: labelIds,
        },
        select: {
          _id: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const criteriaRules: Array<StatusPageMonitorGroupRule> =
      await StatusPageMonitorGroupRuleService.findBy({
        query: {
          criteria: QueryHelper.jsonArrayObjectsContainAnyArrayValue({
            arrayKey: "filters",
            discriminatorKey: "field",
            discriminatorValue: "monitorGroupLabels",
            valueArrayKey: "value",
            values: labelIds,
          }),
        },
        select: {
          _id: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    for (const rule of [...legacyRules, ...criteriaRules]) {
      if (rule.id) {
        ruleIdsByValue.set(rule.id.toString(), rule.id);
      }
    }

    return Array.from(ruleIdsByValue.values());
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    _itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    const carryForward: {
      serviceLevelObjectiveIds?: Array<ObjectID>;
      statusPageMonitorRuleIds?: Array<ObjectID>;
      statusPageMonitorGroupRuleIds?: Array<ObjectID>;
    } | null = onDelete.carryForward as {
      serviceLevelObjectiveIds?: Array<ObjectID>;
      statusPageMonitorRuleIds?: Array<ObjectID>;
      statusPageMonitorGroupRuleIds?: Array<ObjectID>;
    } | null;

    const serviceLevelObjectiveIds: Array<ObjectID> =
      carryForward?.serviceLevelObjectiveIds || [];

    for (const serviceLevelObjectiveId of serviceLevelObjectiveIds) {
      try {
        await ServiceLevelObjectiveMonitorRuleEngineService.syncMonitorsForSlo({
          serviceLevelObjectiveId: serviceLevelObjectiveId,
        });
      } catch (err) {
        logger.error(
          `Error re-applying the monitor rules for SLO ${serviceLevelObjectiveId.toString()} after a label delete: ${err}`,
        );
      }
    }

    const statusPageMonitorRuleIds: Array<ObjectID> =
      carryForward?.statusPageMonitorRuleIds || [];

    for (const statusPageMonitorRuleId of statusPageMonitorRuleIds) {
      try {
        await StatusPageMonitorRuleEngineService.syncResourcesForRule({
          statusPageMonitorRuleId: statusPageMonitorRuleId,
        });
      } catch (err) {
        logger.error(
          `Error re-applying status page monitor rule ${statusPageMonitorRuleId.toString()} after a label delete: ${err}`,
        );
      }
    }

    for (const statusPageMonitorGroupRuleId of carryForward?.statusPageMonitorGroupRuleIds ||
      []) {
      try {
        await StatusPageMonitorGroupRuleEngineService.syncResourcesForRule({
          statusPageMonitorGroupRuleId: statusPageMonitorGroupRuleId,
        });
      } catch (err) {
        logger.error(
          `Error re-applying status page monitor group rule ${statusPageMonitorGroupRuleId.toString()} after a label delete: ${err}`,
        );
      }
    }

    return onDelete;
  }

  /**
   * Find existing labels by name (case-insensitive) or auto-create
   * them, returning the ObjectIDs in the same order as the input.
   * Used by the OTel ingest pipeline to promote
   * `oneuptime.label.<dim>=<val>` resource attributes into project
   * labels attached to the discovered host or service.
   *
   * Names are matched case-insensitively, so an OTel attribute of
   * `production` will resolve to a manually-created `Production`
   * label rather than spawning a duplicate. New labels are colored
   * deterministically from the palette OneUptime picks new records'
   * colours from (Utils/DistinctColor - no black or grey, every colour
   * visible on both themes) so re-creating the same label across
   * processes lands on the same color.
   *
   * Resolved IDs are cached per (project, name) for 24h, so the
   * common case (steady-state collector pushing the same labels
   * every batch) is a single in-memory lookup.
   */
  @CaptureSpan()
  public async findOrCreateLabelsByNames(data: {
    projectId: ObjectID;
    labelNames: Array<string>;
  }): Promise<Array<ObjectID>> {
    if (!data.labelNames || data.labelNames.length === 0) {
      return [];
    }

    const uniqueLabels: Array<{ name: string; cacheKey: string }> = [];
    const seenInBatch: Set<string> = new Set();
    const projectIdStr: string = data.projectId.toString();

    for (const rawName of data.labelNames) {
      const name: string = (rawName || "").trim();
      if (!name) {
        continue;
      }

      const dedupeKey: string = name.toLowerCase();
      if (seenInBatch.has(dedupeKey)) {
        continue;
      }
      seenInBatch.add(dedupeKey);

      uniqueLabels.push({
        name,
        cacheKey: `${projectIdStr}:${dedupeKey}`,
      });
    }

    if (uniqueLabels.length === 0) {
      return [];
    }

    // Batch-read all cached label IDs in a single MGET round trip.
    const cachedIds: Array<string | null> = await GlobalCache.getStrings(
      AUTO_LABEL_ID_CACHE_NAMESPACE,
      uniqueLabels.map((entry: { name: string; cacheKey: string }): string => {
        return entry.cacheKey;
      }),
    );

    const result: Array<ObjectID> = [];
    const entriesToCache: Array<CacheStringEntry> = [];

    for (let index: number = 0; index < uniqueLabels.length; index++) {
      const entry: { name: string; cacheKey: string } = uniqueLabels[index]!;
      let idStr: string | null = cachedIds[index] ?? null;

      if (!idStr) {
        const id: ObjectID | null = await this.findOrCreateLabelByName(
          data.projectId,
          entry.name,
        );
        if (!id) {
          continue;
        }
        idStr = id.toString();
        entriesToCache.push({
          key: entry.cacheKey,
          value: idStr,
        });
      }

      result.push(new ObjectID(idStr));
    }

    // Batch-write all newly resolved label IDs in a single pipelined round trip.
    if (entriesToCache.length > 0) {
      await GlobalCache.setStrings(
        AUTO_LABEL_ID_CACHE_NAMESPACE,
        entriesToCache,
        { expiresInSeconds: AUTO_LABEL_ID_CACHE_TTL_SECONDS },
      );
    }

    return result;
  }

  private async findOrCreateLabelByName(
    projectId: ObjectID,
    name: string,
  ): Promise<ObjectID | null> {
    // Read as a label's create compares names: whatever its case and spacing.
    const existing: Model | null = await this.findOneBy({
      query: {
        projectId: projectId,
        name: QueryHelper.findWithSameName(name),
      },
      select: { _id: true },
      props: { isRoot: true },
    });

    if (existing?._id) {
      return new ObjectID(existing._id.toString());
    }

    try {
      const newLabel: Model = new Model();
      newLabel.projectId = projectId;
      newLabel.name = name;
      newLabel.color = pickColorForName(name);

      const created: Model = await this.create({
        data: newLabel,
        props: { isRoot: true },
      });

      if (created._id) {
        return new ObjectID(created._id.toString());
      }
      return null;
    } catch {
      /*
       * Either two ingest workers raced to create the same label, or
       * a label with this name in a different case existed and the
       * onBeforeCreate dup-check rejected the insert. Re-resolve
       * case-insensitively so the caller still gets a valid id.
       */
      const refetched: Model | null = await this.findOneBy({
        query: {
          projectId: projectId,
          name: QueryHelper.findWithSameName(name),
        },
        select: { _id: true },
        props: { isRoot: true },
      });
      if (refetched?._id) {
        return new ObjectID(refetched._id.toString());
      }
      return null;
    }
  }
}

export default new Service();
