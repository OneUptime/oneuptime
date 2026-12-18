import TrialFeatureGate, {
  TrialHeldBackFeature,
} from "../Utils/Billing/TrialFeatureGate";
import ProjectReferencesService from "./ProjectReferencesService";
import DataAssetService from "./DataAssetService";
import DataStoreService from "./DataStoreService";
import DataAsset from "../../Models/DatabaseModels/DataAsset";
import Model from "../../Models/DatabaseModels/DataCheck";
import DataStore from "../../Models/DatabaseModels/DataStore";
import CreateBy from "../Types/Database/CreateBy";
import QueryHelper from "../Types/Database/QueryHelper";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import {
  DataAssetColumn,
  readDataAssetColumns,
} from "../../Types/DataObservability/DataAssetColumn";
import { getFormatPattern } from "../../Types/DataObservability/DataCheckFormats";
import { getDataTableKey } from "../../Types/DataObservability/DataObservabilityMetric";
import { DataCheckType } from "../../Types/DataObservability/DataCheckType";
import OneUptimeDate from "../../Types/Date";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { getCollectorEngineOfKind } from "../Utils/DataObservability/DataObservabilityEngines";
import {
  DataCheckDraft,
  validateDataCheck,
} from "../Utils/DataObservability/DataCheckValidation";
import DataCheckHealthSync, {
  StoredDataCheckHealth,
} from "../Utils/DataObservability/DataCheckHealthSync";
import { DataCheckHealth } from "../../Types/DataObservability/DataObservabilityAttention";

/*
 * The checks on a table's values. Every check is validated against the
 * table's catalog as it is saved - its column, its segment column and the
 * table it refers to must be ones the collection saw - and runs at the
 * store's next collection once saved or changed. A dbt test's check is
 * made and kept by its project's uploaded artifacts (DbtIngest): a person
 * turns it off or on, and sets its alert, and nothing else. A check that
 * reads one side of a reconciliation is made and kept by the reconciliation
 * (DataReconciliationSync): nobody changes or deletes it but through it.
 */

// The table a check reads, under both of its names.
const DATA_ASSET_KEYS: Array<string> = ["dataAssetId", "dataAsset"];

// What a person may change of a dbt test's check.
const DBT_TEST_EDITABLE_FIELDS: ReadonlyArray<string> = [
  "isEnabled",
  "alertCondition",
  "alertThreshold",
];

const DBT_TEST_REFUSAL: string =
  "A dbt test is defined in your dbt project and comes from its artifacts: here it is only turned off or on, and alerted on.";

const RECONCILIATION_REFUSAL: string =
  "This check reads one side of a reconciliation, which keeps it: change or delete it from the reconciliation, under Reconciliations.";

// The fields of a check whose change moves how it stands (DataCheckHealthSync).
const HEALTH_FIELDS: ReadonlyArray<string> = [
  "isEnabled",
  "monitorId",
  "monitor",
];

// The fields of a check that decide what it runs.
const RUN_FIELDS: ReadonlyArray<string> = [
  "checkType",
  "columnName",
  "segmentColumn",
  "acceptedValues",
  "pattern",
  "referenceTableKey",
  "referenceColumnName",
  "customSql",
  "formatPreset",
  "samplePercent",
  "intervalInMinutes",
  "alertCondition",
  "alertThreshold",
];

export class Service extends ProjectReferencesService<Model> {
  /*
   * The updates onBeforeUpdate found to change what a check runs, for
   * onUpdatePermitted to have the checks run again once they are permitted.
   * Keyed on the update itself, so nothing outlives it.
   */
  private readonly updatesThatChangeTheRun: WeakSet<UpdateBy<Model>> =
    new WeakSet<UpdateBy<Model>>();

  public constructor() {
    super(Model);
  }

  /*
   * Deletes what a project's checks kept of its tables, when it stops keeping
   * it. Written the way a run writes them, so no workflow takes this for an
   * edit of the check. The setting's own change is what the audit log records.
   */
  @CaptureSpan()
  public async clearFailingRowsOfProject(projectId: ObjectID): Promise<void> {
    const checks: Array<Model> = await this.findBy({
      query: { projectId, failingRowsSample: QueryHelper.notNull() },
      select: { _id: true },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });

    for (const check of checks) {
      await this.updateColumnsByIdWithoutHooks({
        id: check.id!,
        data: { failingRowsSample: null } as never,
        skipUpdateDateColumn: true,
      });
    }
  }

  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    // Held back from a trial without a card (Utils/Billing/TrialFeatureGate).
    await TrialFeatureGate.assertMayUse({
      projectId: createBy.props.tenantId || createBy.data.projectId,
      feature: TrialHeldBackFeature.DataChecks,
      props: createBy.props,
    });

    if (
      createBy.data.checkType === DataCheckType.DbtTest &&
      !createBy.props.isRoot
    ) {
      throw new BadDataException(DBT_TEST_REFUSAL);
    }

    /*
     * The table under either of its names - the two must agree - kept in
     * the ID column for the saved row: the table checked is the table
     * stored.
     */
    const dataAssetId: ObjectID | null = RelationIdUtil.readIntoIdColumn(
      createBy.data as unknown as Record<string, unknown>,
      DATA_ASSET_KEYS,
      "Data Asset",
    );

    const asset: DataAsset = await this.readAsset(
      dataAssetId,
      createBy.props.tenantId || createBy.data.projectId,
    );

    this.applyFormatPreset(createBy.data as unknown as JSONObject);

    await this.validate(createBy.data as unknown as DataCheckDraft, asset);

    createBy.data.dataStoreId = asset.dataStoreId!;
    // Run at the store's next collection.
    createBy.data.nextRunAt = OneUptimeDate.getCurrentDate();

    /*
     * How it stands before its first run, kept on it for Checks' order
     * (DataCheckHealthSync, #6554): waiting, or off when made turned off.
     */
    const health: StoredDataCheckHealth = DataCheckHealthSync.toStored(
      createBy.data.isEnabled === false
        ? DataCheckHealth.Off
        : DataCheckHealth.Waiting,
    );
    createBy.data.health = health.health;
    createBy.data.healthRank = health.healthRank;

    return { createBy, carryForward: undefined };
  }

  /*
   * A check turned on or off, or whose alert was set up or taken away, stands
   * differently now: kept on it for Checks' order (DataCheckHealthSync,
   * #6554). Never a reason the change fails.
   */
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    const data: JSONObject = onUpdate.updateBy.data as unknown as JSONObject;

    if (
      HEALTH_FIELDS.some((field: string) => {
        return data[field] !== undefined;
      })
    ) {
      await DataCheckHealthSync.refreshChecks({ checkIds: updatedItemIds });
    }

    return onUpdate;
  }

  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    // Held back from a trial without a card (Utils/Billing/TrialFeatureGate).
    await TrialFeatureGate.assertMayUse({
      projectId: updateBy.props.tenantId,
      feature: TrialHeldBackFeature.DataChecks,
      props: updateBy.props,
    });

    const data: JSONObject = updateBy.data as unknown as JSONObject;
    const isPerson: boolean = !updateBy.props.isRoot;

    this.applyFormatPreset(data);

    // A person sets only whether a dbt test is recorded, and its alert.
    if (isPerson && data["checkType"] === DataCheckType.DbtTest) {
      throw new BadDataException(DBT_TEST_REFUSAL);
    }

    const changesDbtTestDefinition: boolean =
      isPerson &&
      Object.keys(data).some((field: string) => {
        return (
          data[field] !== undefined && !DBT_TEST_EDITABLE_FIELDS.includes(field)
        );
      });

    const changesRun: boolean = RUN_FIELDS.some((field: string) => {
      return data[field] !== undefined;
    });

    /*
     * A person's update is judged on its checks whatever it changes - a
     * reconciliation's is changed only through the reconciliation - and
     * OneUptime's only when it changes what a check runs.
     */
    if (!isPerson && !changesRun) {
      return { updateBy, carryForward: undefined };
    }

    /*
     * Every check the update writes, and the update held to them: the
     * checks judged here are the checks written - each one, however many -
     * and never a check its caller may not write.
     */
    const checks: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        projectId: true,
        dataAssetId: true,
        dataReconciliationId: true,
        checkType: true,
        columnName: true,
        segmentColumn: true,
        acceptedValues: true,
        pattern: true,
        referenceTableKey: true,
        referenceColumnName: true,
        customSql: true,
        samplePercent: true,
        intervalInMinutes: true,
        alertCondition: true,
        alertThreshold: true,
      },
    );

    if (isPerson) {
      this.refuseReconciliationChecks(checks);
    }

    if (
      changesDbtTestDefinition &&
      checks.some((check: Model) => {
        return check.checkType === DataCheckType.DbtTest;
      })
    ) {
      throw new BadDataException(DBT_TEST_REFUSAL);
    }

    if (!changesRun) {
      return { updateBy, carryForward: undefined };
    }

    for (const check of checks) {
      const asset: DataAsset = await this.readAsset(
        check.dataAssetId,
        check.projectId,
      );
      const merged: DataCheckDraft = {
        ...(check as unknown as DataCheckDraft),
        ...(data as unknown as DataCheckDraft),
      };

      await this.validate(merged, asset);
    }

    /*
     * A changed check runs again at the store's next collection, once the
     * change has passed every permission check (onUpdatePermitted).
     */
    this.updatesThatChangeTheRun.add(updateBy);

    return { updateBy, carryForward: undefined };
  }

  /*
   * Runs a changed check at the store's next collection (onBeforeUpdate
   * decides which). Written here, after every permission check, and never
   * in onBeforeUpdate: nextRunAt is OneUptime's (create: [], update: []),
   * and DatabaseService holds what onBeforeUpdate leaves to the caller's
   * column permissions - so written there, it refused every change of what
   * a check runs, for everyone who may edit a check ("User is not allowed
   * to update on nextRunAt column of Data Check").
   */
  protected override async onUpdatePermitted(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    await super.onUpdatePermitted(updateBy);

    if (!this.updatesThatChangeTheRun.delete(updateBy)) {
      return;
    }

    (updateBy.data as unknown as JSONObject)["nextRunAt"] =
      OneUptimeDate.getCurrentDate();
  }

  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    /*
     * A person's delete is judged on the checks it removes, and held to
     * them: never a check its caller may not delete. OneUptime deletes a
     * reconciliation's checks with it (DataReconciliationService).
     */
    if (!deleteBy.props.isRoot) {
      this.refuseReconciliationChecks(
        await this.findRowsAndHoldDeleteToThem(deleteBy, {
          dataReconciliationId: true,
        }),
      );
    }

    return { deleteBy, carryForward: undefined };
  }

  // A format picked by name brings its pattern; Custom keeps the one the person wrote.
  private applyFormatPreset(data: JSONObject): void {
    const pattern: string | null = getFormatPattern(
      data["formatPreset"] as string | null | undefined,
    );

    if (pattern) {
      data["pattern"] = pattern;
    }
  }

  // A reconciliation's checks are changed and deleted only through it.
  private refuseReconciliationChecks(checks: Array<Model>): void {
    if (
      checks.some((check: Model) => {
        return Boolean(check.dataReconciliationId);
      })
    ) {
      throw new BadDataException(RECONCILIATION_REFUSAL);
    }
  }

  private async readAsset(
    dataAssetId: ObjectID | null | undefined,
    projectId: ObjectID | undefined,
  ): Promise<DataAsset> {
    if (!dataAssetId || !projectId) {
      throw new BadDataException("A check needs the table it reads.");
    }

    const asset: DataAsset | null = await DataAssetService.findOneBy({
      query: { _id: dataAssetId, projectId },
      select: {
        _id: true,
        dataStoreId: true,
        columns: true,
        isDropped: true,
      },
      props: { isRoot: true },
    });

    if (!asset?.id || !asset.dataStoreId) {
      throw new BadDataException("The table was not found.");
    }

    return asset;
  }

  private async validate(
    draft: DataCheckDraft,
    asset: DataAsset,
  ): Promise<void> {
    const store: DataStore | null = await DataStoreService.findOneBy({
      query: { _id: asset.dataStoreId! },
      select: { _id: true, kind: true },
      props: { isRoot: true },
    });
    const engine: string = getCollectorEngineOfKind(store?.kind) || "";
    const referenced: Map<string, Array<DataAssetColumn>> = new Map();

    if (draft.referenceTableKey) {
      const others: Array<DataAsset> = await DataAssetService.findBy({
        query: {
          dataStoreId: asset.dataStoreId!,
          assetKey: draft.referenceTableKey,
        },
        select: { _id: true, schemaName: true, name: true, columns: true },
        limit: 1,
        skip: 0,
        props: { isRoot: true },
      });

      for (const other of others) {
        referenced.set(
          getDataTableKey(other.schemaName || "", other.name || ""),
          readDataAssetColumns(other.columns),
        );
      }
    }

    validateDataCheck(draft, {
      engine,
      columns: readDataAssetColumns(asset.columns),
      referenceColumns: (tableKey: string) => {
        return referenced.get(tableKey) || null;
      },
    });
  }
}

export default new Service();
