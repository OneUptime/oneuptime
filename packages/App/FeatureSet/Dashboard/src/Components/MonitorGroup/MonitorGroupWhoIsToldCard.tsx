import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import RelativeTime from "../EpisodeView/RelativeTime";
import WhoIsToldApi from "../Monitor/Overview/WhoIsToldApi";
import { getBreakSentence } from "../Monitor/Overview/WhoIsToldWords";
import Route from "Common/Types/API/Route";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import {
  WhoIsToldBreak,
  WhoIsToldMonitorGroupMemberSummary,
  WhoIsToldMonitorGroupResult,
} from "Common/Types/Monitor/WhoIsTold";
import ObjectID from "Common/Types/ObjectID";
import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import Card from "Common/UI/Components/Card/Card";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Icon from "Common/UI/Components/Icon/Icon";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";
import Link from "Common/UI/Components/Link/Link";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { formatList, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";

export interface ComponentProps {
  monitorGroupId: ObjectID;
}

type LoadState =
  | { status: "loading" }
  | { status: "error"; message: string }
  | {
      status: "loaded";
      result: WhoIsToldMonitorGroupResult;
      recheckError?: string | undefined;
    };

const MonitorGroupWhoIsToldCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<LoadState>({ status: "loading" });
  const [isRechecking, setIsRechecking] = useState<boolean>(false);
  const [isMonitorsOpen, setIsMonitorsOpen] = useState<boolean>(false);
  const requestRef: React.MutableRefObject<number> = useRef<number>(0);
  const groupIdText: string = props.monitorGroupId.toString();

  const load: (options: {
    refresh: boolean;
    keepsAnswer: boolean;
  }) => Promise<void> = useCallback(
    async (options: { refresh: boolean; keepsAnswer: boolean }) => {
      const request: number = ++requestRef.current;

      try {
        const result: WhoIsToldMonitorGroupResult =
          await WhoIsToldApi.getForMonitorGroup({
            monitorGroupId: new ObjectID(groupIdText),
            refresh: options.refresh,
          });

        if (request === requestRef.current) {
          setState({ status: "loaded", result: result });
        }
      } catch (err) {
        if (request !== requestRef.current) {
          return;
        }

        const message: string =
          err instanceof Error ? err.message : String(err);

        setState((current: LoadState): LoadState => {
          if (options.keepsAnswer && current.status === "loaded") {
            return {
              status: "loaded",
              result: current.result,
              recheckError: message,
            };
          }

          return { status: "error", message: message };
        });
      }
    },
    [groupIdText],
  );

  useEffect(() => {
    void load({ refresh: false, keepsAnswer: false });
  }, [load]);

  const recheck: () => Promise<void> = async (): Promise<void> => {
    setIsRechecking(true);
    await load({ refresh: true, keepsAnswer: true });
    setIsRechecking(false);
  };

  const tryAgain: () => void = (): void => {
    setState({ status: "loading" });
    void load({ refresh: false, keepsAnswer: false });
  };

  const getBody: () => ReactElement = (): ReactElement => {
    if (state.status === "loading") {
      return (
        <div
          role="status"
          aria-label={translator.translateText("Loading who is told")}
          className="space-y-2 animate-pulse"
          data-testid="monitor-group-who-is-told-loading"
        >
          <div className="h-4 w-5/6 rounded bg-gray-100"></div>
          <div className="h-4 w-2/3 rounded bg-gray-100"></div>
        </div>
      );
    }

    if (state.status === "error") {
      return (
        <div>
          <p
            className="text-sm text-gray-600"
            data-testid="monitor-group-who-is-told-error"
          >
            <ErrorSentence
              template="Couldn't work out who is told. {{error}}"
              error={state.message}
            />
          </p>
          <button
            type="button"
            className="mt-2 text-sm font-medium text-indigo-700 hover:underline"
            data-testid="monitor-group-who-is-told-try-again"
            onClick={() => {
              tryAgain();
            }}
          >
            {translator.translateText("Try again")}
          </button>
        </div>
      );
    }

    const result: WhoIsToldMonitorGroupResult = state.result;
    const allPolicyNames: Array<string> = Array.from(
      new Set(
        result.monitors.flatMap(
          (monitor: WhoIsToldMonitorGroupMemberSummary): Array<string> => {
            return monitor.policyNames;
          },
        ),
      ),
    );
    const suppressedCount: number = result.monitors.filter(
      (monitor: WhoIsToldMonitorGroupMemberSummary): boolean => {
        return (
          monitor.isSuppressedByDependency || monitor.hasOngoingMaintenance
        );
      },
    ).length;

    return (
      <div data-testid="monitor-group-who-is-told-card">
        {result.readableMonitorCount === 0 ? (
          <p className="text-sm text-gray-600">
            {translator.translateText(
              "No monitors in this group are visible to you.",
            )}
          </p>
        ) : (
          <>
            {result.monitorsWithBreaksCount > 0 ? (
              <div
                className="flex items-start gap-2 text-sm text-amber-700"
                data-testid="monitor-group-who-is-told-breaks-summary"
              >
                <Icon
                  icon={IconProp.Alert}
                  className="mt-0.5 h-4 w-4 shrink-0 text-amber-600"
                />
                <p>
                  {translator.translatePlural(
                    {
                      one: "{{count}} of {{total}} monitors in this group has a gap in who is told.",
                      other:
                        "{{count}} of {{total}} monitors in this group have gaps in who is told.",
                    },
                    result.monitorsWithBreaksCount,
                    {
                      total: translator.formatNumber(
                        result.readableMonitorCount,
                      ),
                    },
                  )}
                </p>
              </div>
            ) : (
              <div
                className="flex items-center gap-2 text-sm text-emerald-700"
                data-testid="monitor-group-who-is-told-no-breaks"
              >
                <Icon
                  icon={IconProp.CheckCircle}
                  className="h-4 w-4 shrink-0"
                />
                <span>
                  {translator.translatePlural(
                    {
                      one: "{{count}} monitor in this group has a complete notification chain.",
                      other:
                        "All {{count}} monitors in this group have complete notification chains.",
                    },
                    result.readableMonitorCount,
                  )}
                </span>
              </div>
            )}

            {allPolicyNames.length > 0 ? (
              <p
                className="mt-2 text-sm text-gray-700"
                data-testid="monitor-group-who-is-told-policies"
              >
                {translator.translateTemplate(
                  "On-call policies reached: {{policies}}.",
                  { policies: formatList(allPolicyNames, translator) },
                  { setsValuesApart: true },
                )}
              </p>
            ) : (
              <></>
            )}

            {suppressedCount > 0 ? (
              <p
                className="mt-1.5 text-xs text-amber-700"
                data-testid="monitor-group-who-is-told-suppressed"
              >
                {translator.translatePlural(
                  {
                    one: "{{count}} monitor is currently suppressed by a parent dependency or ongoing maintenance.",
                    other:
                      "{{count}} monitors are currently suppressed by a parent dependency or ongoing maintenance.",
                  },
                  suppressedCount,
                )}
              </p>
            ) : (
              <></>
            )}

            <div className="mt-3 border-t border-gray-100 pt-3">
              <button
                type="button"
                className="inline-flex items-center gap-1 text-sm font-medium text-indigo-700 hover:underline"
                aria-expanded={isMonitorsOpen}
                data-testid="monitor-group-who-is-told-toggle"
                onClick={() => {
                  setIsMonitorsOpen(!isMonitorsOpen);
                }}
              >
                <Icon
                  icon={
                    isMonitorsOpen
                      ? IconProp.ChevronDown
                      : IconProp.ChevronRight
                  }
                  className="h-4 w-4"
                />
                {isMonitorsOpen
                  ? translator.translateText("Hide monitor breakdown")
                  : translator.translateText("Show monitor breakdown")}
              </button>

              {isMonitorsOpen ? (
                <ul
                  className="mt-3 divide-y divide-gray-100 rounded-lg border border-gray-200"
                  data-testid="monitor-group-who-is-told-monitors"
                >
                  {result.monitors.map(
                    (
                      monitor: WhoIsToldMonitorGroupMemberSummary,
                    ): ReactElement => {
                      const route: Route = RouteUtil.populateRouteParams(
                        RouteMap[PageMap.MONITOR_VIEW] as Route,
                        { modelId: new ObjectID(monitor.monitorId) },
                      );

                      return (
                        <li
                          key={monitor.monitorId}
                          className="px-3 py-2.5"
                          data-testid="monitor-group-who-is-told-monitor-row"
                        >
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <Link
                              to={route}
                              className="text-sm font-medium text-indigo-700 hover:underline"
                            >
                              {monitor.monitorName}
                            </Link>
                            {monitor.breakCount > 0 ? (
                              <span className="text-xs font-medium text-amber-700">
                                {translator.translatePlural(
                                  {
                                    one: "{{count}} gap",
                                    other: "{{count}} gaps",
                                  },
                                  monitor.breakCount,
                                )}
                              </span>
                            ) : (
                              <span className="text-xs font-medium text-emerald-700">
                                {translator.translateText("Ready")}
                              </span>
                            )}
                          </div>

                          {monitor.policyNames.length > 0 ? (
                            <p className="mt-1 text-xs text-gray-600">
                              {translator.translateTemplate(
                                "Pages via {{policies}}",
                                {
                                  policies: formatList(
                                    monitor.policyNames,
                                    translator,
                                  ),
                                },
                                { setsValuesApart: true },
                              )}
                            </p>
                          ) : (
                            <></>
                          )}

                          {monitor.breaks.length > 0 ? (
                            <ul className="mt-1 space-y-0.5">
                              {monitor.breaks.map(
                                (
                                  brk: WhoIsToldBreak,
                                  index: number,
                                ): ReactElement => {
                                  return (
                                    <li
                                      key={`${brk.kind}-${index}`}
                                      className="flex items-start gap-1.5 text-xs text-amber-700"
                                    >
                                      <Icon
                                        icon={IconProp.Alert}
                                        className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600"
                                      />
                                      <IsolatedLine
                                        as="span"
                                        text={getBreakSentence(brk, translator)}
                                      />
                                    </li>
                                  );
                                },
                              )}
                            </ul>
                          ) : (
                            <></>
                          )}
                        </li>
                      );
                    },
                  )}
                </ul>
              ) : (
                <></>
              )}
            </div>
          </>
        )}

        <div className="mt-3 flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-gray-100 pt-3 text-xs text-gray-500">
          <span>
            <TranslatedSentence
              template="Checked {{time}}"
              slots={{
                time: (
                  <RelativeTime
                    date={OneUptimeDate.fromString(result.checkedAt)}
                  />
                ),
              }}
            />
          </span>
          <button
            type="button"
            className={`font-medium text-indigo-700 ${getHandDrawnButtonStateClassName(
              {
                isBusy: isRechecking,
                hoverClassName: "hover:underline",
              },
            )}`}
            disabled={isRechecking}
            aria-busy={isRechecking}
            data-testid="monitor-group-who-is-told-recheck"
            onClick={() => {
              void recheck();
            }}
          >
            {isRechecking
              ? translator.translateText("Checking...")
              : translator.translateText("Recheck")}
          </button>
        </div>

        {state.recheckError ? (
          <p
            className="mt-2 text-xs text-gray-600"
            role="status"
            data-testid="monitor-group-who-is-told-recheck-error"
          >
            <ErrorSentence
              template="Couldn't check again. {{error}}"
              error={state.recheckError}
            />
          </p>
        ) : (
          <></>
        )}
      </div>
    );
  };

  return (
    <Card
      title="When this goes down"
      description="Who is told when monitors in this group fail, and which ones have notification gaps."
    >
      {getBody()}
    </Card>
  );
};

export default MonitorGroupWhoIsToldCard;
