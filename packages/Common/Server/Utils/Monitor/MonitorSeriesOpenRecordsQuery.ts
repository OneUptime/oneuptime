import AlertService from "../../Services/AlertService";
import AlertStateService from "../../Services/AlertStateService";
import IncidentService from "../../Services/IncidentService";
import IncidentStateService from "../../Services/IncidentStateService";
import QueryHelper from "../../Types/Database/QueryHelper";
import nextQueryParameterName from "../../Types/Database/QueryParameterName";
import CaptureSpan from "../Telemetry/CaptureSpan";
import MonitorSeriesRollup from "./MonitorSeriesRollup";
import Alert from "../../../Models/DatabaseModels/Alert";
import Incident from "../../../Models/DatabaseModels/Incident";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { FindWhereProperty } from "../../../Types/BaseDatabase/Query";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  getRecordNumber,
  MonitorSeriesOpenRecordJSON,
  MonitorSeriesOpenRecordsRequest,
  RECORDS_READ_PER_SERIES,
} from "../../../Types/Monitor/MonitorSeriesOpenRecords";
import ObjectID from "../../../Types/ObjectID";
import { Raw } from "typeorm";

/*
 * THE OPEN INCIDENTS OR ALERTS OF A GROUPED MONITOR'S LISTED SERIES, A
 * RECORD THAT STANDS FOR MANY OF THEM INCLUDED (#12680).
 *
 * The Series card on a monitor's Overview read the open records of the
 * series it lists by their own series (seriesFingerprint). One evaluation
 * opens records of their own for at most 50 series of a criteria, and one
 * more that stands for the rest, keeping their fingerprints
 * (rolledUpSeriesFingerprints, MonitorSeriesRollup): a series it stood for
 * showed no open record, though the monitor counted it as having one.
 *
 * Each kind is read here in two queries, both under the reader's own
 * permissions and only among the monitor's open records ("open": every
 * state before the project's resolved state, as the card read them): the
 * records of the listed series themselves, and the records standing for
 * many that hold one of them. Such a record can hold thousands of series:
 * only those of them the card lists leave the server.
 */

// What is read of each record, whichever its kind.
interface RecordColumns {
  id: string;
  number: string;
  createdAt: Date | undefined;
  seriesFingerprint: string | undefined;
  rolledUpSeriesFingerprints: Array<string> | undefined;
}

// An open record as it was read.
interface ReadRecord {
  id: string;
  number: string;
  createdAt: Date | undefined;
  // The listed series it is open for, in the order they were asked.
  fingerprints: Array<string>;
}

type FindRecordsFunction<TRecord> = (data: {
  // The series condition: its own series, or the series it stands for.
  seriesCondition: { [column: string]: FindWhereProperty<any> };
  limit: number;
}) => Promise<Array<TRecord>>;

export default class MonitorSeriesOpenRecordsQuery {
  @CaptureSpan()
  public static async findOpenRecords(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    request: MonitorSeriesOpenRecordsRequest;
  }): Promise<Array<MonitorSeriesOpenRecordJSON>> {
    const fingerprints: Array<string> = data.request.fingerprints;

    if (fingerprints.length === 0) {
      return [];
    }

    const records: Array<ReadRecord> =
      data.request.kind === "Incident"
        ? await MonitorSeriesOpenRecordsQuery.readIncidents({
            projectId: data.projectId,
            monitorId: data.request.monitorId,
            fingerprints,
            props: data.props,
          })
        : await MonitorSeriesOpenRecordsQuery.readAlerts({
            projectId: data.projectId,
            monitorId: data.request.monitorId,
            fingerprints,
            props: data.props,
          });

    return MonitorSeriesOpenRecordsQuery.toAnswer(records);
  }

  /*
   * A jsonb list of series that holds any of these: a record standing for
   * many that stands for one of the listed series. The fingerprints are one
   * bound parameter; a column that is not a list matches nothing.
   */
  public static standsForAnyOf(
    fingerprints: Array<string>,
  ): FindWhereProperty<any> {
    const fingerprintsParameter: string = nextQueryParameterName();

    return Raw(
      (column: string): string => {
        return `(EXISTS (SELECT 1 FROM jsonb_array_elements_text(CASE WHEN jsonb_typeof(${column}) = 'array' THEN ${column} ELSE '[]'::jsonb END) AS rolled_up_series(fingerprint) WHERE rolled_up_series.fingerprint = ANY(CAST(:${fingerprintsParameter} AS text[]))))`;
      },
      { [fingerprintsParameter]: fingerprints },
    ) as FindWhereProperty<any>;
  }

  private static async readIncidents(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    fingerprints: Array<string>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<ReadRecord>> {
    const stateIds: Array<ObjectID> =
      await IncidentStateService.getUnresolvedIncidentStateIds(data.projectId);

    // An empty list of states is not a query worth sending.
    if (stateIds.length === 0) {
      return [];
    }

    const find: FindRecordsFunction<Incident> = async (query: {
      seriesCondition: { [column: string]: FindWhereProperty<any> };
      limit: number;
    }): Promise<Array<Incident>> => {
      return await IncidentService.findBy({
        query: {
          projectId: data.projectId,
          monitors: QueryHelper.inRelationArray([data.monitorId]),
          currentIncidentStateId: QueryHelper.any(stateIds),
          ...query.seriesCondition,
        } as never,
        select: {
          _id: true,
          incidentNumber: true,
          incidentNumberWithPrefix: true,
          seriesFingerprint: true,
          rolledUpSeriesFingerprints: true,
          createdAt: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        limit: query.limit,
        skip: 0,
        props: data.props,
      });
    };

    return await MonitorSeriesOpenRecordsQuery.readBoth({
      fingerprints: data.fingerprints,
      find,
      toRecord: (incident: Incident): RecordColumns => {
        return {
          id: incident._id?.toString() || "",
          number: getRecordNumber({
            numberWithPrefix: incident.incidentNumberWithPrefix,
            number: incident.incidentNumber,
          }),
          createdAt: incident.createdAt,
          seriesFingerprint: incident.seriesFingerprint,
          rolledUpSeriesFingerprints: incident.rolledUpSeriesFingerprints,
        };
      },
    });
  }

  private static async readAlerts(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    fingerprints: Array<string>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<ReadRecord>> {
    const stateIds: Array<ObjectID> =
      await AlertStateService.getUnresolvedAlertStateIds(data.projectId);

    if (stateIds.length === 0) {
      return [];
    }

    const find: FindRecordsFunction<Alert> = async (query: {
      seriesCondition: { [column: string]: FindWhereProperty<any> };
      limit: number;
    }): Promise<Array<Alert>> => {
      return await AlertService.findBy({
        query: {
          projectId: data.projectId,
          monitorId: data.monitorId,
          currentAlertStateId: QueryHelper.any(stateIds),
          ...query.seriesCondition,
        } as never,
        select: {
          _id: true,
          alertNumber: true,
          alertNumberWithPrefix: true,
          seriesFingerprint: true,
          rolledUpSeriesFingerprints: true,
          createdAt: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        limit: query.limit,
        skip: 0,
        props: data.props,
      });
    };

    return await MonitorSeriesOpenRecordsQuery.readBoth({
      fingerprints: data.fingerprints,
      find,
      toRecord: (alert: Alert): RecordColumns => {
        return {
          id: alert._id?.toString() || "",
          number: getRecordNumber({
            numberWithPrefix: alert.alertNumberWithPrefix,
            number: alert.alertNumber,
          }),
          createdAt: alert.createdAt,
          seriesFingerprint: alert.seriesFingerprint,
          rolledUpSeriesFingerprints: alert.rolledUpSeriesFingerprints,
        };
      },
    });
  }

  /*
   * The records of the listed series themselves, and those standing for
   * many that hold one of them, read at once: each with the listed series
   * it is open for. As many of each as the listed series can have open
   * (RECORDS_READ_PER_SERIES each).
   */
  private static async readBoth<TRecord>(data: {
    fingerprints: Array<string>;
    find: FindRecordsFunction<TRecord>;
    toRecord: (record: TRecord) => RecordColumns;
  }): Promise<Array<ReadRecord>> {
    const limit: number = data.fingerprints.length * RECORDS_READ_PER_SERIES;

    const [ownRecords, standingForMany]: [Array<TRecord>, Array<TRecord>] =
      await Promise.all([
        data.find({
          seriesCondition: {
            seriesFingerprint: QueryHelper.any(data.fingerprints),
          },
          limit,
        }),
        data.find({
          seriesCondition: {
            rolledUpSeriesFingerprints:
              MonitorSeriesOpenRecordsQuery.standsForAnyOf(data.fingerprints),
          },
          limit,
        }),
      ]);

    const records: Array<ReadRecord> = [];

    for (const read of [...ownRecords, ...standingForMany]) {
      const record: RecordColumns = data.toRecord(read);

      const openFor: Set<string> = new Set<string>(
        MonitorSeriesRollup.getRolledUpFingerprints(record),
      );

      if (record.seriesFingerprint) {
        openFor.add(record.seriesFingerprint);
      }

      records.push({
        id: record.id,
        number: record.number,
        createdAt: record.createdAt,
        fingerprints: data.fingerprints.filter(
          (fingerprint: string): boolean => {
            return openFor.has(fingerprint);
          },
        ),
      });
    }

    return records;
  }

  /*
   * Each record once - one read by both queries is the same record - with
   * the listed series it is open for, the newest first, as the card listed
   * them. A record open for none of them is left out.
   */
  private static toAnswer(
    records: Array<ReadRecord>,
  ): Array<MonitorSeriesOpenRecordJSON> {
    const byId: Map<string, ReadRecord> = new Map<string, ReadRecord>();

    for (const record of records) {
      if (!record.id || record.fingerprints.length === 0) {
        continue;
      }

      const seen: ReadRecord | undefined = byId.get(record.id);

      if (!seen) {
        byId.set(record.id, { ...record });
        continue;
      }

      for (const fingerprint of record.fingerprints) {
        if (!seen.fingerprints.includes(fingerprint)) {
          seen.fingerprints.push(fingerprint);
        }
      }
    }

    return Array.from(byId.values())
      .sort((first: ReadRecord, second: ReadRecord): number => {
        return (
          (second.createdAt ? new Date(second.createdAt).getTime() : 0) -
          (first.createdAt ? new Date(first.createdAt).getTime() : 0)
        );
      })
      .map((record: ReadRecord): MonitorSeriesOpenRecordJSON => {
        return {
          _id: record.id,
          number: record.number,
          fingerprints: record.fingerprints,
        };
      });
  }
}
