import URL from "Common/Types/API/URL";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import {
  formatReaderFigure,
  formatReaderNumber,
} from "Common/Types/DateLanguage";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { Green, Red } from "Common/Types/BrandColors";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ResourceUsageBar from "Common/UI/Components/ResourceUsageBar/ResourceUsageBar";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import {
  MetricInfo,
  MetricInfoTip,
  MetricInfoWrap,
} from "./HealthMetricTooltip";
import HealthLicenseRequired, {
  HealthRequestError,
  toHealthRequestError,
} from "./HealthLicenseRequired";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey } from "Common/Types/Translator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

const toNumberOrNull: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (value === null || value === undefined) {
    return null;
  }

  const parsed: number = Number(value);
  return isNaN(parsed) ? null : parsed;
};

const bytesToReadable: (value: number | null) => string = (
  value: number | null,
): string => {
  if (value === null || isNaN(value)) {
    return EMPTY_VALUE_MARK;
  }
  if (value === 0) {
    return `${formatReaderFigure(0, { decimals: 0 })}\u00A0B`;
  }

  const units: Array<string> = ["B", "KB", "MB", "GB", "TB", "PB"];
  const exponent: number = Math.min(
    Math.floor(Math.log(value) / Math.log(1024)),
    units.length - 1,
  );
  const scaled: number = value / Math.pow(1024, exponent);
  const decimals: number = scaled >= 10 || exponent === 0 ? 0 : 1;

  // The figure held to its unit by a no-break space (#8720).
  return `${formatReaderFigure(scaled, { decimals: decimals })}\u00A0${units[exponent]}`;
};

/*
 * Plain-language explanations for the Redis signals on this card. Kept in one
 * place so the copy is easy to review; each entry drives an info tooltip.
 */
type MetricInfoKey =
  | "overallStatus"
  | "memoryUtilization"
  | "memoryUsed"
  | "memoryLimit"
  | "evictionPolicy"
  | "connections"
  | "blockedClients"
  | "evictedKeys"
  | "rejectedConnections"
  | "persistence";

const METRIC_INFO: Record<MetricInfoKey, MetricInfo> = {
  overallStatus: {
    title: "Overall status",
    body: translationKey(
      "Valkey backs OneUptime's caching; background jobs are kept in PostgreSQL, not in Valkey. This card tracks reachability: Connected means this instance can reach Valkey; Unreachable means it can't, which stalls cache reads. There is no partial state here — it's a binary reachability check, not a degraded/healthy scale.",
    ),
  },
  memoryUtilization: {
    title: "Valkey memory utilization",
    body: translationKey(
      "Used memory as a share of Valkey's configured maxmemory. As this approaches 100%, Valkey begins evicting keys per its eviction policy (or rejecting writes if no policy is set). If maxmemory is unset, no percentage can be shown.",
    ),
  },
  memoryUsed: {
    title: "Memory used",
    body: translationKey(
      "Total memory Valkey currently holds — cached data plus its own bookkeeping overhead (used_memory from INFO).",
    ),
  },
  memoryLimit: {
    title: "Memory limit",
    body: translationKey(
      "The maxmemory ceiling Valkey will use before it starts evicting keys or rejecting writes. 'Not configured' means Valkey can grow until the host itself runs out of memory.",
    ),
  },
  evictionPolicy: {
    title: "Eviction policy",
    body: translationKey(
      "What Valkey does at the memory limit. Any allkeys-* or volatile-* policy discards keys to make room, silently losing cached data. 'noeviction' instead rejects writes outright, so writes to the cache start failing.",
    ),
  },
  connections: {
    title: "Client connections",
    body: translationKey(
      "Clients connected right now against the maxclients limit. Valkey refuses new connections once maxclients is reached, which stalls every OneUptime process that needs the cache.",
    ),
  },
  blockedClients: {
    title: "Blocked clients",
    body: translationKey(
      "Clients parked in a blocking command such as BLPOP. OneUptime's background jobs wait for work in PostgreSQL, not in Valkey, so a number that stays above zero suggests commands that are not completing.",
    ),
  },
  evictedKeys: {
    title: "Keys evicted",
    body: translationKey(
      "Keys Valkey has discarded since it last restarted because it hit its memory limit. Any non-zero value means cached data was lost. This counter only resets when Valkey restarts.",
    ),
  },
  rejectedConnections: {
    title: "Rejected connections",
    body: translationKey(
      "Connection attempts Valkey turned away since it last restarted, because maxclients was already reached. Any non-zero value means some part of OneUptime could not reach Valkey.",
    ),
  },
  persistence: {
    title: "Persistence",
    body: translationKey(
      "Whether Valkey's last write to disk succeeded. When this is failing, Valkey still serves from memory but everything since the last good write is lost on restart — usually a full disk or a permissions problem on the data directory.",
    ),
  },
};

const RedisHealth: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [data, setData] = useState<JSONObject | null>(null);
  const [isInitialLoading, setIsInitialLoading] = useState<boolean>(true);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [error, setError] = useState<HealthRequestError | null>(null);

  const loadRedisHealth: () => Promise<void> = async (): Promise<void> => {
    setError(null);

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/admin/health/redis",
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
    loadRedisHealth().catch(() => {
      // handled via setError
    });
  }, []);

  const connected: boolean = Boolean(data?.["connected"]);
  const usedMemory: number | null = toNumberOrNull(data?.["usedMemoryInBytes"]);
  const maxMemory: number | null = toNumberOrNull(data?.["maxMemoryInBytes"]);
  const memoryPercent: number | null =
    maxMemory !== null && maxMemory > 0 && usedMemory !== null
      ? (usedMemory / maxMemory) * 100
      : null;
  const connectedClients: number | null = toNumberOrNull(
    data?.["connectedClients"],
  );
  const maxClients: number | null = toNumberOrNull(data?.["maxClients"]);
  const connectionPercent: number | null =
    maxClients !== null && maxClients > 0 && connectedClients !== null
      ? (connectedClients / maxClients) * 100
      : null;
  const evictedKeys: number | null = toNumberOrNull(data?.["evictedKeys"]);
  const rejectedConnections: number | null = toNumberOrNull(
    data?.["rejectedConnections"],
  );
  const isAofEnabled: boolean = Boolean(data?.["aofEnabled"]);
  const rdbStatus: string = String(data?.["rdbLastBgsaveStatus"] || "unknown");
  const aofWriteStatus: string = String(
    data?.["aofLastWriteStatus"] || "unknown",
  );

  /*
   * "unknown" means the field was missing from INFO, not that a write failed, so
   * it must not read as a failure on the card.
   */
  const isStatusFailing: (status: string) => boolean = (
    status: string,
  ): boolean => {
    return status !== "ok" && status !== "unknown";
  };
  const isPersistenceFailing: boolean =
    isStatusFailing(rdbStatus) ||
    (isAofEnabled && isStatusFailing(aofWriteStatus));
  const persistenceLabel: string = isPersistenceFailing
    ? "Failing"
    : isAofEnabled
      ? `RDB ${rdbStatus} · AOF ${aofWriteStatus}`
      : `RDB ${rdbStatus}`;

  const renderStat: (
    label: string,
    value: string,
    info: MetricInfo,
    isBad?: boolean,
  ) => ReactElement = (
    label: string,
    value: string,
    info: MetricInfo,
    isBad?: boolean,
  ): ReactElement => {
    return (
      <div className="rounded-lg border border-gray-200 p-3">
        <div className="text-xs text-gray-500 flex items-center">
          {label}
          <MetricInfoTip info={info} />
        </div>
        <div
          className={`text-base font-semibold mt-1 ${
            isBad ? "text-red-600" : "text-gray-900"
          }`}
        >
          {value}
        </div>
      </div>
    );
  };

  // A 402 means the license, not the datastore: say so instead of the data.
  if (error?.isLicenseRequired) {
    return <HealthLicenseRequired />;
  }

  return (
    <Card
      title="Valkey capacity"
      description="Connectivity, memory and connection utilization, key eviction and persistence status for the Valkey backing this instance."
      buttons={[
        {
          title: "Refresh",
          icon: IconProp.Refresh,
          buttonStyle: ButtonStyleType.NORMAL,
          isLoading: isRefreshing,
          onClick: () => {
            setIsRefreshing(true);
            loadRedisHealth().catch(() => {
              // handled via setError
            });
          },
        },
      ]}
    >
      <div>
        {error ? (
          <Alert
            type={AlertType.DANGER}
            title={error.message}
            className="mb-4"
          />
        ) : (
          <></>
        )}

        {isInitialLoading && !data ? (
          <DetailListSkeleton fields={4} />
        ) : data?.["configured"] === false ? (
          <div className="text-sm text-gray-600">
            {translator.translateText("This OneUptime runs without Valkey.")}
          </div>
        ) : (
          <div className="space-y-5">
            <div className="flex items-center justify-between">
              <div className="text-sm text-gray-600">
                {connected
                  ? translator.translateText(
                      "Valkey is reachable from this instance.",
                    )
                  : translator.translateText(
                      "Valkey is not reachable from this instance.",
                    )}
              </div>
              <MetricInfoWrap info={METRIC_INFO.overallStatus}>
                <span className="inline-flex cursor-help">
                  <Statusbubble
                    text={connected ? "Connected" : "Unreachable"}
                    color={connected ? Green : Red}
                    shouldAnimate={connected}
                  />
                </span>
              </MetricInfoWrap>
            </div>

            {connected ? (
              <>
                {memoryPercent !== null ? (
                  <MetricInfoWrap info={METRIC_INFO.memoryUtilization}>
                    <div className="cursor-help">
                      <ResourceUsageBar
                        label="Valkey memory"
                        value={memoryPercent}
                        valueLabel={formatReaderFigure(memoryPercent, {
                          decimals: 0,
                          isPercent: true,
                        })}
                        secondaryLabel={`${bytesToReadable(
                          usedMemory,
                        )} / ${bytesToReadable(maxMemory)}`}
                      />
                    </div>
                  </MetricInfoWrap>
                ) : (
                  <Alert
                    type={AlertType.INFO}
                    title="Valkey maxmemory is not configured, so a memory utilization percentage is unavailable."
                  />
                )}

                {connectionPercent !== null ? (
                  <MetricInfoWrap info={METRIC_INFO.connections}>
                    <div className="cursor-help">
                      <ResourceUsageBar
                        label="Valkey connections"
                        value={connectionPercent}
                        valueLabel={formatReaderFigure(connectionPercent, {
                          decimals: 0,
                          isPercent: true,
                        })}
                        secondaryLabel={`${connectedClients} / ${maxClients} clients`}
                      />
                    </div>
                  </MetricInfoWrap>
                ) : (
                  <></>
                )}

                <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                  {renderStat(
                    "Memory used",
                    bytesToReadable(usedMemory),
                    METRIC_INFO.memoryUsed,
                  )}
                  {renderStat(
                    "Memory limit",
                    maxMemory !== null && maxMemory > 0
                      ? bytesToReadable(maxMemory)
                      : "Not configured",
                    METRIC_INFO.memoryLimit,
                  )}
                  {renderStat(
                    "Eviction policy",
                    String(data?.["maxMemoryPolicy"] || EMPTY_VALUE_MARK),
                    METRIC_INFO.evictionPolicy,
                  )}
                  {renderStat(
                    "Blocked clients",
                    data?.["blockedClients"] === null ||
                      data?.["blockedClients"] === undefined
                      ? EMPTY_VALUE_MARK
                      : String(data["blockedClients"]),
                    METRIC_INFO.blockedClients,
                  )}
                  {renderStat(
                    "Keys evicted",
                    evictedKeys === null
                      ? EMPTY_VALUE_MARK
                      : formatReaderNumber(evictedKeys),
                    METRIC_INFO.evictedKeys,
                    evictedKeys !== null && evictedKeys > 0,
                  )}
                  {renderStat(
                    "Rejected connections",
                    rejectedConnections === null
                      ? EMPTY_VALUE_MARK
                      : formatReaderNumber(rejectedConnections),
                    METRIC_INFO.rejectedConnections,
                    rejectedConnections !== null && rejectedConnections > 0,
                  )}
                  {renderStat(
                    "Persistence",
                    persistenceLabel,
                    METRIC_INFO.persistence,
                    isPersistenceFailing,
                  )}
                </div>
              </>
            ) : (
              <></>
            )}
          </div>
        )}
      </div>
    </Card>
  );
};

export default RedisHealth;
