import PageComponentProps from "../PageComponentProps";
import AppLink from "../../Components/AppLink/AppLink";
import { getConnectDatabaseButtons } from "../../Components/DataObservability/ConnectDatabaseGate";
import ConnectDatabaseModal from "../../Components/DataObservability/ConnectDatabaseModal";
import DataObservabilityApi from "../../Components/DataObservability/DataObservabilityApi";
import DataSourceSuggestionsCard from "../../Components/DataObservability/DataSourceSuggestionsCard";
import StoreCollectionMessage from "../../Components/DataObservability/StoreCollectionMessage";
import StoreStatusPill from "../../Components/DataObservability/StoreStatusPill";
import StoreAlertStatus, {
  isStoreWithoutAlerts,
} from "../../Components/DataObservability/StoreAlertStatus";
import useCollectNow, {
  CollectNow,
} from "../../Components/DataObservability/UseCollectNow";
import { getStoreAlertsRoute } from "../../Components/DataObservability/OverviewAttention";
import WatchedTablesCost from "../../Components/DataObservability/WatchedTablesCost";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import OneUptimeDate from "Common/Types/Date";
import {
  DataObservabilitySourceSuggestion,
  DataObservabilityStoreSummary,
} from "Common/Types/DataObservability/DataObservabilityApiTypes";
import { getStoreCollectorLine } from "../../Components/DataObservability/StoreCollectorWords";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useState,
} from "react";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";

/*
 * The databases whose tables are watched, with who collects each - OneUptime,
 * a probe in the customer's network, or the Database Agent beside the
 * database (#11148) - how the last collection went and
 * why one failed. Connect a Database adds one; Collect Now reads one again
 * without waiting for its next turn, and the row says how that went when
 * it ends (useCollectNow); Recommended Alerts opens the monitors
 * recommended for its tables. Each says whether any of its alerts is on: a
 * database with none tells nobody when its tables break, so its button is
 * Set Up Alerts instead - and a database just connected opens there.
 * Settings renames it, changes how it is reached, removes it from Data
 * Observability or deletes it, where it was added (#11147).
 * Below them, the databases the project already knows of that nobody has
 * connected.
 */
const DataObservabilityStoresPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [stores, setStores] = useState<Array<DataObservabilityStoreSummary>>(
    [],
  );
  const [error, setError] = useState<string>("");
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [readCount, setReadCount] = useState<number>(0);
  const [isConnecting, setIsConnecting] = useState<boolean>(false);
  const [suggestion, setSuggestion] = useState<
    DataObservabilitySourceSuggestion | undefined
  >(undefined);

  useEffect(() => {
    let isCurrent: boolean = true;

    DataObservabilityApi.getStores()
      .then((result: Array<DataObservabilityStoreSummary>): void => {
        if (isCurrent) {
          setStores(result);
          setError("");
        }
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      })
      .finally((): void => {
        if (isCurrent) {
          setIsLoading(false);
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [readCount]);

  // Kept the same between renders: Collect Now's wait reads the stores again with it.
  const readAgain: () => void = useCallback((): void => {
    setReadCount((count: number): number => {
      return count + 1;
    });
  }, []);

  const collection: CollectNow = useCollectNow({ stores, refresh: readAgain });

  if (error) {
    return <ErrorMessage message={error} onRefreshClick={readAgain} />;
  }

  if (isLoading) {
    return <PageSkeleton />;
  }

  const storeRoute: (
    store: DataObservabilityStoreSummary,
    page: PageMap,
  ) => Route = (store: DataObservabilityStoreSummary, page: PageMap): Route => {
    return RouteUtil.populateRouteParams(RouteMap[page] as Route, {
      modelId: new ObjectID(store.dataStoreId),
    });
  };

  return (
    <>
      <Card
        title="Databases"
        description="The databases whose tables Data Observability watches. Databases connected for Data Security are watched too."
        buttons={[
          ...getConnectDatabaseButtons({
            title: "Connect a Database",
            buttonStyle: ButtonStyleType.PRIMARY,
            icon: IconProp.Add,
            onClick: () => {
              setSuggestion(undefined);
              setIsConnecting(true);
            },
          }),
          {
            title: "Refresh",
            buttonStyle: ButtonStyleType.OUTLINE,
            icon: IconProp.Refresh,
            onClick: readAgain,
          },
        ]}
      >
        <div>
          {collection.error ? (
            <p className="mb-3 text-sm text-red-600">
              <ErrorInSentence
                message={collection.error}
                showWhereToLook={true}
              />
            </p>
          ) : (
            <></>
          )}
          {stores.length === 0 ? (
            <p className="text-sm text-gray-500">
              {translator.translateText(
                "No database yet. Connect one, and its tables show up within a few minutes.",
              )}
            </p>
          ) : (
            <ul className="divide-y divide-gray-100">
              {stores.map(
                (store: DataObservabilityStoreSummary): ReactElement => {
                  return (
                    <li
                      key={store.dataStoreId}
                      className="flex flex-col gap-2 py-3 md:flex-row md:items-center md:justify-between"
                    >
                      <div className="min-w-0 space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <AppLink
                            to={storeRoute(
                              store,
                              PageMap.DATA_OBSERVABILITY_STORE_VIEW,
                            )}
                            className="font-medium text-gray-900 hover:underline"
                          >
                            <span>{store.name}</span>
                          </AppLink>
                          <StoreStatusPill
                            store={store}
                            isCollecting={collection.isCollecting(
                              store.dataStoreId,
                            )}
                          />
                        </div>
                        <div className="text-xs text-gray-500">
                          {store.kind}
                          <InlineSeparator />
                          {getStoreCollectorLine(store, translator)}
                          {store.collectedAt ? <InlineSeparator /> : null}
                          {store.collectedAt
                            ? translator.translateTemplate(
                                "Last collected {{time}}",
                                {
                                  time: OneUptimeDate.fromNow(
                                    OneUptimeDate.fromString(store.collectedAt),
                                  ),
                                },
                              )
                            : ""}
                        </div>
                        <div className="text-xs text-gray-600">
                          {translator.translatePlural(
                            {
                              one: "{{count}} table watched",
                              other: "{{count}} tables watched",
                            },
                            store.assetCount,
                          )}
                          {store.lateAssetCount > 0 ? (
                            <InlineSeparator />
                          ) : null}
                          {store.lateAssetCount > 0 ? (
                            <span className="font-medium text-red-600">
                              {translator.translatePlural(
                                {
                                  one: "{{count}} late",
                                  other: "{{count}} late",
                                },
                                store.lateAssetCount,
                              )}
                            </span>
                          ) : (
                            <></>
                          )}
                        </div>
                        <StoreAlertStatus store={store} />
                        <StoreCollectionMessage
                          store={store}
                          isCollecting={collection.isCollecting(
                            store.dataStoreId,
                          )}
                          hasWaitedLong={collection.hasWaitedLong(
                            store.dataStoreId,
                          )}
                          size="small"
                        />
                      </div>
                      <div className="flex shrink-0 flex-wrap gap-2">
                        {/* A row's action is never filled: several databases can have no alert on at once. */}
                        <Button
                          title={
                            isStoreWithoutAlerts(store)
                              ? "Set Up Alerts"
                              : "Recommended Alerts"
                          }
                          buttonStyle={ButtonStyleType.NORMAL}
                          icon={IconProp.Alert}
                          onClick={() => {
                            Navigation.navigate(
                              storeRoute(
                                store,
                                PageMap.DATA_OBSERVABILITY_STORE_VIEW_RECOMMENDATIONS,
                              ),
                            );
                          }}
                        />
                        <Button
                          title="Collect Now"
                          buttonStyle={ButtonStyleType.NORMAL}
                          icon={IconProp.Refresh}
                          isLoading={collection.isCollecting(store.dataStoreId)}
                          disabled={!store.isTableHealthEnabled}
                          onClick={() => {
                            void collection.collectNow(store);
                          }}
                        />
                        {/*
                         * Renamed, reconnected, removed or deleted where it was
                         * added (#11147).
                         */}
                        <Button
                          title="Settings"
                          buttonStyle={ButtonStyleType.OUTLINE}
                          icon={IconProp.Settings}
                          onClick={() => {
                            Navigation.navigate(
                              storeRoute(
                                store,
                                PageMap.DATA_OBSERVABILITY_STORE_VIEW_SETTINGS,
                              ),
                            );
                          }}
                        />
                      </div>
                    </li>
                  );
                },
              )}
            </ul>
          )}
        </div>
      </Card>

      <WatchedTablesCost refreshToken={readCount} />

      <DataSourceSuggestionsCard
        refreshToken={readCount}
        onConnect={(chosen: DataObservabilitySourceSuggestion) => {
          setSuggestion(chosen);
          setIsConnecting(true);
        }}
      />

      {isConnecting ? (
        <ConnectDatabaseModal
          suggestion={suggestion}
          onClose={() => {
            setIsConnecting(false);
          }}
          onConnected={(dataStoreId: ObjectID) => {
            setIsConnecting(false);
            // Its tables are watched now; nobody is told of them until its alerts are on.
            Navigation.navigate(getStoreAlertsRoute(dataStoreId.toString()));
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default DataObservabilityStoresPage;
