import PageComponentProps from "../../PageComponentProps";
import {
  formatLastRead,
  formatRowCount,
  formatSize,
  formatUpdateInterval,
} from "../../../Components/DataObservability/DataObservabilityFormat";
import { getDataAssetKindText } from "../../../Components/DataObservability/DataAssetKindWords";
import FreshnessPill from "../../../Components/DataObservability/FreshnessPill";
import EventStatBar from "../../../Components/EventView/EventStatBar";
import EventStatTile from "../../../Components/EventView/EventStatTile";
import { useTableViewContext } from "./TableViewContext";
import DataAsset from "Common/Models/DatabaseModels/DataAsset";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import Card from "Common/UI/Components/Card/Card";
import RecordActivityLine from "Common/UI/Components/Detail/RecordActivityLine";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import AppLink from "../../../Components/AppLink/AppLink";
import ReportDataProblem from "../../../Components/DataObservability/ReportDataProblem";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";

/*
 * A table at a glance: how many rows it holds, how big it is, when it last
 * changed and whether that is late for it, and how often it usually
 * changes - then where it lives and what it is for.
 */
const TableOverviewPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const { dataAsset } = useTableViewContext();

  if (!dataAsset) {
    return (
      <p className="text-sm text-gray-500">
        {translator.translateText("This table could not be read.")}
      </p>
    );
  }

  const fact: (label: string, value: ReactNode) => ReactElement = (
    label: string,
    value: ReactNode,
  ): ReactElement => {
    return (
      <div key={label}>
        <dt className="text-xs font-medium uppercase tracking-wide text-gray-500">
          {translator.translateText(label)}
        </dt>
        <dd className="mt-1 break-words text-sm text-gray-900">
          {value ? value : <EmptyValue />}
        </dd>
      </div>
    );
  };

  return (
    <div className="space-y-5">
      <div className="flex justify-end">
        <ReportDataProblem dataAssetId={dataAsset.id!} />
      </div>
      <EventStatBar
        columns={4}
        ariaLabel="Table health"
        isLaidOutByOwnWidth={true}
      >
        <EventStatTile
          variant="segment"
          label="Rows"
          value={formatRowCount(translator, dataAsset.rowCount)}
          icon={IconProp.TableCells}
        />
        <EventStatTile
          variant="segment"
          label="Size"
          value={formatSize(dataAsset.sizeInBytes)}
          icon={IconProp.Database}
        />
        <EventStatTile
          variant="segment"
          label="Last Changed"
          value={
            dataAsset.lastChangedAt
              ? OneUptimeDate.fromNow(
                  OneUptimeDate.fromString(dataAsset.lastChangedAt),
                )
              : translator.translateText("Not seen yet") || "Not seen yet"
          }
          note={
            <FreshnessPill
              kind={dataAsset.assetKind}
              lastCollectedAt={dataAsset.lastCollectedAt}
              lastChangedAt={dataAsset.lastChangedAt}
              updateIntervalInSeconds={dataAsset.updateIntervalInSeconds}
            />
          }
          icon={IconProp.Clock}
        />
        <EventStatTile
          variant="segment"
          label="Usually Changes"
          value={formatUpdateInterval(
            translator,
            dataAsset.updateIntervalInSeconds,
          )}
          icon={IconProp.Activity}
        />
      </EventStatBar>

      <Card
        title="Details"
        description="Where this table lives and when OneUptime last read it."
      >
        <dl className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
          {fact(
            "Database",
            dataAsset.dataStoreName && dataAsset.dataStoreId ? (
              <AppLink
                to={RouteUtil.populateRouteParams(
                  RouteMap[PageMap.DATA_OBSERVABILITY_STORE_VIEW] as Route,
                  { modelId: dataAsset.dataStoreId },
                )}
                className="text-indigo-600 hover:text-indigo-800 hover:underline"
              >
                {dataAsset.dataStoreName}
              </AppLink>
            ) : (
              dataAsset.dataStoreName || ""
            ),
          )}
          {fact("Engine", dataAsset.dataStoreKind || "")}
          {fact("Schema", dataAsset.schemaName || "")}
          {fact(
            "Kind",
            dataAsset.assetKind
              ? getDataAssetKindText(translator, dataAsset.assetKind)
              : "",
          )}
          {fact(
            "Columns",
            dataAsset.columnCount === undefined ||
              dataAsset.columnCount === null
              ? ""
              : translator.formatNumber(dataAsset.columnCount),
          )}
          {fact(
            "First Seen",
            dataAsset.firstSeenAt
              ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                  OneUptimeDate.fromString(dataAsset.firstSeenAt),
                )
              : "",
          )}
          {fact(
            "Last Read",
            formatLastRead(
              translator,
              dataAsset.lastReadAt,
              dataAsset.unreadSince,
            ),
          )}
          {fact(
            "Last Collected",
            dataAsset.lastCollectedAt
              ? OneUptimeDate.fromNow(
                  OneUptimeDate.fromString(dataAsset.lastCollectedAt),
                )
              : "",
          )}
        </dl>
        {/*
         * The table's line, under its facts as a details card ends with
         * it: its ID, who created it and who last modified it (#10461).
         */}
        {dataAsset.id ? (
          <RecordActivityLine
            modelType={DataAsset}
            recordId={dataAsset.id}
            className="mt-4 border-t border-gray-100 pt-3"
          />
        ) : (
          <></>
        )}
      </Card>

      {dataAsset.dbtNode ? (
        <Card
          title="dbt"
          description="What your dbt project says of this table, from the last artifacts it uploaded."
        >
          <dl className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
            {fact("dbt Node", dataAsset.dbtNode.uniqueId)}
            {fact("Project", dataAsset.dbtNode.projectName)}
            {fact("Materialized", dataAsset.dbtNode.materialized || "")}
            {fact("Owner", dataAsset.dbtNode.owner || "")}
            {fact("Tags", (dataAsset.dbtNode.tags || []).join(", "))}
            {fact("File", dataAsset.dbtNode.path || "")}
            {fact(
              "Last Build",
              dataAsset.dbtNode.lastRun
                ? translator.translateTemplate("{{status}} {{time}}", {
                    status: dataAsset.dbtNode.lastRun.status,
                    time: dataAsset.dbtNode.lastRun.completedAt
                      ? OneUptimeDate.fromNow(
                          OneUptimeDate.fromString(
                            dataAsset.dbtNode.lastRun.completedAt,
                          ),
                        )
                      : "",
                  })
                : "",
            )}
          </dl>
        </Card>
      ) : (
        <></>
      )}

      <Card
        title="Description"
        description="What this table holds and who relies on it. Edit it on Settings."
      >
        <div className="text-sm text-gray-700">
          {dataAsset.description ? (
            <MarkdownViewer text={dataAsset.description} />
          ) : (
            <span className="text-gray-500">
              {translator.translateText("No description yet.")}
            </span>
          )}
        </div>
      </Card>
    </div>
  );
};

export default TableOverviewPage;
