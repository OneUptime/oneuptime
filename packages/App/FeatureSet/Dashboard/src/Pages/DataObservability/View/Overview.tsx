import PageComponentProps from "../../PageComponentProps";
import AppLink from "../../../Components/AppLink/AppLink";
import DatabasePerspectiveBar from "../../../Components/DatabaseCrossLinks/DatabasePerspectiveBar";
import DataObservabilityApi from "../../../Components/DataObservability/DataObservabilityApi";
import { getLateTablesRoute } from "../../../Components/DataObservability/DataObservabilityListRoutes";
import SkippedTablesCard from "../../../Components/DataObservability/SkippedTablesCard";
import StoreCollectionMessage from "../../../Components/DataObservability/StoreCollectionMessage";
import StoreStatusPill from "../../../Components/DataObservability/StoreStatusPill";
import StoreAlertStatus, {
  isStoreWithoutAlerts,
} from "../../../Components/DataObservability/StoreAlertStatus";
import useCollectNow, {
  CollectNow,
} from "../../../Components/DataObservability/UseCollectNow";
import EventStatBar from "../../../Components/EventView/EventStatBar";
import EventStatTile from "../../../Components/EventView/EventStatTile";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { StoreViewOutletContext, useStoreView } from "./StoreViewContext";
import Route from "Common/Types/API/Route";
import OneUptimeDate from "Common/Types/Date";
import { DataObservabilityStoreSummary } from "Common/Types/DataObservability/DataObservabilityApiTypes";
import { getStoreCollectorLine } from "../../../Components/DataObservability/StoreCollectorWords";
import DataStore from "Common/Models/DatabaseModels/DataStore";
import IconProp from "Common/Types/Icon/IconProp";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import RecordActivityLine from "Common/UI/Components/Detail/RecordActivityLine";
import Card from "Common/UI/Components/Card/Card";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";

export const STORE_LATE_TABLES_TILE_LINK_TEST_ID: string =
  "data-observability-store-late-tables-tile-link";

/*
 * One database at a glance: how many of its tables are watched and late,
 * who reads its catalog and how the last read went - with Collect Now, which
 * waits for the collection it asks for and then shows how it went - the
 * tables the database keeps refusing, which collections skip for a while,
 * and the way to its recommended monitors, saying whether any is on: with
 * none, nobody is told when its tables break.
 */
const StoreOverviewPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const { dataStoreId, store, refresh }: StoreViewOutletContext =
    useStoreView();
  const [isConfirmingStop, setIsConfirmingStop] = useState<boolean>(false);
  const [isChangingWatch, setIsChangingWatch] = useState<boolean>(false);
  const [actionError, setActionError] = useState<string>("");
  const watchedStores: Array<DataObservabilityStoreSummary> = useMemo(() => {
    return store ? [store] : [];
  }, [store]);
  const collection: CollectNow = useCollectNow({
    stores: watchedStores,
    refresh,
  });

  if (!store) {
    return <></>;
  }

  const isCollecting: boolean = collection.isCollecting(store.dataStoreId);

  const setWatched: (isWatched: boolean) => Promise<void> = async (
    isWatched: boolean,
  ): Promise<void> => {
    setActionError("");
    setIsChangingWatch(true);

    try {
      await DataObservabilityApi.setStoreWatched(dataStoreId, isWatched);
      refresh();
    } catch (err) {
      setActionError(API.getFriendlyMessage(err));
    }

    setIsChangingWatch(false);
    setIsConfirmingStop(false);
  };

  return (
    <div className="space-y-5">
      <DatabasePerspectiveBar
        source={{
          active: "quality",
          dataStoreId: dataStoreId,
          name: store.name,
          kind: store.kind,
          isTableHealthEnabled: store.isTableHealthEnabled,
          databaseServerName: store.databaseServerName,
        }}
      />
      <EventStatBar
        columns={3}
        ariaLabel="Database health"
        isLaidOutByOwnWidth={true}
        footer={
          // Who connected the database and who last changed it (#10461).
          <RecordActivityLine modelType={DataStore} recordId={dataStoreId} />
        }
      >
        <EventStatTile
          variant="segment"
          label="Tables Watched"
          value={translator.formatNumber(store.assetCount)}
          icon={IconProp.TableCells}
          description={translator.translateText(
            "Tables and views in this database.",
          )}
        />
        <EventStatTile
          variant="segment"
          label="Late Tables"
          value={
            // Opens this database's Tables, showing the late ones (#6550).
            store.lateAssetCount > 0 ? (
              <AppLink
                to={getLateTablesRoute(dataStoreId)}
                className="hover:text-indigo-700 hover:underline"
                dataTestId={STORE_LATE_TABLES_TILE_LINK_TEST_ID}
              >
                {translator.formatNumber(store.lateAssetCount)}
              </AppLink>
            ) : (
              translator.formatNumber(store.lateAssetCount)
            )
          }
          icon={IconProp.Clock}
          description={translator.translateText(
            "Tables that have gone well past their usual interval without a change.",
          )}
        />
        <EventStatTile
          variant="segment"
          label="Last Collected"
          value={
            store.collectedAt
              ? OneUptimeDate.fromNow(
                  OneUptimeDate.fromString(store.collectedAt),
                )
              : undefined
          }
          icon={IconProp.Refresh}
          description={translator.translateText(
            "The catalog is read every few minutes.",
          )}
        />
      </EventStatBar>

      {/*
       * Stacked, as Data Security's database page has its cards: the
       * buttons share the title's line, and go under the description when
       * they would squeeze it - beside the side menu, in German - which
       * runs across the card, never a word wide.
       */}
      <Card
        title="Collection"
        description="Who reads this database's catalog, and how the last read went."
        headerLayout="stacked"
        buttons={[
          {
            title: "Collect Now",
            buttonStyle: ButtonStyleType.NORMAL,
            icon: IconProp.Refresh,
            isLoading: isCollecting,
            disabled: !store.isTableHealthEnabled,
            onClick: () => {
              setActionError("");
              void collection.collectNow(store);
            },
          },
          store.isTableHealthEnabled
            ? {
                title: "Stop Watching",
                buttonStyle: ButtonStyleType.NORMAL,
                icon: IconProp.Close,
                onClick: () => {
                  setIsConfirmingStop(true);
                },
              }
            : {
                title: "Watch Again",
                buttonStyle: ButtonStyleType.NORMAL,
                icon: IconProp.Play,
                isLoading: isChangingWatch,
                onClick: () => {
                  void setWatched(true);
                },
              },
        ]}
      >
        <div className="space-y-2 text-sm text-gray-700">
          <div className="flex flex-wrap items-center gap-2">
            <StoreStatusPill store={store} isCollecting={isCollecting} />
            <span className="text-gray-500">{store.kind}</span>
          </div>
          <p>{getStoreCollectorLine(store, translator)}</p>
          <StoreCollectionMessage
            store={store}
            isCollecting={isCollecting}
            hasWaitedLong={collection.hasWaitedLong(store.dataStoreId)}
            size="normal"
          />
          {actionError || collection.error ? (
            <p className="text-red-600">
              <ErrorInSentence
                message={actionError || collection.error}
                showWhereToLook={true}
              />
            </p>
          ) : (
            <></>
          )}
        </div>
      </Card>

      {/* The tables the database keeps refusing, skipped until each one's next try (#9541). */}
      <SkippedTablesCard skippedTables={store.skippedTables || []} />

      <Card
        title="Alerts"
        description="Monitors recommended for this database: late tables, sharp drops in rows, schema changes, and a collection that stopped."
        headerLayout="stacked"
        buttons={[
          {
            title: isStoreWithoutAlerts(store)
              ? "Set Up Alerts"
              : "View Recommendations",
            buttonStyle: isStoreWithoutAlerts(store)
              ? ButtonStyleType.PRIMARY
              : ButtonStyleType.NORMAL,
            icon: IconProp.Alert,
            onClick: () => {
              Navigation.navigate(
                RouteUtil.populateRouteParams(
                  RouteMap[
                    PageMap.DATA_OBSERVABILITY_STORE_VIEW_RECOMMENDATIONS
                  ] as Route,
                  { modelId: dataStoreId },
                ),
              );
            },
          },
        ]}
      >
        <div className="space-y-2 text-sm text-gray-600">
          {isStoreWithoutAlerts(store) ? (
            <p className="font-medium text-amber-700">
              {translator.translateText(
                "No alert is on yet, so nobody is told when one of its tables is late, loses rows or changes its columns.",
              )}
            </p>
          ) : (
            <StoreAlertStatus store={store} />
          )}
          <p>
            {translator.translateText(
              "Each is one monitor for the whole database that alerts once per table, so tables created later are watched too.",
            )}
          </p>
        </div>
      </Card>

      {isConfirmingStop ? (
        <ConfirmModal
          title="Stop watching this database?"
          description="Its tables stop being read and stop counting toward the bill. Their history stays, and so do its monitors, which you can delete."
          submitButtonText="Stop Watching"
          isLoading={isChangingWatch}
          onSubmit={() => {
            void setWatched(false);
          }}
          onClose={() => {
            setIsConfirmingStop(false);
          }}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default StoreOverviewPage;
