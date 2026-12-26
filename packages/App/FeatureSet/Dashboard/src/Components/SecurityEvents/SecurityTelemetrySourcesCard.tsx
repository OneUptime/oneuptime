import {
  CONNECT_CLOUD_ACCOUNT_LINK_TEXT,
  NEEDS_ENTERPRISE_NOTE,
  NO_CLOUD_ACCOUNT_NOTE,
  OWN_PROBE_TRAFFIC_SET_ASIDE,
  OwnProbeTrafficWindow,
  SECURITY_TELEMETRY_SOURCES_CARD_DESCRIPTION,
  SECURITY_TELEMETRY_SOURCES_CARD_ID,
  SECURITY_TELEMETRY_SOURCE_ROWS,
  SEE_OWN_PROBE_TRAFFIC_LINK_TEXT,
  SecurityTelemetrySourceBadge,
  SecurityTelemetrySourceRow,
  SecurityTelemetrySourceStatus,
  SecurityTelemetrySourceStatusKind,
  TURN_ALL_ON_BUTTON_TEXT,
  buildOwnProbeTrafficQuery,
  countsOwnProbeTraffic,
  getOwnProbeTrafficWindow,
  getSecurityTelemetrySourceBadge,
  getSecurityTelemetrySourceStatus,
  getSecurityTelemetrySourceWaitingLine,
  isSecurityTelemetrySourceAvailable,
  needsCloudAccountNote,
} from "./SecurityTelemetrySourcesModel";
import { buildOwnProbeTrafficRoute } from "./SecurityTelemetrySourcesLinks";
import AppLink from "../AppLink/AppLink";
import RefusedTelemetryLines from "./RefusedTelemetry/RefusedTelemetryLines";
import { readSourceRefusedTelemetry } from "./RefusedTelemetry/RefusedTelemetryModel";
import { readScanProgress } from "./SecurityLogsSourceCard";
import SkippedArrivalsLine from "./SkippedArrivalsLine";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import SecurityTelemetrySource from "Common/Models/DatabaseModels/SecurityTelemetrySource";
import Route from "Common/Types/API/Route";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { SecurityTelemetrySourceKind } from "Common/Types/SecurityEvent/SecurityTelemetrySource";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorSentence, {
  ErrorInSentence,
} from "Common/UI/Components/ErrorMessage/ErrorSentence";
import {
  formatFeedTimeAgo,
  getFeedClock,
} from "Common/UI/Components/Feed/FeedTime";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import { IS_ENTERPRISE_EDITION } from "Common/UI/Config";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getRecentRefusedTelemetry } from "Common/Utils/SecurityEvent/RefusedTelemetry";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * "Your OneUptime data": the telemetry beyond logs that OneUptime already
 * holds for the project - traces, network flows, its own audit log, session
 * replays, and the audit logs of the cloud accounts connected under Cloud -
 * each one switch that makes it a security source. New projects start with
 * every available source on (SecuritySourceDefaultValues); existing projects
 * where sources are still off can turn them all on in one click from the
 * card header.
 *
 * Each row frames the source icon on the left, aligns the title, status
 * pill, description and every helper/status note in one column in the
 * middle, and aligns the save feedback and switch to the right edge so
 * status notes and "Saved" never float under the switch.
 *
 * Network flows says it tells OneUptime's own probes apart, and, while on,
 * how many of their sweeps and scans it set aside over the last day, with
 * the way to see them (#10429).
 */
const LOCKED_REASON_ID: string = `${SECURITY_TELEMETRY_SOURCES_CARD_ID}-disabled-reason`;

const SecurityTelemetrySourcesCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [sources, setSources] = useState<Array<SecurityTelemetrySource>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [savingKinds, setSavingKinds] = useState<
    Array<SecurityTelemetrySourceKind>
  >([]);
  const [savedKinds, setSavedKinds] = useState<
    Array<SecurityTelemetrySourceKind>
  >([]);
  const [isTurningAllOn, setIsTurningAllOn] = useState<boolean>(false);
  /*
   * Where switches are drawn while they save, and back where they were when
   * the server says no - never a position nobody saved.
   */
  const [pending, setPending] = useState<
    Partial<Record<SecurityTelemetrySourceKind, boolean>>
  >({});
  const [error, setError] = useState<string>("");
  /*
   * How many cloud accounts the project has connected under Cloud, for cloud
   * audit logs - null until known, or when it cannot be read.
   */
  const [cloudConnectionCount, setCloudConnectionCount] = useState<
    number | null
  >(null);
  /*
   * How many sweeps and scans of OneUptime's own probes were set aside over
   * the last day, and that day (#10429) - null until known, or when the
   * reader may not read security events.
   */
  const [ownProbeTraffic, setOwnProbeTraffic] = useState<{
    count: number;
    window: OwnProbeTrafficWindow;
  } | null>(null);

  const read: () => Promise<Array<SecurityTelemetrySource>> = async (): Promise<
    Array<SecurityTelemetrySource>
  > => {
    const result: { data: Array<SecurityTelemetrySource> } =
      await ModelAPI.getList({
        modelType: SecurityTelemetrySource,
        query: { projectId: ProjectUtil.getCurrentProjectId()! },
        limit: SECURITY_TELEMETRY_SOURCE_ROWS.length * 2,
        skip: 0,
        select: {
          _id: true,
          kind: true,
          isEnabled: true,
          lastScannedAt: true,
          lastEventFoundAt: true,
          lastScanResult: true,
          lastError: true,
        },
        sort: {},
      });

    return result.data;
  };

  useEffect(() => {
    let isCurrent: boolean = true;

    read()
      .then((found: Array<SecurityTelemetrySource>) => {
        if (isCurrent) {
          setSources(found);
        }
      })
      .catch((err: unknown) => {
        if (isCurrent) {
          setError(API.getFriendlyMessage(err));
        }
      })
      .finally(() => {
        if (isCurrent) {
          setIsLoading(false);
        }
      });

    ModelAPI.count<CloudConnection>({
      modelType: CloudConnection,
      query: { projectId: ProjectUtil.getCurrentProjectId()! },
    })
      .then((count: number) => {
        if (isCurrent) {
          setCloudConnectionCount(count);
        }
      })
      .catch(() => {
        // A reader who may not see Cloud is told nothing about it.
      });

    return () => {
      isCurrent = false;
    };
  }, []);

  const sourceOf: (
    kind: SecurityTelemetrySourceKind,
  ) => SecurityTelemetrySource | undefined = (
    kind: SecurityTelemetrySourceKind,
  ): SecurityTelemetrySource | undefined => {
    return sources.find((source: SecurityTelemetrySource): boolean => {
      return source.kind === kind;
    });
  };

  const gateFor: (
    source: SecurityTelemetrySource | undefined,
  ) => PermissionGateResult = (
    source: SecurityTelemetrySource | undefined,
  ): PermissionGateResult => {
    return PermissionGate.check(
      new SecurityTelemetrySource(),
      source?.id ? ModelAction.Update : ModelAction.Create,
    );
  };

  // Whether a source that sets OneUptime's own traffic aside is on.
  const isSettingOwnTrafficAside: boolean = SECURITY_TELEMETRY_SOURCE_ROWS.some(
    (row: SecurityTelemetrySourceRow): boolean => {
      return countsOwnProbeTraffic({
        row,
        isOn: sourceOf(row.kind)?.isEnabled === true,
      });
    },
  );

  /*
   * What OneUptime's own probes did that was set aside over the last day:
   * counted while the source is on, so nothing is set aside out of sight.
   */
  useEffect(() => {
    if (!isSettingOwnTrafficAside) {
      setOwnProbeTraffic(null);
      return;
    }

    let isCurrent: boolean = true;
    const lastDay: OwnProbeTrafficWindow = getOwnProbeTrafficWindow(
      OneUptimeDate.getCurrentDate(),
    );

    AnalyticsModelAPI.count<SecurityEvent>(
      SecurityEvent,
      buildOwnProbeTrafficQuery({
        projectId: ProjectUtil.getCurrentProjectId()!,
        window: lastDay,
      }),
    )
      .then((count: number) => {
        if (isCurrent) {
          setOwnProbeTraffic({ count, window: lastDay });
        }
      })
      .catch(() => {
        // A reader who may not read security events is told nothing of them.
      });

    return () => {
      isCurrent = false;
    };
  }, [isSettingOwnTrafficAside]);

  const saveSource: (
    kind: SecurityTelemetrySourceKind,
    value: boolean,
  ) => Promise<void> = async (
    kind: SecurityTelemetrySourceKind,
    value: boolean,
  ): Promise<void> => {
    const source: SecurityTelemetrySource | undefined = sourceOf(kind);

    if (source?.id) {
      await ModelAPI.updateById<SecurityTelemetrySource>({
        modelType: SecurityTelemetrySource,
        id: source.id,
        data: { isEnabled: value },
      });
    } else {
      const created: SecurityTelemetrySource = new SecurityTelemetrySource();
      created.projectId = ProjectUtil.getCurrentProjectId()!;
      created.kind = kind;
      created.isEnabled = value;

      await ModelAPI.create<SecurityTelemetrySource>({
        model: created,
        modelType: SecurityTelemetrySource,
      });
    }
  };

  const flip: (
    kind: SecurityTelemetrySourceKind,
    value: boolean,
  ) => Promise<void> = async (
    kind: SecurityTelemetrySourceKind,
    value: boolean,
  ): Promise<void> => {
    setPending({ [kind]: value });
    setSavingKinds([kind]);
    setSavedKinds([]);
    setError("");

    try {
      await saveSource(kind, value);
      setSources(await read());
      setSavedKinds([kind]);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setPending({});
    setSavingKinds([]);
  };

  const offEditableRows: Array<SecurityTelemetrySourceRow> =
    SECURITY_TELEMETRY_SOURCE_ROWS.filter(
      (row: SecurityTelemetrySourceRow): boolean => {
        const source: SecurityTelemetrySource | undefined = sourceOf(row.kind);
        const isOn: boolean = source?.isEnabled === true;
        const isAvailable: boolean = isSecurityTelemetrySourceAvailable({
          row,
          isEnterpriseEdition: IS_ENTERPRISE_EDITION,
          isOn,
        });

        return isAvailable && !isOn && gateFor(source).isAllowed;
      },
    );

  const turnAllOn: () => Promise<void> = async (): Promise<void> => {
    const targets: Array<SecurityTelemetrySourceKind> = offEditableRows.map(
      (row: SecurityTelemetrySourceRow): SecurityTelemetrySourceKind => {
        return row.kind;
      },
    );

    if (targets.length === 0) {
      return;
    }

    const nextPending: Partial<Record<SecurityTelemetrySourceKind, boolean>> =
      {};

    for (const kind of targets) {
      nextPending[kind] = true;
    }

    setIsTurningAllOn(true);
    setPending(nextPending);
    setSavingKinds(targets);
    setSavedKinds([]);
    setError("");

    const succeeded: Array<SecurityTelemetrySourceKind> = [];
    let firstError: unknown = null;

    for (const kind of targets) {
      try {
        await saveSource(kind, true);
        succeeded.push(kind);
      } catch (err) {
        if (!firstError) {
          firstError = err;
        }
      }
    }

    try {
      setSources(await read());
    } catch (err) {
      if (!firstError) {
        firstError = err;
      }
    }

    if (firstError) {
      setError(API.getFriendlyMessage(firstError));
    }

    if (succeeded.length > 0) {
      setSavedKinds(succeeded);
    }

    setPending({});
    setSavingKinds([]);
    setIsTurningAllOn(false);
  };

  const timeAgo: (date: Date | null) => string = (
    date: Date | null,
  ): string => {
    if (!date) {
      return "";
    }

    return (
      formatFeedTimeAgo(
        new Date(date),
        getFeedClock({ language: translator.language }),
      ) || ""
    );
  };

  const statusLine: (
    row: SecurityTelemetrySourceRow,
    status: SecurityTelemetrySourceStatus,
    isMissingCloudAccount: boolean,
  ) => string = (
    row: SecurityTelemetrySourceRow,
    status: SecurityTelemetrySourceStatus,
    isMissingCloudAccount: boolean,
  ): string => {
    switch (status.kind) {
      case SecurityTelemetrySourceStatusKind.Waiting: {
        const waiting: string | null = getSecurityTelemetrySourceWaitingLine({
          row,
          isMissingCloudAccount,
        });

        return waiting ? translator.translateText(waiting) || "" : "";
      }
      case SecurityTelemetrySourceStatusKind.Checked:
        return [
          translator.translateTemplate("Checked {{time}}.", {
            time: timeAgo(status.checkedAt),
          }),
          status.lastFoundAt
            ? translator.translateTemplate(
                "Last security event found {{time}}.",
                { time: timeAgo(status.lastFoundAt) },
              )
            : translator.translateText("No security event found yet.") || "",
        ].join(" ");
      default:
        return "";
    }
  };

  const isBusy: boolean = savingKinds.length > 0 || isTurningAllOn;

  // One top-level lock notice when the reader cannot change sources.
  const lockedReason: string | undefined = isLoading
    ? undefined
    : SECURITY_TELEMETRY_SOURCE_ROWS.map(
        (row: SecurityTelemetrySourceRow): string | undefined => {
          const gate: PermissionGateResult = gateFor(sourceOf(row.kind));
          return gate.isAllowed ? undefined : gate.disabledReason;
        },
      ).find((reason: string | undefined): boolean => {
        return Boolean(reason);
      });

  const showTurnAllOnButton: boolean = !isLoading && offEditableRows.length > 0;

  return (
    <Card
      title="Your OneUptime data"
      description={SECURITY_TELEMETRY_SOURCES_CARD_DESCRIPTION}
      buttons={
        showTurnAllOnButton
          ? [
              <Button
                key="turn-all-on"
                title={TURN_ALL_ON_BUTTON_TEXT}
                icon={IconProp.Check}
                buttonStyle={ButtonStyleType.OUTLINE}
                isLoading={isTurningAllOn}
                disabled={isBusy}
                dataTestId="security-telemetry-sources-turn-all-on"
                onClick={() => {
                  void turnAllOn();
                }}
              />,
            ]
          : undefined
      }
    >
      <div
        id={SECURITY_TELEMETRY_SOURCES_CARD_ID}
        data-testid={SECURITY_TELEMETRY_SOURCES_CARD_ID}
        className="space-y-4"
      >
        {error ? (
          <p
            className="rounded-lg bg-red-50 px-4 py-3 text-sm text-red-700"
            data-testid="security-telemetry-sources-error"
          >
            <ErrorInSentence message={error} showWhereToLook={true} />
          </p>
        ) : (
          <></>
        )}

        {lockedReason ? (
          <div
            id={LOCKED_REASON_ID}
            data-testid={LOCKED_REASON_ID}
            className="flex items-start gap-2 rounded-lg border border-gray-200 bg-gray-50 px-3.5 py-2.5 text-xs leading-5 text-gray-600"
          >
            <Icon
              icon={IconProp.Lock}
              className="mt-0.5 h-3.5 w-3.5 shrink-0 text-gray-500"
            />
            <span className="min-w-0">{lockedReason}</span>
          </div>
        ) : (
          <></>
        )}

        <ul className="divide-y divide-gray-100 overflow-hidden rounded-lg border border-gray-200 bg-white">
          {SECURITY_TELEMETRY_SOURCE_ROWS.map(
            (row: SecurityTelemetrySourceRow): ReactElement => {
              const source: SecurityTelemetrySource | undefined = sourceOf(
                row.kind,
              );
              const isOn: boolean = source?.isEnabled === true;
              const isSwitchOn: boolean =
                pending[row.kind] !== undefined
                  ? Boolean(pending[row.kind])
                  : isOn;
              const gate: PermissionGateResult = gateFor(source);
              const isAvailable: boolean = isSecurityTelemetrySourceAvailable({
                row,
                isEnterpriseEdition: IS_ENTERPRISE_EDITION,
                isOn,
              });
              const isRowDisabled: boolean =
                isLoading || isBusy || !gate.isAllowed || !isAvailable;
              const status: SecurityTelemetrySourceStatus =
                getSecurityTelemetrySourceStatus({
                  isOn,
                  lastScannedAt: source?.lastScannedAt,
                  lastEventFoundAt: source?.lastEventFoundAt,
                  lastScanResult: source?.lastScanResult,
                  lastError: source?.lastError,
                });
              const isMissingCloudAccount: boolean = needsCloudAccountNote({
                row,
                cloudConnectionCount,
              });
              const badge: SecurityTelemetrySourceBadge =
                getSecurityTelemetrySourceBadge({
                  isAvailable,
                  statusKind: status.kind,
                  isMissingCloudAccount,
                });
              const line: string = statusLine(
                row,
                status,
                isMissingCloudAccount,
              );
              const isRowSaving: boolean = savingKinds.includes(row.kind);
              const isRowSaved: boolean = savedKinds.includes(row.kind);
              const toggleId: string = `${SECURITY_TELEMETRY_SOURCES_CARD_ID}-switch-${row.kind}`;
              const labelId: string = `${SECURITY_TELEMETRY_SOURCES_CARD_ID}-label-${row.kind}`;
              const descriptionId: string = `${SECURITY_TELEMETRY_SOURCES_CARD_ID}-description-${row.kind}`;
              const enterpriseNoteId: string = `${SECURITY_TELEMETRY_SOURCES_CARD_ID}-enterprise-${row.kind}`;
              const describedByIds: Array<string> = [descriptionId];

              if (!isAvailable) {
                describedByIds.push(enterpriseNoteId);
              }

              if (!gate.isAllowed && lockedReason) {
                describedByIds.push(LOCKED_REASON_ID);
              }

              return (
                <li
                  key={row.kind}
                  data-testid={`security-telemetry-source-${row.kind}`}
                  className="grid grid-cols-[auto_minmax(0,1fr)_auto] items-start gap-x-2.5 gap-y-2 px-3 py-4 transition-colors duration-150 ease-out hover:bg-gray-50 sm:gap-x-3.5 sm:gap-y-1.5 sm:px-4"
                >
                  <div
                    aria-hidden="true"
                    className={
                      isSwitchOn && isAvailable
                        ? "mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-indigo-50 text-indigo-600 ring-1 ring-inset ring-indigo-200 sm:row-span-2"
                        : "mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-gray-50 text-gray-500 ring-1 ring-inset ring-gray-200 sm:row-span-2"
                    }
                  >
                    <Icon icon={row.icon} className="h-4 w-4" />
                  </div>

                  <div className="min-w-0 self-center sm:self-start">
                    <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                      <label
                        id={labelId}
                        htmlFor={toggleId}
                        className={
                          isRowDisabled
                            ? "text-sm font-semibold text-gray-900"
                            : "cursor-pointer text-sm font-semibold text-gray-900"
                        }
                      >
                        {translator.translateText(row.title)}
                      </label>
                      {!isLoading ? (
                        <Pill
                          text={badge.text}
                          tone={badge.tone}
                          dataTestId={`security-telemetry-source-pill-${row.kind}`}
                        />
                      ) : (
                        <></>
                      )}
                    </div>
                  </div>

                  <div className="mt-0.5 flex shrink-0 flex-col-reverse items-end gap-1 sm:row-span-2 sm:flex-row sm:items-center sm:gap-2.5">
                    {isRowSaving || isRowSaved ? (
                      <span
                        role="status"
                        data-testid={`security-telemetry-source-saving-${row.kind}`}
                        className={
                          isRowSaving
                            ? "text-xs text-gray-500"
                            : "inline-flex items-center gap-1 text-xs font-medium text-emerald-700"
                        }
                      >
                        {isRowSaving ? (
                          translator.translateText("Saving…")
                        ) : (
                          <>
                            <Icon
                              icon={IconProp.Check}
                              className="h-3.5 w-3.5 shrink-0"
                            />
                            <span>{translator.translateText("Saved")}</span>
                          </>
                        )}
                      </span>
                    ) : (
                      <></>
                    )}
                    <Toggle
                      id={toggleId}
                      ariaLabelledby={labelId}
                      ariaDescribedby={describedByIds.join(" ")}
                      value={isSwitchOn}
                      disabled={isRowDisabled}
                      dataTestId={`security-telemetry-source-toggle-${row.kind}`}
                      onChange={(value: boolean) => {
                        void flip(row.kind, value);
                      }}
                    />
                  </div>

                  <div className="col-span-3 min-w-0 space-y-1.5 sm:col-span-1 sm:col-start-2">
                    <p
                      id={descriptionId}
                      className="text-sm leading-5 text-gray-600"
                    >
                      {translator.translateText(row.description)}
                    </p>

                    {!isAvailable ? (
                      <p
                        id={enterpriseNoteId}
                        className="text-xs leading-5 text-gray-500"
                      >
                        {translator.translateText(NEEDS_ENTERPRISE_NOTE)}
                      </p>
                    ) : (
                      <></>
                    )}

                    {row.ownTrafficNote ? (
                      <p
                        className="text-xs leading-5 text-gray-500"
                        data-testid={`security-telemetry-source-own-traffic-note-${row.kind}`}
                      >
                        {translator.translateText(row.ownTrafficNote)}
                      </p>
                    ) : (
                      <></>
                    )}

                    {countsOwnProbeTraffic({ row, isOn }) &&
                    ownProbeTraffic &&
                    ownProbeTraffic.count > 0 ? (
                      <p
                        className="text-xs leading-5 text-gray-500"
                        data-testid={`security-telemetry-source-own-probe-traffic-${row.kind}`}
                      >
                        {translator.translatePlural(
                          OWN_PROBE_TRAFFIC_SET_ASIDE,
                          ownProbeTraffic.count,
                        )}{" "}
                        <AppLink
                          to={buildOwnProbeTrafficRoute(ownProbeTraffic.window)}
                          className="font-medium text-indigo-600 hover:text-indigo-700"
                        >
                          <span>
                            {translator.translateText(
                              SEE_OWN_PROBE_TRAFFIC_LINK_TEXT,
                            )}
                          </span>
                        </AppLink>
                      </p>
                    ) : (
                      <></>
                    )}

                    {isMissingCloudAccount ? (
                      <p
                        className="text-xs leading-5 text-gray-500"
                        data-testid={`security-telemetry-source-cloud-note-${row.kind}`}
                      >
                        {translator.translateText(NO_CLOUD_ACCOUNT_NOTE)}{" "}
                        <AppLink
                          to={RouteUtil.populateRouteParams(
                            RouteMap[PageMap.CLOUD_CONNECT] as Route,
                          )}
                          className="font-medium text-indigo-600 hover:text-indigo-700"
                        >
                          <span>
                            {translator.translateText(
                              CONNECT_CLOUD_ACCOUNT_LINK_TEXT,
                            )}
                          </span>
                        </AppLink>
                      </p>
                    ) : (
                      <></>
                    )}

                    {line ? (
                      <p
                        className="text-xs leading-5 text-gray-500"
                        data-testid={`security-telemetry-source-status-${row.kind}`}
                      >
                        {line}
                        {/*
                         * A space, not a margin, before the count: read
                         * aloud, the line and its count are two sentences,
                         * never "ago.Found".
                         */}
                        {status.foundInLastCheck > 0 ? " " : ""}
                        {status.foundInLastCheck > 0 ? (
                          <span className="font-medium text-emerald-700">
                            {translator.translateTemplate(
                              "Found in the last check: {{count}}",
                              {
                                count: translator.formatNumber(
                                  status.foundInLastCheck,
                                ),
                              },
                            )}
                          </span>
                        ) : (
                          <></>
                        )}
                      </p>
                    ) : (
                      <></>
                    )}

                    {status.kind ===
                    SecurityTelemetrySourceStatusKind.Failed ? (
                      <p
                        className="rounded-lg bg-amber-50 px-3 py-2 text-xs text-amber-800"
                        data-testid={`security-telemetry-source-last-error-${row.kind}`}
                      >
                        <ErrorSentence
                          template="The last check failed: {{error}}"
                          error={status.error}
                        />
                      </p>
                    ) : (
                      <></>
                    )}

                    {isOn ? (
                      <SkippedArrivalsLine
                        skipped={
                          readScanProgress(source?.lastScanResult).skipped
                        }
                        className="px-3 py-2 text-xs"
                        dataTestId={`security-telemetry-source-skipped-${row.kind}`}
                      />
                    ) : (
                      <></>
                    )}

                    {/*
                     * What an ingestion budget or rate refused of the
                     * traces in the last day (#10431): the check never saw
                     * them. The other kinds read nothing a telemetry budget
                     * refuses.
                     */}
                    {isOn && row.kind === SecurityTelemetrySourceKind.Traces ? (
                      <RefusedTelemetryLines
                        refusals={getRecentRefusedTelemetry({
                          refusals: readSourceRefusedTelemetry({
                            lastScanResult: source?.lastScanResult,
                          }),
                          now: OneUptimeDate.getCurrentDate(),
                        })}
                        showsSource={false}
                        showsOpenBudgets={true}
                        dataTestId={`security-telemetry-source-refused-${row.kind}`}
                      />
                    ) : (
                      <></>
                    )}
                  </div>
                </li>
              );
            },
          )}
        </ul>
      </div>
    </Card>
  );
};

export default SecurityTelemetrySourcesCard;
