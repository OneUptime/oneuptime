import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { FleetProcessSource } from "Common/Types/Fleet/FleetProcess";
import { FLEET_ROLE_TITLES, isFleetRole } from "Common/Types/Fleet/FleetRole";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import { PluralTemplate, translationKey } from "Common/Types/Translator";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Card from "Common/UI/Components/Card/Card";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import { writeReaderMoment } from "Common/UI/Utils/ReaderMoments";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * EVERY RUNNING ONEUPTIME PROCESS (#12796), on OneUptime Health > Support
 * Bundle: each process of the App image, the global probes and the global
 * Runner, with its role, its host and the release it runs, and Valkey's
 * release - what the support bundle's `runningProcesses` holds. When they
 * do not all run one release - a pod an upgrade left behind, a probe never
 * upgraded - it says so first. Its own path: /admin/health/processes is
 * OneUptime Health > Processes' read (#12763).
 */

export const FLEET_PROCESSES_API_ROUTE: string =
  "/admin/health/running-processes";

const STOPPED_REPORTING: PluralTemplate = {
  one: translationKey(
    "{{count}} process stopped reporting in the last day without shutting down",
  ),
  other: translationKey(
    "{{count}} processes stopped reporting in the last day without shutting down",
  ),
};

const asArray: (value: unknown) => JSONArray = (value: unknown): JSONArray => {
  return Array.isArray(value) ? (value as JSONArray) : [];
};

const moment: (value: unknown) => string = (value: unknown): string => {
  const date: Date = new Date(String(value || ""));

  return isNaN(date.getTime()) ? "" : writeReaderMoment(date);
};

// What the role is called, or what the process said it was.
const roleTitle: (translator: Translator, role: unknown) => string = (
  translator: Translator,
  role: unknown,
): string => {
  return isFleetRole(role)
    ? translator.translateText(FLEET_ROLE_TITLES[role]) || String(role)
    : String(role || "");
};

// "10.0.1 (5), 9.9.0 (1)": each release, and how many run it.
export const describeFleetVersions: (versions: JSONArray) => string = (
  versions: JSONArray,
): string => {
  return versions
    .map((value: unknown): string => {
      const version: JSONObject = (value || {}) as JSONObject;

      return `${String(version["version"] || "")} (${String(version["processes"] || 0)})`;
    })
    .join(", ");
};

// "Valkey 8.1.10", or "Redis 7.2.4" where a Redis server stands in.
export const describeValkeyRelease: (valkey: JSONObject) => string = (
  valkey: JSONObject,
): string => {
  const engine: string = String(valkey["engine"] || "valkey");
  const name: string =
    engine === "valkey" ? "Valkey" : engine === "redis" ? "Redis" : engine;

  return `${name} ${String(valkey["version"] || "")}`.trim();
};

const ProcessRows: FunctionComponent<{
  processes: JSONArray;
  testId: string;
  tableKey: string;
}> = (props: {
  processes: JSONArray;
  testId: string;
  tableKey: string;
}): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * Its columns as wide as a person makes them (Common's
   * Table/ColumnResize), as Fleet's: a role or a host gives way, a release
   * or a moment never.
   */
  const columns: ResizableColumns = useResizableColumns({
    tableKey: props.tableKey,
    columns: [
      { id: "process", cellNumber: 1 },
      { id: "host", cellNumber: 2 },
      { id: "version", cellNumber: 3 },
      { id: "started", cellNumber: 4 },
      { id: "lastSeen", cellNumber: 5 },
    ],
  });
  const processTitle: string = translator.translateText("Process") as string;
  const hostTitle: string = translator.translateText("Host") as string;
  const versionTitle: string = translator.translateText("Version") as string;
  const startedTitle: string = translator.translateText("Started") as string;
  const lastSeenTitle: string = translator.translateText("Last seen") as string;

  return (
    <div className="overflow-x-auto">
      {columns.styles}
      <table
        className={`${columns.getTableWidthClassName("min-w-full")} text-left text-sm`}
        {...columns.tableAttributes}
      >
        <thead>
          <tr className="border-b border-gray-200 text-xs uppercase tracking-wide text-gray-500">
            <ResizableHeaderCell
              className="py-2 pr-4 font-medium"
              resize={columns.getResize(
                "process",
                processTitle,
                ColumnWidthKind.Name,
              )}
            >
              <span>{processTitle}</span>
            </ResizableHeaderCell>
            <ResizableHeaderCell
              className="py-2 pr-4 font-medium"
              resize={columns.getResize(
                "host",
                hostTitle,
                ColumnWidthKind.Text,
              )}
            >
              <span>{hostTitle}</span>
            </ResizableHeaderCell>
            <ResizableHeaderCell
              className="py-2 pr-4 font-medium"
              resize={columns.getResize(
                "version",
                versionTitle,
                ColumnWidthKind.Whole,
              )}
            >
              <span>{versionTitle}</span>
            </ResizableHeaderCell>
            <ResizableHeaderCell
              className="py-2 pr-4 font-medium"
              resize={columns.getResize(
                "started",
                startedTitle,
                ColumnWidthKind.Whole,
              )}
            >
              <span>{startedTitle}</span>
            </ResizableHeaderCell>
            <ResizableHeaderCell
              className="py-2 font-medium"
              resize={columns.getResize(
                "lastSeen",
                lastSeenTitle,
                ColumnWidthKind.Whole,
              )}
            >
              <span>{lastSeenTitle}</span>
            </ResizableHeaderCell>
          </tr>
        </thead>
        <tbody>
          {props.processes.map(
            (value: unknown, index: number): ReactElement => {
              const fleetProcess: JSONObject = (value || {}) as JSONObject;

              return (
                <tr
                  key={`${String(fleetProcess["role"])}-${String(fleetProcess["hostname"])}-${index}`}
                  className="border-b border-gray-100 last:border-0"
                  data-testid={props.testId}
                >
                  <td className="py-2 pr-4 text-gray-900">
                    {roleTitle(translator, fleetProcess["role"])}
                  </td>
                  <td className="break-all py-2 pr-4 font-mono text-xs text-gray-700">
                    {String(fleetProcess["hostname"] || "")}
                  </td>
                  <td className="py-2 pr-4 font-mono text-xs text-gray-700">
                    {fleetProcess["version"] ? (
                      String(fleetProcess["version"])
                    ) : (
                      <TableEmptyValue isSmall={true} />
                    )}
                  </td>
                  <td className="py-2 pr-4 text-gray-500">
                    {moment(fleetProcess["startedAt"]) || <TableEmptyValue />}
                  </td>
                  <td className="py-2 text-gray-500">
                    {moment(fleetProcess["lastSeenAt"])}
                  </td>
                </tr>
              );
            },
          )}
        </tbody>
      </table>
    </div>
  );
};

const RunningProcesses: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [data, setData] = useState<JSONObject | null>(null);
  const [error, setError] = useState<string>("");

  useEffect(() => {
    const load: () => Promise<void> = async (): Promise<void> => {
      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.get<JSONObject>({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              FLEET_PROCESSES_API_ROUTE,
            ),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        setData(response.data);
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      }
    };

    load().catch(() => {
      // handled above
    });
  }, []);

  const processes: JSONArray = asArray(data?.["processes"]);
  const stopped: JSONArray = asArray(data?.["stoppedReporting"]);
  const valkey: JSONObject | null = (data?.["valkey"] as JSONObject) || null;

  return (
    <Card
      title="Running processes"
      description="Every OneUptime process that said in the last three minutes that it runs: its role, its host and the release it runs. The support bundle lists them too."
    >
      {error ? (
        <Alert
          type={AlertType.DANGER}
          title={error}
          dataTestId="fleet-processes-error"
        />
      ) : !data ? (
        <TableSkeleton columns={5} />
      ) : (
        <div>
          {data["source"] === FleetProcessSource.ThisProcess ? (
            <Alert
              type={AlertType.WARNING}
              className="mb-4"
              title="Valkey could not be read, so only the app process that answered is listed."
              dataTestId="fleet-processes-this-process-only"
            />
          ) : (
            <></>
          )}

          {data["isMixedVersions"] === true ? (
            <Alert
              type={AlertType.WARNING}
              className="mb-4"
              title={translator.translateTemplate(
                "Not every process runs the same release: {{versions}}. Upgrade or restart the processes left behind.",
                { versions: describeFleetVersions(asArray(data["versions"])) },
                { setsValuesApart: true },
              )}
              dataTestId="fleet-processes-mixed-versions"
            />
          ) : (
            <></>
          )}

          <ProcessRows
            processes={processes}
            testId="fleet-process"
            tableKey="admin-health-running-processes-table"
          />

          <p
            className="mt-4 text-sm text-gray-500"
            data-testid="fleet-processes-valkey"
          >
            {valkey?.["configured"] === false
              ? translator.translateText("This OneUptime runs without Valkey.")
              : valkey
                ? translator.translateTemplate(
                    "Valkey server: {{release}}.",
                    { release: describeValkeyRelease(valkey) },
                    { setsValuesApart: true },
                  )
                : translator.translateText(
                    "Valkey's release could not be read.",
                  )}
          </p>

          {stopped.length > 0 ? (
            <details className="mt-4">
              <summary className="cursor-pointer text-sm text-gray-700">
                {translator.translatePlural(STOPPED_REPORTING, stopped.length)}
              </summary>
              <div className="mt-2">
                <ProcessRows
                  processes={stopped}
                  testId="fleet-process-stopped"
                  tableKey="admin-health-stopped-processes-table"
                />
              </div>
            </details>
          ) : (
            <></>
          )}
        </div>
      )}
    </Card>
  );
};

export default RunningProcesses;
