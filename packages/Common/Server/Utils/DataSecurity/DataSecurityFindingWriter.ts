import DataStore from "../../../Models/DatabaseModels/DataStore";
import DataStoreFinding from "../../../Models/DatabaseModels/DataStoreFinding";
import DataSecurityScan from "../../../Models/DatabaseModels/DataSecurityScan";
import DataStoreFindingService from "../../Services/DataStoreFindingService";
import DataStoreService from "../../Services/DataStoreService";
import DataSecurityScanService from "../../Services/DataSecurityScanService";
import AIService from "../../Services/AIService";
import {
  queueDataSecurityEvaluation,
  queueDataSecurityFieldSuggestions,
  queueDataSecurityFindingVerdicts,
  queueDataTypeDiscovery,
} from "./DataSecurityJobs";
import DataTypeProving from "./DataTypeProving";
import { withPendingFields } from "./FieldSuggestionState";
import {
  ContentScanResult,
  LocationFindings,
  MAX_READ_LOG_ENTRIES,
} from "./DataSecurityScanTypes";
import logger from "../Logger";
import DataSecurityIntegrations from "./DataSecurityIntegrations";
import Includes from "../../../Types/BaseDatabase/Includes";
import OneUptimeDate from "../../../Types/Date";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import DataCategory from "../../../Types/DataSecurity/DataCategory";
import { FINDING_FRESHNESS_IN_DAYS } from "../../../Types/DataSecurity/DataSecurityCheckCatalog";
import DataSensitivity from "../../../Types/DataSecurity/DataSensitivity";
import {
  DataTypeInfo,
  getBuiltInDataType,
} from "../../../Types/DataSecurity/DataTypeCatalog";
import { readFindingSampleRecords } from "../../../Types/DataSecurity/FindingSampleRecord";
import { FieldClassification } from "../../../Utils/DataSecurity/FieldClassifier";

/*
 * TURNING A SCAN'S RESULT INTO ROWS.
 *
 * Every scanner - buckets, warehouses, databases, telemetry, a probe's -
 * returns a ContentScanResult; this writes it: one DataSecurityScan row
 * saying what was read, one DataStoreFinding per data type and location
 * (created the first time it is seen, updated after), and the store's own
 * summary - when it was scanned, how it ended, its fingerprints and the
 * next scan's starting point. Then the project's evaluation is queued, so
 * sensitivity, checks and issues follow from what was found.
 *
 * A finding a scan no longer sees is kept: a sample can miss what is still
 * there. The evaluator counts only findings seen in the last
 * FINDING_FRESHNESS_IN_DAYS days, and older ones are pruned here.
 *
 * The fields a scan could not place are kept on the store for OneUptime AI
 * (DataStore.fieldSuggestionState) when the project's Enable AI is on, and
 * the suggestion job is queued; its suggestions come back through
 * recordFieldSuggestions. With Enable AI on, OneUptime AI's verdicts on
 * the findings that wait for a person are queued too (#10372). A suggestion never takes the place of a
 * detector's finding, and a finding a person confirmed keeps its High
 * confidence whatever a later scan is sure of.
 */

/*
 * How long a finding counts toward its store after a scan last saw it: the
 * check catalog's, which the issue page reads too.
 */
export { FINDING_FRESHNESS_IN_DAYS };

// How long an unseen finding is kept, for its history, before it goes.
export const FINDING_RETENTION_IN_DAYS: number = 90;

// The most findings one store keeps.
export const MAX_FINDINGS_PER_STORE: number = 2000;

export enum DataSecurityScanKind {
  Configuration = "Configuration",
  Content = "Content",
  Telemetry = "Telemetry",
}

export enum DataSecurityScanStatus {
  Running = "Running",
  Succeeded = "Succeeded",
  PartlySucceeded = "Partly succeeded",
  Failed = "Failed",
  Skipped = "Skipped",
}

// What a custom data type is, for its findings' names and sensitivity.
export interface CustomDataTypeSummary {
  name: string;
  category: DataCategory;
  sensitivity: DataSensitivity;
}

export interface RecordContentScanInput {
  projectId: ObjectID;
  dataStoreId: ObjectID;
  kind: DataSecurityScanKind;
  result: ContentScanResult;
  startedAt: Date;
  probeId?: ObjectID | undefined;
  keepMaskedSamples: boolean;
  contentScanIntervalInHours: number;
  customDataTypes?: ReadonlyMap<string, CustomDataTypeSummary> | undefined;
}

export interface RecordContentScanOutput {
  scanId: ObjectID | null;
  findingsWritten: number;
}

export function getFindingKey(dataTypeId: string, location: string): string {
  return `${dataTypeId}|${location}`.slice(0, 500);
}

export default class DataSecurityFindingWriter {
  public static async recordContentScan(
    input: RecordContentScanInput,
  ): Promise<RecordContentScanOutput> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const result: ContentScanResult = input.result;
    const status: DataSecurityScanStatus = result.isComplete
      ? DataSecurityScanStatus.Succeeded
      : DataSecurityScanStatus.PartlySucceeded;

    const created: { count: number } = { count: 0 };
    const findingsWritten: number = await this.writeFindings({
      projectId: input.projectId,
      dataStoreId: input.dataStoreId,
      locations: result.locations,
      keepMaskedSamples: input.keepMaskedSamples,
      customDataTypes: input.customDataTypes,
      now,
      created,
    });

    const scanId: ObjectID | null = await this.writeScan({
      projectId: input.projectId,
      dataStoreId: input.dataStoreId,
      kind: input.kind,
      status,
      startedAt: input.startedAt,
      finishedAt: now,
      probeId: input.probeId,
      result,
      findingsFound: findingsWritten,
    });

    const isAiEnabled: boolean =
      findingsWritten > 0 || (result.unplacedFields || []).length > 0
        ? await AIService.isProjectAIEnabled(input.projectId)
        : false;
    const hasUnplacedFields: boolean =
      (result.unplacedFields || []).length > 0 && isAiEnabled;

    await this.updateStore({
      dataStoreId: input.dataStoreId,
      status,
      result,
      now,
      contentScanIntervalInHours: input.contentScanIntervalInHours,
      keepUnplacedFields: hasUnplacedFields,
    });

    await this.pruneOldFindings(input.dataStoreId, now);

    /*
     * What the data types being proven here would have found (#10371):
     * counts, kept on their proposals - never a finding.
     */
    if (result.shadowCounts) {
      await DataTypeProving.recordStoreScan({
        projectId: input.projectId,
        dataStoreId: input.dataStoreId,
        result,
        scannedAt: now,
      });
    }

    await queueDataSecurityEvaluation(input.projectId);

    /*
     * Data found in a new place of a store whose telemetry issue is open
     * already: OneUptime AI works on that issue again, so the new place is
     * contained as an issue that just opened would be (#10366).
     */
    if (created.count > 0) {
      await DataSecurityIntegrations.onNewTelemetryFindings({
        projectId: input.projectId,
        dataStoreId: input.dataStoreId,
      });
    }

    if (hasUnplacedFields) {
      await queueDataSecurityFieldSuggestions({
        projectId: input.projectId,
        dataStoreId: input.dataStoreId,
      });
      // The same unknown shape in many stores is a data type of its own (#10371).
      await queueDataTypeDiscovery(input.projectId);
    }

    /*
     * OneUptime AI's verdicts on what this scan found that waits for a
     * person (#10372): a little after it, once with its field suggestions.
     */
    if (findingsWritten > 0 && isAiEnabled) {
      await queueDataSecurityFindingVerdicts({
        projectId: input.projectId,
        dataStoreId: input.dataStoreId,
      });
    }

    return { scanId, findingsWritten };
  }

  /*
   * OneUptime AI's suggestions for a store's unplaced fields
   * (Server/Utils/AI/DataSecurity/FieldSuggestion): written as Low
   * confidence findings marked as its own, with no masked sample, never
   * over a detector's finding.
   */
  public static async recordFieldSuggestions(data: {
    projectId: ObjectID;
    dataStoreId: ObjectID;
    locations: Array<LocationFindings>;
    customDataTypes?: ReadonlyMap<string, CustomDataTypeSummary> | undefined;
    now: Date;
  }): Promise<number> {
    return await this.writeFindings({
      projectId: data.projectId,
      dataStoreId: data.dataStoreId,
      locations: data.locations,
      keepMaskedSamples: false,
      customDataTypes: data.customDataTypes,
      now: data.now,
      isSuggestion: true,
    });
  }

  // A scan that could not run at all: recorded, so the store says why.
  public static async recordFailedScan(data: {
    projectId: ObjectID;
    dataStoreId?: ObjectID | undefined;
    cloudConnectionId?: ObjectID | undefined;
    probeId?: ObjectID | undefined;
    kind: DataSecurityScanKind;
    startedAt: Date;
    errorMessage: string;
    status?: DataSecurityScanStatus | undefined;
    // What a configuration read sent the cloud before it failed (#12357).
    requestsMade?: number | undefined;
    // The only accounts the read was to read, when it read only some (#12625).
    accountScope?: Array<string> | undefined;
  }): Promise<void> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const scan: DataSecurityScan = new DataSecurityScan();
    scan.projectId = data.projectId;

    if (data.dataStoreId) {
      scan.dataStoreId = data.dataStoreId;
    }

    if (data.cloudConnectionId) {
      scan.cloudConnectionId = data.cloudConnectionId;
    }

    if (data.probeId) {
      scan.probeId = data.probeId;
    }

    scan.kind = data.kind;
    scan.status = data.status || DataSecurityScanStatus.Failed;
    scan.startedAt = data.startedAt;
    scan.finishedAt = now;
    scan.durationInMs = Math.max(0, now.getTime() - data.startedAt.getTime());
    scan.errorMessage = data.errorMessage.slice(0, 500);

    if (data.requestsMade !== undefined) {
      scan.requestsMade = data.requestsMade;
    }

    if (data.accountScope && data.accountScope.length > 0) {
      scan.accountScope = data.accountScope;
    }

    try {
      await DataSecurityScanService.create({
        data: scan,
        props: { isRoot: true },
      });

      if (data.dataStoreId) {
        await DataStoreService.updateColumnsByIdWithoutHooks({
          id: data.dataStoreId,
          data: {
            contentScanStatus: scan.status,
          },
        });
      }
    } catch (error) {
      logger.error("DataSecurity: could not record a failed scan:");
      logger.error(error);
    }
  }

  private static describe(
    dataTypeId: string,
    customDataTypes: ReadonlyMap<string, CustomDataTypeSummary> | undefined,
  ): {
    name: string;
    category: DataCategory | undefined;
    sensitivity: DataSensitivity | undefined;
  } {
    const info: DataTypeInfo | undefined = getBuiltInDataType(dataTypeId);

    if (info) {
      return {
        name: info.name,
        category: info.category,
        sensitivity: info.sensitivity,
      };
    }

    const custom: CustomDataTypeSummary | undefined =
      customDataTypes?.get(dataTypeId);

    return {
      name: custom?.name || dataTypeId,
      category: custom?.category,
      sensitivity: custom?.sensitivity,
    };
  }

  private static async writeFindings(data: {
    projectId: ObjectID;
    dataStoreId: ObjectID;
    locations: Array<LocationFindings>;
    keepMaskedSamples: boolean;
    customDataTypes?: ReadonlyMap<string, CustomDataTypeSummary> | undefined;
    now: Date;
    // OneUptime AI's suggestions: never written over a detector's finding.
    isSuggestion?: boolean | undefined;
    // How many findings were new: counted here for the caller.
    created?: { count: number } | undefined;
  }): Promise<number> {
    const wanted: Map<
      string,
      { location: LocationFindings; classification: FieldClassification }
    > = new Map();

    for (const location of data.locations) {
      for (const classification of location.classifications) {
        if (wanted.size >= MAX_FINDINGS_PER_STORE) {
          break;
        }

        wanted.set(
          getFindingKey(classification.dataTypeId, location.location),
          { location, classification },
        );
      }
    }

    if (wanted.size === 0) {
      return 0;
    }

    const keys: Array<string> = [...wanted.keys()];
    const existing: Map<string, DataStoreFinding> = new Map();

    for (let start: number = 0; start < keys.length; start += 500) {
      const rows: Array<DataStoreFinding> =
        await DataStoreFindingService.findBy({
          query: {
            dataStoreId: data.dataStoreId,
            findingKey: new Includes(keys.slice(start, start + 500)),
          },
          select: {
            _id: true,
            findingKey: true,
            isConfirmed: true,
            isAiSuggested: true,
            isFoundByContext: true,
          },
          skip: 0,
          limit: 500,
          props: { isRoot: true },
        });

      for (const row of rows) {
        if (row.findingKey) {
          existing.set(row.findingKey, row);
        }
      }
    }

    let written: number = 0;

    for (const [key, { location, classification }] of wanted) {
      const description: {
        name: string;
        category: DataCategory | undefined;
        sensitivity: DataSensitivity | undefined;
      } = this.describe(classification.dataTypeId, data.customDataTypes);

      const columns: JSONObject = {
        dataTypeName: description.name.slice(0, 100),
        confidence: classification.confidence,
        matchCount: classification.matchCount,
        valueCount: classification.valueCount,
        matchPercent: Math.round(classification.matchRatio * 100),
        distinctValues: classification.distinctValues,
        testValueCount: classification.testValueCount,
        maskedSamples: data.keepMaskedSamples
          ? classification.maskedSamples
          : [],
        isFreeText: classification.isFreeText,
        isNameHinted: classification.nameHinted,
        isFoundByName: classification.foundByName,
        isFoundByModel: classification.foundByModel === true,
        locationKind: location.locationKind,
        lastSeenAt: data.now,
        isAiSuggested: classification.isAiSuggested === true,
      };

      if (classification.isAiSuggested !== true) {
        columns["aiReason"] = null;
      } else if (classification.aiReason !== undefined) {
        columns["aiReason"] = classification.aiReason.slice(0, 500);
      }

      /*
       * A telemetry scan says which records of its sample held the data:
       * this scan's, the newest that saw it, replace the last one's. Any
       * other scan says nothing, and leaves them be.
       */
      if (location.sampleRecords) {
        columns["sampleRecords"] = readFindingSampleRecords(
          location.sampleRecords[classification.dataTypeId] || [],
        ) as unknown as JSONArray;
      }

      if (description.category) {
        columns["dataCategory"] = description.category;
      }

      if (description.sensitivity) {
        columns["sensitivity"] = description.sensitivity;
      }

      try {
        const row: DataStoreFinding | undefined = existing.get(key);

        // A detector's finding is never replaced by a suggestion.
        if (data.isSuggestion && row && !row.isAiSuggested) {
          continue;
        }

        // A person confirmed it: it stays High, whatever this scan is sure of.
        if (row?.isConfirmed) {
          delete columns["confidence"];
        }

        /*
         * Found only beside its words or under its location's name, by this
         * scan or one before (#11502): kept once seen, since a later scan's
         * sample may hold none of those values while the place still sends
         * them, and a scrub rule's own pattern would keep them.
         */
        columns["isFoundByContext"] =
          classification.foundByContext === true ||
          row?.isFoundByContext === true;

        if (row?.id) {
          await DataStoreFindingService.updateColumnsByIdWithoutHooks({
            id: row.id,
            data: columns as never,
          });
        } else {
          const finding: DataStoreFinding = new DataStoreFinding();
          finding.projectId = data.projectId;
          finding.dataStoreId = data.dataStoreId;
          finding.findingKey = key;
          finding.dataTypeId = classification.dataTypeId.slice(0, 100);
          finding.location = location.location.slice(0, 500);
          finding.firstSeenAt = data.now;

          for (const [column, value] of Object.entries(columns)) {
            finding.setColumnValue(column, value);
          }

          await DataStoreFindingService.create({
            data: finding,
            props: { isRoot: true },
          });

          if (data.created) {
            data.created.count++;
          }
        }

        written++;
      } catch (error) {
        logger.error(
          `DataSecurity: could not write finding ${key} of store ${data.dataStoreId.toString()}:`,
        );
        logger.error(error);
      }
    }

    return written;
  }

  private static async writeScan(data: {
    projectId: ObjectID;
    dataStoreId: ObjectID;
    kind: DataSecurityScanKind;
    status: DataSecurityScanStatus;
    startedAt: Date;
    finishedAt: Date;
    probeId?: ObjectID | undefined;
    result: ContentScanResult;
    findingsFound: number;
  }): Promise<ObjectID | null> {
    const scan: DataSecurityScan = new DataSecurityScan();
    scan.projectId = data.projectId;
    scan.dataStoreId = data.dataStoreId;

    if (data.probeId) {
      scan.probeId = data.probeId;
    }

    scan.kind = data.kind;
    scan.status = data.status;
    scan.startedAt = data.startedAt;
    scan.finishedAt = data.finishedAt;
    scan.durationInMs = Math.max(
      0,
      data.finishedAt.getTime() - data.startedAt.getTime(),
    );
    scan.objectsRead = data.result.objectsRead;
    scan.rowsRead = data.result.rowsRead;
    scan.bytesRead = data.result.bytesRead;
    scan.findingsFound = data.findingsFound;
    scan.readLog = data.result.readLog
      .slice(0, MAX_READ_LOG_ENTRIES)
      .map((entry: string) => {
        return entry.slice(0, 300);
      });
    scan.warnings = data.result.warnings.slice(0, 50).map((entry: string) => {
      return entry.slice(0, 500);
    });

    try {
      const created: DataSecurityScan = await DataSecurityScanService.create({
        data: scan,
        props: { isRoot: true },
      });

      return created.id || null;
    } catch (error) {
      logger.error("DataSecurity: could not record a scan:");
      logger.error(error);
      return null;
    }
  }

  private static async updateStore(data: {
    dataStoreId: ObjectID;
    status: DataSecurityScanStatus;
    result: ContentScanResult;
    now: Date;
    contentScanIntervalInHours: number;
    // Keep the fields the scan could not place, for OneUptime AI.
    keepUnplacedFields?: boolean | undefined;
  }): Promise<void> {
    const store: DataStore | null = await DataStoreService.findOneById({
      id: data.dataStoreId,
      select: {
        _id: true,
        fingerprints: true,
        fieldSuggestionState: data.keepUnplacedFields === true,
      },
      props: { isRoot: true },
    });

    if (!store) {
      return;
    }

    const fingerprints: JSONObject = {
      ...((store.fingerprints as JSONObject | undefined) || {}),
      ...(data.result.fingerprints as unknown as JSONObject),
    };

    const state: JSONObject = {
      ...((data.result.nextState as JSONObject | undefined) || {}),
      plaintextPasswordFields: data.result.plaintextPasswordFields.slice(0, 50),
    };

    const columns: JSONObject = {
      contentScannedAt: data.now,
      contentScanStatus: data.status,
      nextContentScanAt: OneUptimeDate.addRemoveHours(
        data.now,
        data.contentScanIntervalInHours,
      ),
      contentScanState: state,
      fingerprints,
    };

    if (typeof data.result.estimatedRecords === "number") {
      columns["estimatedRecords"] = Math.round(data.result.estimatedRecords);
    }

    /*
     * How exposed a self-managed store is, as its own endpoint answered
     * this scan (#11140): its posture, read now, from which the
     * evaluation this scan queues works out its exposure.
     */
    if (data.result.posture) {
      columns["posture"] = data.result.posture as unknown as JSONObject;
      columns["configurationReadAt"] = data.now;
    }

    if (data.keepUnplacedFields) {
      columns["fieldSuggestionState"] = withPendingFields({
        previous: store.fieldSuggestionState,
        pending: data.result.unplacedFields || [],
        scannedAt: data.now,
      });
    }

    await DataStoreService.updateColumnsByIdWithoutHooks({
      id: data.dataStoreId,
      data: columns as never,
    });
  }

  private static async pruneOldFindings(
    dataStoreId: ObjectID,
    now: Date,
  ): Promise<void> {
    try {
      // A length of time, the same on every server (issue #8236).
      const cutoff: Date = OneUptimeDate.addRemoveDurationInDays(
        now,
        -FINDING_RETENTION_IN_DAYS,
      );
      const old: Array<DataStoreFinding> = await DataStoreFindingService.findBy(
        {
          query: { dataStoreId },
          select: { _id: true, lastSeenAt: true },
          skip: 0,
          limit: MAX_FINDINGS_PER_STORE,
          props: { isRoot: true },
        },
      );

      for (const finding of old) {
        if (
          finding.id &&
          finding.lastSeenAt &&
          finding.lastSeenAt.getTime() < cutoff.getTime()
        ) {
          await DataStoreFindingService.deleteOneById({
            id: finding.id,
            props: { isRoot: true },
          });
        }
      }
    } catch (error) {
      logger.error("DataSecurity: could not prune old findings:");
      logger.error(error);
    }
  }
}
