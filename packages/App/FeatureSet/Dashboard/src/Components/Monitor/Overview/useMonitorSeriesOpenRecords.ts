import Alert from "Common/Models/DatabaseModels/Alert";
import Incident from "Common/Models/DatabaseModels/Incident";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import {
  MONITOR_SERIES_OPEN_RECORDS_PATH,
  MonitorSeriesOpenRecordJSON,
  MonitorSeriesOpenRecordKind,
  readMonitorSeriesOpenRecordsAnswer,
} from "Common/Types/Monitor/MonitorSeriesOpenRecords";
import ObjectID from "Common/Types/ObjectID";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import { useEffect, useState } from "react";
import { shouldAttemptRead } from "../../../Utils/OverviewSection";

// An incident or alert open for one series of a grouped monitor.
export interface MonitorSeriesOpenRecord {
  kind: MonitorSeriesOpenRecordKind;
  id: string;
  // Its number as the project writes it: "INC-12", "#12".
  number: string;
}

// A record as it was read, with the listed series it is open for.
interface ReadRecord extends MonitorSeriesOpenRecord {
  fingerprints: Array<string>;
}

type ReadOpenRecordsFunction = (data: {
  kind: MonitorSeriesOpenRecordKind;
  monitorId: ObjectID;
  fingerprints: Array<string>;
}) => Promise<Array<ReadRecord>>;

/*
 * The open records of one kind for the listed series, in one request
 * (POST /monitor/series-open-records, #12680): each with the listed series
 * it is open for - its own, or those of them a record standing for many
 * holds. Nothing is asked of a kind the reader may not read.
 */
const readOpenRecords: ReadOpenRecordsFunction = async (data: {
  kind: MonitorSeriesOpenRecordKind;
  monitorId: ObjectID;
  fingerprints: Array<string>;
}): Promise<Array<ReadRecord>> => {
  if (
    !shouldAttemptRead(
      PermissionGate.check(
        data.kind === "Incident" ? new Incident() : new Alert(),
        ModelAction.Read,
      ),
    )
  ) {
    return [];
  }

  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromString(APP_API_URL.toString())
        .addRoute(new Monitor().getCrudApiPath()!)
        .addRoute(MONITOR_SERIES_OPEN_RECORDS_PATH),
      data: {
        monitorId: data.monitorId.toString(),
        kind: data.kind,
        fingerprints: data.fingerprints,
      },
      headers: ModelAPI.getCommonHeaders(),
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  return readMonitorSeriesOpenRecordsAnswer(response.data).map(
    (record: MonitorSeriesOpenRecordJSON): ReadRecord => {
      return {
        kind: data.kind,
        id: record._id,
        number: record.number,
        fingerprints: record.fingerprints,
      };
    },
  );
};

// A kind that could not be read adds nothing; the other still shows.
const settle: (
  read: Promise<Array<ReadRecord>>,
) => Promise<Array<ReadRecord>> = async (
  read: Promise<Array<ReadRecord>>,
): Promise<Array<ReadRecord>> => {
  try {
    return await read;
  } catch {
    return [];
  }
};

/*
 * The open incidents and alerts of a grouped monitor's listed series
 * (#10062), by series fingerprint: what the Series card shows beside each
 * series. "Open" is every state before the project's first resolved state,
 * as the Open incidents & alerts card reads them. A record that stands for
 * many series (#12327) is shown beside each listed series it stands for, as
 * a series' own record is (#12680). A kind the reader may not read, or that
 * could not be read, adds nothing: the card shows its quiet dash for it.
 * Read again when the refresh token or the series change.
 */
export const useMonitorSeriesOpenRecords: (options: {
  monitorId: ObjectID;
  fingerprints: Array<string>;
  refreshToken: string;
}) => Map<string, Array<MonitorSeriesOpenRecord>> = (options: {
  monitorId: ObjectID;
  fingerprints: Array<string>;
  refreshToken: string;
}): Map<string, Array<MonitorSeriesOpenRecord>> => {
  const [records, setRecords] = useState<
    Map<string, Array<MonitorSeriesOpenRecord>>
  >(new Map<string, Array<MonitorSeriesOpenRecord>>());

  const monitorIdString: string = options.monitorId.toString();
  const fingerprintsKey: string = options.fingerprints.join(",");

  useEffect(() => {
    let cancelled: boolean = false;
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    const fingerprints: Array<string> = options.fingerprints;

    if (!projectId || fingerprints.length === 0) {
      setRecords(new Map<string, Array<MonitorSeriesOpenRecord>>());
      return;
    }

    Promise.all([
      settle(
        readOpenRecords({
          kind: "Incident",
          monitorId: options.monitorId,
          fingerprints: fingerprints,
        }),
      ),
      settle(
        readOpenRecords({
          kind: "Alert",
          monitorId: options.monitorId,
          fingerprints: fingerprints,
        }),
      ),
    ])
      .then(([incidents, alerts]: [Array<ReadRecord>, Array<ReadRecord>]) => {
        if (cancelled) {
          return;
        }

        const bySeries: Map<string, Array<MonitorSeriesOpenRecord>> = new Map<
          string,
          Array<MonitorSeriesOpenRecord>
        >();

        for (const record of [...incidents, ...alerts]) {
          if (!record.id) {
            continue;
          }

          for (const fingerprint of record.fingerprints) {
            const forSeries: Array<MonitorSeriesOpenRecord> =
              bySeries.get(fingerprint) || [];

            forSeries.push({
              kind: record.kind,
              id: record.id,
              number: record.number,
            });
            bySeries.set(fingerprint, forSeries);
          }
        }

        setRecords(bySeries);
      })
      .catch(() => {
        // settle never rejects; nothing else here can throw.
      });

    return () => {
      cancelled = true;
    };
  }, [monitorIdString, fingerprintsKey, options.refreshToken]);

  return records;
};

export default useMonitorSeriesOpenRecords;
