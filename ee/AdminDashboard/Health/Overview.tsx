import PageMap from "@oneuptime/admin-dashboard/Utils/PageMap";
import StatTilesSkeleton from "Common/UI/Components/Skeleton/StatTilesSkeleton";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import RouteMap, { RouteUtil } from "@oneuptime/admin-dashboard/Utils/RouteMap";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { Green, Red } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import HealthLicenseRequired, {
  HealthRequestError,
  toHealthRequestError,
} from "./HealthLicenseRequired";
import { formatInline, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

interface HealthStatus {
  text: string;
  color: Color;
}

interface HealthTile {
  key: string;
  title: string;
  route: Route;
  status: HealthStatus;
  secondary: string;
}

interface Shortcut {
  title: string;
  description: string;
  icon: IconProp;
  route: Route;
}

const toNumberOrNull: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (value === null || value === undefined) {
    return null;
  }

  const parsed: number = Number(value);
  return isNaN(parsed) ? null : parsed;
};

const bytesToReadable: (value: unknown) => string = (
  value: unknown,
): string => {
  const bytes: number | null = toNumberOrNull(value);

  if (bytes === null) {
    return EMPTY_VALUE_MARK;
  }
  if (bytes === 0) {
    return "0\u00A0B";
  }

  const units: Array<string> = ["B", "KB", "MB", "GB", "TB", "PB"];
  const exponent: number = Math.min(
    Math.floor(Math.log(bytes) / Math.log(1024)),
    units.length - 1,
  );
  const scaled: number = bytes / Math.pow(1024, exponent);
  const decimals: number = scaled >= 10 || exponent === 0 ? 0 : 1;

  // The figure held to its unit by a no-break space (#8720).
  return `${scaled.toFixed(decimals)}\u00A0${units[exponent]}`;
};

const asObject: (value: unknown) => JSONObject = (
  value: unknown,
): JSONObject => {
  return (value || {}) as JSONObject;
};

// A datastore is either reachable (green) or it is not (red) — nothing in between.
const datastoreStatus: (connected: boolean) => HealthStatus = (
  connected: boolean,
): HealthStatus => {
  return connected
    ? { text: "Operational", color: Green }
    : { text: "Unreachable", color: Red };
};

const route: (page: PageMap) => Route = (page: PageMap): Route => {
  return RouteUtil.populateRouteParams(RouteMap[page] as Route);
};

const HealthOverview: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [data, setData] = useState<JSONObject | null>(null);
  const [isInitialLoading, setIsInitialLoading] = useState<boolean>(true);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [error, setError] = useState<HealthRequestError | null>(null);

  const loadOverview: () => Promise<void> = async (): Promise<void> => {
    setError(null);

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/admin/health/overview",
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setData(response.data);
    } catch (err) {
      setError(toHealthRequestError(err));
    } finally {
      setIsInitialLoading(false);
      setIsRefreshing(false);
    }
  };

  useEffect(() => {
    loadOverview().catch(() => {
      // handled via setError
    });
  }, []);

  if (isInitialLoading && !data) {
    return <StatTilesSkeleton />;
  }

  const summary: JSONObject = asObject(data?.["summary"]);
  const postgres: JSONObject = asObject(summary["postgres"]);
  const clickhouse: JSONObject = asObject(summary["clickhouse"]);
  const redis: JSONObject = asObject(summary["redis"]);
  const queues: JSONObject = asObject(summary["queues"]);

  const postgresConnected: boolean = Boolean(postgres["connected"]);
  const clickhouseConnected: boolean = Boolean(clickhouse["connected"]);
  const redisConnected: boolean = Boolean(redis["connected"]);

  const totalQueues: number = toNumberOrNull(queues["totalQueues"]) || 0;
  const healthyQueues: number = toNumberOrNull(queues["healthyQueues"]) || 0;
  const failingQueues: number = toNumberOrNull(queues["failingQueues"]) || 0;
  const unavailableQueues: number =
    toNumberOrNull(queues["unavailableQueues"]) || 0;
  // Queues no server takes jobs from, or whose scheduled jobs are overdue (#12927).
  const withoutWorkersQueues: number =
    toNumberOrNull(queues["withoutWorkersQueues"]) || 0;
  const overdueQueues: number = toNumberOrNull(queues["overdueQueues"]) || 0;
  const workersUnknownQueues: number =
    toNumberOrNull(queues["workersUnknownQueues"]) || 0;
  const failedJobs: number = toNumberOrNull(queues["failedJobs"]) || 0;

  let queueStatus: HealthStatus;
  if (unavailableQueues > 0) {
    queueStatus = { text: "Degraded", color: Red };
  } else if (withoutWorkersQueues > 0) {
    queueStatus = {
      text: translator.translatePlural(
        {
          one: "{{count}} without workers",
          other: "{{count}} without workers",
        },
        withoutWorkersQueues,
      ),
      color: Red,
    };
  } else if (overdueQueues > 0) {
    queueStatus = {
      text: translator.translatePlural(
        {
          one: "{{count}} behind schedule",
          other: "{{count}} behind schedule",
        },
        overdueQueues,
      ),
      color: Red,
    };
  } else if (failingQueues > 0) {
    queueStatus = {
      text: translator.translatePlural(
        { one: "{{count}} failing", other: "{{count}} failing" },
        failingQueues,
      ),
      color: Red,
    };
  } else {
    queueStatus = { text: "Healthy", color: Green };
  }

  const redisMax: number | null = toNumberOrNull(redis["maxMemoryInBytes"]);

  const healthTiles: Array<HealthTile> = [
    {
      key: "postgres",
      title: "PostgreSQL",
      route: route(PageMap.HEALTH_POSTGRES),
      status: datastoreStatus(postgresConnected),
      secondary: postgresConnected
        ? translator.translateTemplate("Database {{size}}", {
            size: bytesToReadable(postgres["databaseSizeInBytes"]),
          })
        : (translator.translateText(
            "Not reachable from this instance",
          ) as string),
    },
    {
      key: "clickhouse",
      title: "ClickHouse",
      route: route(PageMap.HEALTH_CLICKHOUSE),
      status: datastoreStatus(clickhouseConnected),
      secondary: clickhouseConnected
        ? (translator.translateText("Capacity, tables & cluster") as string)
        : (translator.translateText(
            "Not reachable from this instance",
          ) as string),
    },
    {
      key: "redis",
      title: "Valkey",
      route: route(PageMap.HEALTH_REDIS),
      status: datastoreStatus(redisConnected),
      secondary: redisConnected
        ? translator.translateTemplate("Memory {{size}}", {
            size: redisMax
              ? `${bytesToReadable(redis["usedMemoryInBytes"])} / ${bytesToReadable(redisMax)}`
              : bytesToReadable(redis["usedMemoryInBytes"]),
          })
        : (translator.translateText(
            "Not reachable from this instance",
          ) as string),
    },
    {
      key: "queues",
      title: "Background queues",
      route: route(PageMap.HEALTH_QUEUES),
      status: queueStatus,
      secondary:
        totalQueues > 0
          ? formatInline(
              [
                translator.translatePlural(
                  {
                    one: "{{healthy}}/{{count}} queue healthy",
                    other: "{{healthy}}/{{count}} queues healthy",
                  },
                  totalQueues,
                  { healthy: translator.formatNumber(healthyQueues) },
                ),
                ...(failedJobs > 0
                  ? [
                      translator.translatePlural(
                        {
                          one: "{{count}} failed job",
                          other: "{{count}} failed jobs",
                        },
                        failedJobs,
                      ),
                    ]
                  : []),
                // Where Valkey would not say who works the queues (#12927).
                ...(workersUnknownQueues > 0
                  ? [translator.translateText("Workers unknown") as string]
                  : []),
              ],
              translator,
            )
          : (translator.translateText("Worker backlog & failures") as string),
    },
  ];

  const shortcuts: Array<Shortcut> = [
    {
      title: "Query Console",
      description:
        "Run read-only queries against Postgres, ClickHouse and Valkey.",
      icon: IconProp.Terminal,
      route: route(PageMap.HEALTH_QUERY),
    },
    {
      title: "Diagnostic Logs",
      description: "Recent application and datastore diagnostic output.",
      icon: IconProp.List,
      route: route(PageMap.HEALTH_LOGS),
    },
    {
      title: "Telemetry",
      description:
        "Log, metric and trace ingestion rate — per signal and per project.",
      icon: IconProp.ChartBar,
      route: route(PageMap.HEALTH_TELEMETRY),
    },
  ];

  // A 402 means the license, not the datastore: say so instead of the data.
  if (error?.isLicenseRequired) {
    return <HealthLicenseRequired />;
  }

  return (
    <div>
      {error ? (
        <Alert type={AlertType.DANGER} title={error.message} className="mb-5" />
      ) : (
        <></>
      )}

      <Card
        title="Cluster health"
        description="At-a-glance reachability of every datastore plus the background-queue workers. Select a subsystem to drill into its detail."
        buttons={[
          {
            title: "Refresh",
            icon: IconProp.Refresh,
            buttonStyle: ButtonStyleType.NORMAL,
            isLoading: isRefreshing,
            onClick: () => {
              setIsRefreshing(true);
              loadOverview().catch(() => {
                // handled via setError
              });
            },
          },
        ]}
      >
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
          {healthTiles.map((tile: HealthTile): ReactElement => {
            return (
              <Link
                key={tile.key}
                to={tile.route}
                className="block rounded-lg border border-gray-200 bg-white p-4 transition-shadow hover:shadow-md"
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="text-sm font-semibold text-gray-900">
                    {tile.title}
                  </div>
                  <Statusbubble
                    text={tile.status.text}
                    color={tile.status.color}
                    shouldAnimate={false}
                  />
                </div>
                <div className="mt-2 text-xs text-gray-500">
                  {tile.secondary}
                </div>
              </Link>
            );
          })}
        </div>
      </Card>

      <Card
        title="Explore"
        description="Jump to the enterprise diagnostics and tooling for this instance. ClickHouse capacity, the instance log, probes, migrations and the support bundle are listed below."
      >
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {shortcuts.map((shortcut: Shortcut): ReactElement => {
            return (
              <Link
                key={shortcut.title}
                to={shortcut.route}
                className="group flex items-start gap-3 rounded-lg border border-gray-200 bg-white p-4 transition-shadow hover:shadow-md"
              >
                <div className="flex h-9 w-9 flex-shrink-0 items-center justify-center rounded-lg bg-indigo-50 text-indigo-600 ring-1 ring-inset ring-indigo-100">
                  <Icon
                    icon={shortcut.icon}
                    size={SizeProp.Regular}
                    className="h-5 w-5"
                  />
                </div>
                <div className="min-w-0">
                  <div className="flex items-center gap-1 text-sm font-semibold text-gray-900">
                    {shortcut.title}
                    <Icon
                      icon={IconProp.ChevronRight}
                      size={SizeProp.Small}
                      className="h-3.5 w-3.5 text-gray-400 transition-transform group-hover:translate-x-0.5"
                    />
                  </div>
                  <div className="mt-1 text-xs text-gray-500">
                    {shortcut.description}
                  </div>
                </div>
              </Link>
            );
          })}
        </div>
      </Card>
    </div>
  );
};

/*
 * The Enterprise part of the Health landing page. The core page renders it
 * above the Community sections (ClickHouse capacity and the tools available on
 * every edition), inside the Health layout.
 */
export default HealthOverview;
