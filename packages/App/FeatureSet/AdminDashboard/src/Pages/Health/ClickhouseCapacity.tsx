import URL from "Common/Types/API/URL";
import CapacityTrend from "./CapacityTrend";
import InstanceCapacityUtil from "Common/Types/InstanceCapacity/InstanceCapacity";
import {
  InstanceCapacityForecast,
  InstanceCapacityTrendPoint,
  parseInstanceCapacityForecast,
  parseInstanceCapacityTrend,
} from "Common/Types/InstanceCapacity/InstanceCapacityForecast";
import StatTilesSkeleton from "Common/UI/Components/Skeleton/StatTilesSkeleton";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { Green, Red } from "Common/Types/BrandColors";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ResourceUsageBar from "Common/UI/Components/ResourceUsageBar/ResourceUsageBar";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import {
  formatInline,
  formatList,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import {
  formatReaderFigure,
  getReaderNumberLocale,
} from "Common/Types/DateLanguage";
import TableEmptyValue, {
  getValueOrQuietDash,
} from "Common/UI/Components/Table/TableEmptyValue";

const asArray: (value: unknown) => JSONArray = (value: unknown): JSONArray => {
  return (value || []) as JSONArray;
};

const asObject: (value: unknown) => JSONObject = (
  value: unknown,
): JSONObject => {
  return (value || {}) as JSONObject;
};

const toNumberOrNull: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (value === null || value === undefined) {
    return null;
  }

  const parsed: number = Number(value);
  return isNaN(parsed) ? null : parsed;
};

const formatNumber: (value: unknown) => string = (value: unknown): string => {
  const parsed: number | null = toNumberOrNull(value);
  return parsed === null
    ? EMPTY_VALUE_MARK
    : parsed.toLocaleString(getReaderNumberLocale());
};

const bytesToReadable: (value: unknown) => string = (
  value: unknown,
): string => {
  const bytes: number | null = toNumberOrNull(value);

  if (bytes === null) {
    return EMPTY_VALUE_MARK;
  }
  if (bytes === 0) {
    return `${formatReaderFigure(0, { decimals: 0 })}\u00A0B`;
  }

  const units: Array<string> = ["B", "KB", "MB", "GB", "TB", "PB"];
  const exponent: number = Math.min(
    Math.floor(Math.log(bytes) / Math.log(1024)),
    units.length - 1,
  );
  const scaled: number = bytes / Math.pow(1024, exponent);
  const decimals: number = scaled >= 10 || exponent === 0 ? 0 : 1;

  // The figure held to its unit by a no-break space (#8720).
  return `${formatReaderFigure(scaled, { decimals: decimals })}\u00A0${units[exponent]}`;
};

const ClickhouseCapacity: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [data, setData] = useState<JSONObject | null>(null);
  const [isInitialLoading, setIsInitialLoading] = useState<boolean>(true);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [error, setError] = useState<string>("");

  /*
   * The local tables' columns as wide as a person makes them (Common's
   * Table/ColumnResize): a host or a table's name gives way, a size or a
   * count never.
   */
  const localTableColumns: ResizableColumns = useResizableColumns({
    tableKey: "admin-clickhouse-local-tables-table",
    columns: [
      { id: "shard", cellNumber: 1 },
      { id: "host", cellNumber: 2 },
      { id: "localTable", cellNumber: 3 },
      { id: "data", cellNumber: 4 },
      { id: "rows", cellNumber: 5 },
      { id: "activeParts", cellNumber: 6 },
    ],
  });

  const loadCapacity: () => Promise<void> = async (): Promise<void> => {
    setError("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/admin/health/clickhouse-capacity",
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setData(response.data);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsInitialLoading(false);
      setIsRefreshing(false);
    }
  };

  useEffect(() => {
    loadCapacity().catch(() => {
      // handled via setError
    });
  }, []);

  if (isInitialLoading && !data) {
    return <StatTilesSkeleton />;
  }

  const connected: boolean = Boolean(data?.["connected"]);
  const diskByNode: JSONArray = asArray(data?.["diskByNode"]);
  // The replicas that did not answer, whose disks are not shown (#12759).
  const unansweredReplicas: Array<string> = asArray(
    data?.["unansweredReplicas"],
  )
    .map((value: unknown): string => {
      return String(value || "");
    })
    .filter(Boolean);
  const localTableSizes: JSONArray = asArray(data?.["localTableSizesByShard"]);

  const diskTotal: number | null = toNumberOrNull(data?.["diskTotalInBytes"]);
  const diskFree: number | null = toNumberOrNull(data?.["diskFreeInBytes"]);
  const diskUsed: number | null =
    diskTotal !== null && diskFree !== null ? diskTotal - diskFree : null;
  const diskPercent: number | null =
    diskTotal !== null && diskTotal > 0 && diskUsed !== null
      ? (diskUsed / diskTotal) * 100
      : null;

  const renderDiskBars: () => ReactElement = (): ReactElement => {
    const bars: Array<ReactElement> = [];
    const diskTitle: string = translator.translateText(
      "ClickHouse disk",
    ) as string;

    diskByNode.forEach((value: unknown, index: number): void => {
      const node: JSONObject = asObject(value);
      const total: number | null = toNumberOrNull(node["totalInBytes"]);
      const free: number | null = toNumberOrNull(node["freeInBytes"]);
      const used: number | null =
        total !== null && free !== null ? total - free : null;
      const percent: number | null =
        total !== null && total > 0 && used !== null
          ? (used / total) * 100
          : null;

      if (percent === null) {
        return;
      }

      const shard: number | null = toNumberOrNull(node["shardNum"]);
      const host: string = String(node["host"] || "");
      const diskName: string = String(node["diskName"] || "");
      const labels: Array<string> = [];

      if (shard !== null) {
        labels.push(
          translator.translateTemplate("Shard {{shard}}", {
            shard: translator.formatNumber(shard),
          }),
        );
      }
      if (host) {
        labels.push(host);
      }
      if (diskName) {
        labels.push(diskName);
      }

      // When it fills, and its last 30 days (#12799); left out where unread.
      const forecast: InstanceCapacityForecast | null =
        parseInstanceCapacityForecast(node["forecast"]);
      const trend: Array<InstanceCapacityTrendPoint> =
        parseInstanceCapacityTrend(node["trend"]) || [];
      const forecastSentence: string | null =
        InstanceCapacityUtil.getForecastSentence({
          forecast: forecast,
          isDisk: true,
          totalBytes: total,
          translator: translator,
        });

      bars.push(
        <div key={`clickhouse-disk-${index}`} className="space-y-2">
          <ResourceUsageBar
            label={formatInline([diskTitle, ...labels], translator)}
            value={percent}
            valueLabel={formatReaderFigure(percent, {
              decimals: 0,
              isPercent: true,
            })}
            secondaryLabel={`${bytesToReadable(used)} / ${bytesToReadable(
              total,
            )}`}
          />
          {trend.length > 0 || forecastSentence ? (
            <div
              className="flex flex-wrap items-start gap-x-4 gap-y-1"
              data-testid="clickhouse-disk-outlook"
            >
              {trend.length > 0 ? (
                <CapacityTrend
                  points={trend}
                  formatValue={(value: number): string => {
                    return InstanceCapacityUtil.formatBytes(value, translator);
                  }}
                  formatPercent={(share: number): string => {
                    return InstanceCapacityUtil.formatPercent(
                      share,
                      translator,
                    );
                  }}
                />
              ) : (
                <></>
              )}
              {forecastSentence ? (
                <p
                  className="min-w-0 flex-1 text-sm text-gray-700"
                  data-testid="clickhouse-disk-forecast"
                >
                  {forecastSentence}
                </p>
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}
        </div>,
      );
    });

    if (bars.length > 0) {
      return <>{bars}</>;
    }

    if (diskPercent !== null) {
      return (
        <ResourceUsageBar
          label={diskTitle}
          value={diskPercent}
          valueLabel={formatReaderFigure(diskPercent, {
            decimals: 0,
            isPercent: true,
          })}
          secondaryLabel={`${bytesToReadable(diskUsed)} / ${bytesToReadable(
            diskTotal,
          )}`}
        />
      );
    }

    return <></>;
  };

  // The local tables' column titles, each for its header and its resize handle.
  const shardTitle: string = translator.translateText("Shard") as string;
  const hostTitle: string = translator.translateText("Host") as string;
  const localTableTitle: string = translator.translateText(
    "Local table",
  ) as string;
  const dataTitle: string = translator.translateText("Data") as string;
  const rowsTitle: string = translator.translateText("Rows") as string;
  const activePartsTitle: string = translator.translateText(
    "Active parts",
  ) as string;

  const renderStat: (label: string, value: string) => ReactElement = (
    label: string,
    value: string,
  ): ReactElement => {
    return (
      <div className="rounded-lg border border-gray-200 p-3">
        <div className="text-xs text-gray-500">{label}</div>
        <div className="text-base font-semibold text-gray-900 mt-1">
          {value}
        </div>
      </div>
    );
  };

  return (
    <>
      <Card
        title="ClickHouse capacity"
        description="Disk utilization is shown per node so a full shard or replica cannot be hidden by a cluster-wide average."
        buttons={[
          {
            title: "Refresh",
            icon: IconProp.Refresh,
            buttonStyle: ButtonStyleType.NORMAL,
            isLoading: isRefreshing,
            onClick: () => {
              setIsRefreshing(true);
              loadCapacity().catch(() => {
                // handled via setError
              });
            },
          },
        ]}
      >
        <div>
          {error ? (
            <Alert type={AlertType.DANGER} title={error} className="mb-4" />
          ) : (
            <></>
          )}

          <div className="space-y-5">
            <div className="flex items-center justify-between">
              <div className="text-sm text-gray-600">
                {connected
                  ? translator.translateText(
                      "ClickHouse is reachable from this instance.",
                    )
                  : translator.translateText(
                      "ClickHouse is not reachable from this instance.",
                    )}
              </div>
              <Statusbubble
                text={connected ? "Connected" : "Unreachable"}
                color={connected ? Green : Red}
                shouldAnimate={connected}
              />
            </div>

            {connected ? (
              <>
                {unansweredReplicas.length > 0 ? (
                  <Alert
                    type={AlertType.WARNING}
                    dataTestId="clickhouse-unanswered-replicas"
                    title={translator.translateTemplate(
                      "No answer from {{replicas}}, so the disks there are not shown.",
                      { replicas: formatList(unansweredReplicas, translator) },
                    )}
                  />
                ) : (
                  <></>
                )}

                <div className="space-y-4">{renderDiskBars()}</div>

                <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                  {renderStat(
                    translator.translateText("ClickHouse data") as string,
                    bytesToReadable(data?.["dataSizeInBytes"]),
                  )}
                  {renderStat(
                    translator.translateText("Disk used") as string,
                    bytesToReadable(diskUsed),
                  )}
                  {renderStat(
                    translator.translateText("Disk total") as string,
                    bytesToReadable(diskTotal),
                  )}
                  {/*
                   * Telemetry ClickHouse should have deleted at least two
                   * days ago, on every disk (#12779): what makes a disk
                   * fill faster than the retention settings allow.
                   */}
                  {renderStat(
                    translator.translateText("Past retention") as string,
                    bytesToReadable(data?.["pastRetentionInBytes"]),
                  )}
                </div>
              </>
            ) : (
              <></>
            )}
          </div>
        </div>
      </Card>

      <Card
        title="Local table sizes by shard"
        description="Physical local-table data stored on each ClickHouse shard. Replicas can legitimately report the same shard data on different hosts."
      >
        {localTableSizes.length > 0 ? (
          <div className="overflow-x-auto">
            {localTableColumns.styles}
            <table
              className={`${localTableColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200`}
              {...localTableColumns.tableAttributes}
            >
              <thead>
                <tr className="text-left text-xs font-medium text-gray-500 uppercase tracking-wider">
                  <ResizableHeaderCell
                    className="pb-2 pr-4"
                    resize={localTableColumns.getResize(
                      "shard",
                      shardTitle,
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span>{shardTitle}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="pb-2 px-4"
                    resize={localTableColumns.getResize(
                      "host",
                      hostTitle,
                      ColumnWidthKind.Text,
                    )}
                  >
                    <span>{hostTitle}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="pb-2 px-4"
                    resize={localTableColumns.getResize(
                      "localTable",
                      localTableTitle,
                      ColumnWidthKind.Text,
                    )}
                  >
                    <span>{localTableTitle}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="pb-2 px-4 text-right"
                    resize={localTableColumns.getResize(
                      "data",
                      dataTitle,
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span>{dataTitle}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="pb-2 px-4 text-right"
                    resize={localTableColumns.getResize(
                      "rows",
                      rowsTitle,
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span>{rowsTitle}</span>
                  </ResizableHeaderCell>
                  <ResizableHeaderCell
                    className="pb-2 pl-4 text-right"
                    resize={localTableColumns.getResize(
                      "activeParts",
                      activePartsTitle,
                      ColumnWidthKind.Whole,
                    )}
                  >
                    <span>{activePartsTitle}</span>
                  </ResizableHeaderCell>
                </tr>
              </thead>
              <tbody className="divide-y divide-gray-100">
                {localTableSizes.map(
                  (value: unknown, index: number): ReactElement => {
                    const table: JSONObject = asObject(value);
                    return (
                      <tr key={`clickhouse-local-table-${index}`}>
                        <td className="py-2 pr-4 text-sm text-gray-700 tabular-nums">
                          {getValueOrQuietDash(formatNumber(table["shardNum"]))}
                        </td>
                        <td className="py-2 px-4 text-sm text-gray-600 font-mono whitespace-nowrap">
                          {String(table["host"] || "") || <TableEmptyValue />}
                        </td>
                        <td className="py-2 px-4 text-sm text-gray-900 font-mono whitespace-nowrap">
                          {String(table["tableName"] || "") || (
                            <TableEmptyValue />
                          )}
                        </td>
                        <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums whitespace-nowrap">
                          {getValueOrQuietDash(
                            bytesToReadable(table["sizeInBytes"]),
                          )}
                        </td>
                        <td className="py-2 px-4 text-sm text-right text-gray-700 tabular-nums">
                          {getValueOrQuietDash(formatNumber(table["rowCount"]))}
                        </td>
                        <td className="py-2 pl-4 text-sm text-right text-gray-700 tabular-nums">
                          {getValueOrQuietDash(
                            formatNumber(table["partCount"]),
                          )}
                        </td>
                      </tr>
                    );
                  },
                )}
              </tbody>
            </table>
          </div>
        ) : (
          <div className="text-sm text-gray-500">
            {translator.translateText(
              "No local ClickHouse table sizes were reported.",
            )}
          </div>
        )}
      </Card>
    </>
  );
};

export default ClickhouseCapacity;
