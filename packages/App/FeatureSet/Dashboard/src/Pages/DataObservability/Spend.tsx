import PageComponentProps from "../PageComponentProps";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import { getFigure } from "Common/UI/Components/EmptyFigure/EmptyFigure";
import AppLink from "../../Components/AppLink/AppLink";
import DataObservabilityApi from "../../Components/DataObservability/DataObservabilityApi";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import DataWarehouseJob from "Common/Models/DatabaseModels/DataWarehouseJob";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import {
  DataObservabilitySpendSummary,
  DataObservabilitySpendTable,
} from "Common/Types/DataObservability/DataObservabilityApiTypes";
import ObjectID from "Common/Types/ObjectID";
import BreakableName from "Common/UI/Components/BreakableName/BreakableName";
import Card from "Common/UI/Components/Card/Card";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { drawsItsOwnLines } from "Common/UI/Components/Table/ColumnLineText";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";
import TableEmptyValue, {
  getValueOrQuietDash,
} from "Common/UI/Components/Table/TableEmptyValue";
import {
  formatReaderFigure,
  formatReaderNumber,
} from "Common/Types/DateLanguage";

/*
 * What the project's warehouses spent over the last day: Snowflake credits
 * and BigQuery bytes billed, by team, the tables whose writes cost the
 * most, and what is spent on jobs that fail or that write only tables
 * nobody has read for 90 days. Read once an hour with each warehouse's
 * collection.
 */

// Bytes billed as a reader reads them: 1.2 TB, 340 GB.
export function formatBytesBilled(bytes: number | null | undefined): string {
  const value: number = Number(bytes) || 0;
  const units: Array<string> = ["B", "KB", "MB", "GB", "TB", "PB"];
  let unit: number = 0;
  let scaled: number = value;

  while (scaled >= 1000 && unit < units.length - 1) {
    scaled /= 1000;
    unit++;
  }

  return `${formatReaderFigure(scaled, {
    decimals: scaled >= 100 || unit === 0 ? 0 : 1,
  })}\u00A0${units[unit]}`;
}

export function formatCredits(credits: number | null | undefined): string {
  const value: number = Number(credits) || 0;

  return formatReaderFigure(value, { decimals: value >= 100 ? 0 : 2 });
}

const Stat: FunctionComponent<{
  title: string | undefined;
  value: string;
}> = (props: { title: string | undefined; value: string }): ReactElement => {
  return (
    <div className="rounded-lg border border-gray-200 bg-white p-4">
      <div className="text-xs font-medium uppercase tracking-wide text-gray-500">
        {props.title}
      </div>
      <div className="mt-1 text-xl font-semibold text-gray-900">
        {getFigure(props.value)}
      </div>
    </div>
  );
};

const SpendPage: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const [summary, setSummary] = useState<DataObservabilitySpendSummary | null>(
    null,
  );

  useEffect(() => {
    let isCurrent: boolean = true;

    DataObservabilityApi.getSpendSummary()
      .then((found: DataObservabilitySpendSummary): void => {
        if (isCurrent) {
          setSummary(found);
        }
      })
      .catch((): void => {
        // The jobs table below still lists every job.
      });

    return () => {
      isCurrent = false;
    };
  }, []);

  const spendOf: (credits: number, bytes: number) => string = (
    credits: number,
    bytes: number,
  ): string => {
    return (
      [
        credits > 0
          ? translator.translateTemplate("{{credits}} credits", {
              credits: formatCredits(credits),
            })
          : "",
        bytes > 0
          ? translator.translateTemplate("{{bytes}} billed", {
              bytes: formatBytesBilled(bytes),
            })
          : "",
      ]
        .filter(Boolean)
        .join(" · ") || EMPTY_VALUE_MARK
    );
  };

  return (
    <div className="space-y-5">
      <Card
        title="Warehouse Spend"
        description="What your warehouses spent over the last day: Snowflake credits and BigQuery bytes billed, read once an hour, by team and by table, and what goes to jobs that fail or write tables nobody reads."
      >
        {summary ? (
          <div className="space-y-6">
            <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
              <Stat
                title={translator.translateText("Credits (24h)")}
                value={formatCredits(summary.credits)}
              />
              <Stat
                title={translator.translateText("Bytes Billed (24h)")}
                value={formatBytesBilled(summary.bytesBilled)}
              />
              <Stat
                title={translator.translateText("Jobs That Failed")}
                value={`${summary.failingJobCount} / ${summary.jobCount}`}
              />
              <Stat
                title={translator.translateText("Spent On Unused Tables")}
                value={spendOf(
                  summary.unusedCredits,
                  summary.unusedBytesBilled,
                )}
              />
            </div>
            {/*
             * By Team and Costliest Tables: one column on a phone, two from
             * a laptop. Each column is the card's width at most (grid-cols-1
             * is minmax(0, 1fr)): a table name with no place to break, such
             * as marketing.campaign_touchpoints_daily_rollup, widened an auto
             * column past the card on a phone, and the spend at each row's
             * end ran off the card's edge.
             */}
            <div className="grid grid-cols-1 gap-6 lg:grid-cols-2">
              <div>
                <h3 className="text-sm font-semibold text-gray-900">
                  {translator.translateText("By Team")}
                </h3>
                {summary.byTeam.length === 0 ? (
                  <p className="mt-2 text-sm text-gray-500">
                    {translator.translateText(
                      "No spend read yet. Spend is read once an hour from Snowflake and BigQuery.",
                    )}
                  </p>
                ) : (
                  <ul className="mt-2 divide-y divide-gray-100">
                    {summary.byTeam.map(
                      (
                        team: DataObservabilitySpendSummary["byTeam"][number],
                      ) => {
                        return (
                          <li
                            key={team.team}
                            className="flex items-center justify-between gap-x-4 py-2 text-sm"
                          >
                            <span className="font-medium text-gray-900 [overflow-wrap:anywhere]">
                              {team.team}
                            </span>
                            <span className="text-end text-gray-600">
                              {getValueOrQuietDash(
                                spendOf(team.credits, team.bytesBilled),
                              )}
                            </span>
                          </li>
                        );
                      },
                    )}
                  </ul>
                )}
              </div>
              <div>
                <h3 className="text-sm font-semibold text-gray-900">
                  {translator.translateText("Costliest Tables")}
                </h3>
                {summary.topTables.length === 0 ? (
                  <p className="mt-2 text-sm text-gray-500">
                    {translator.translateText(
                      "No table's writes have been tied to spend yet.",
                    )}
                  </p>
                ) : (
                  <ul className="mt-2 divide-y divide-gray-100">
                    {summary.topTables.map(
                      (table: DataObservabilitySpendTable) => {
                        return (
                          <li
                            key={table.dataAssetId}
                            className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 py-2 text-sm"
                          >
                            {/*
                             * A name too long for the row takes its line,
                             * breaking after its dots first (BreakableName),
                             * and its spend moves under it to the row's
                             * end, where every row's spend is.
                             */}
                            <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                              <AppLink
                                to={RouteUtil.populateRouteParams(
                                  RouteMap[
                                    PageMap.DATA_OBSERVABILITY_TABLE_VIEW
                                  ] as Route,
                                  { modelId: new ObjectID(table.dataAssetId) },
                                )}
                                className="min-w-0 font-mono font-medium text-gray-900 [overflow-wrap:anywhere] hover:underline"
                              >
                                <span>
                                  <BreakableName text={table.table} />
                                </span>
                              </AppLink>
                              {table.isUnused ? (
                                <span className="rounded bg-amber-50 px-1.5 py-0.5 text-xs text-amber-800">
                                  {translator.translateText("Unused")}
                                </span>
                              ) : (
                                <></>
                              )}
                            </span>
                            <span className="ms-auto text-gray-600">
                              {getValueOrQuietDash(
                                spendOf(
                                  table.credits || 0,
                                  table.bytesBilled || 0,
                                ),
                              )}
                            </span>
                          </li>
                        );
                      },
                    )}
                  </ul>
                )}
              </div>
            </div>
          </div>
        ) : (
          <></>
        )}
      </Card>
      <ModelTable<DataWarehouseJob>
        modelType={DataWarehouseJob}
        id="data-observability-warehouse-jobs"
        name="Data Observability > Warehouse Spend > Jobs"
        userPreferencesKey="data-observability-warehouse-jobs"
        query={{ ...(projectId ? { projectId: projectId } : {}) }}
        isDeleteable={false}
        isEditable={false}
        isCreateable={false}
        isViewable={false}
        sortBy="credits"
        sortOrder={SortOrder.Descending}
        showRefreshButton={true}
        searchableFields={["name"]}
        cardProps={{
          title: "Jobs",
          description:
            "Each query your warehouses run again and again, with what it spent over the last day, its failures and the watched tables it writes. Named by its tag, or by what it does and writes: never by its query.",
        }}
        noItemsMessage="No job read yet. Spend is read once an hour from each Snowflake and BigQuery collection."
        selectMoreFields={{ writesOnlyUnusedTables: true, runCount: true }}
        filters={[
          {
            field: { team: true },
            title: "Team",
            type: FieldType.Text,
          },
          {
            field: { warehouseName: true },
            title: "Warehouse",
            type: FieldType.Text,
          },
        ]}
        columns={[
          {
            field: { name: true },
            title: "Job",
            type: FieldType.Element,
            getExportValue: (item: DataWarehouseJob): string => {
              return item.name || "";
            },
            // The page's words beside the name: only the name reads its own way.
            getLineText: drawsItsOwnLines,
            getElement: (item: DataWarehouseJob): ReactElement => {
              return (
                <div className="flex flex-wrap items-center gap-2">
                  <IsolatedLine
                    as="span"
                    text={item.name || ""}
                    className="min-w-0 font-medium text-gray-900 [overflow-wrap:anywhere]"
                  />
                  {item.writesOnlyUnusedTables ? (
                    <span className="rounded bg-amber-50 px-1.5 py-0.5 text-xs text-amber-800">
                      {translator.translateText("Writes unused tables")}
                    </span>
                  ) : (
                    <></>
                  )}
                </div>
              );
            },
          },
          {
            field: { team: true },
            title: "Team",
            type: FieldType.Text,
          },
          {
            field: { failedRunCount: true },
            title: "Failed Runs (24h)",
            type: FieldType.Element,
            getElement: (item: DataWarehouseJob): ReactElement => {
              const failed: number = item.failedRunCount || 0;

              return (
                <span className={failed > 0 ? "text-red-700" : "text-gray-700"}>
                  {formatReaderNumber(failed)} /{" "}
                  {formatReaderNumber(item.runCount || 0)}
                </span>
              );
            },
          },
          {
            field: { credits: true },
            title: "Credits (24h)",
            type: FieldType.Element,
            getElement: (item: DataWarehouseJob): ReactElement => {
              return (
                <span className="text-gray-700">
                  {item.credits !== undefined && item.credits !== null ? (
                    formatCredits(item.credits)
                  ) : (
                    <TableEmptyValue />
                  )}
                </span>
              );
            },
          },
          {
            field: { bytesBilled: true },
            title: "Bytes Billed (24h)",
            type: FieldType.Element,
            getElement: (item: DataWarehouseJob): ReactElement => {
              return (
                <span className="text-gray-700">
                  {item.bytesBilled ? (
                    formatBytesBilled(item.bytesBilled)
                  ) : (
                    <TableEmptyValue />
                  )}
                </span>
              );
            },
          },
        ]}
      />
    </div>
  );
};

export default SpendPage;
