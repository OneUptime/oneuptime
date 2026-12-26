import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import SecurityEventConnection from "Common/Models/DatabaseModels/SecurityEventConnection";
import SecurityEventConnectionRun from "Common/Models/DatabaseModels/SecurityEventConnectionRun";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { JSONObject } from "Common/Types/JSON";
import { SecurityConnectorTestReport } from "Common/Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import {
  SecurityEventConnectionRunResult,
  SecurityEventConnectionRunType,
} from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import {
  ConnectorAlertingOnlyControl,
  SecurityEventConnectorDefinition,
  getSecurityEventConnectorDefinition,
} from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import { APP_API_URL } from "Common/UI/Config";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import {
  CONNECTION_TEST_PROGRESS_MESSAGE,
  runConnectionTestRequest,
} from "./ConnectionTestModal";
import ConnectorTestReportView from "./ConnectorTestReportView";
import {
  SECURITY_EVENT_CONNECTION_TEST_ROUTE,
  connectorHealth,
  connectorHealthTooltip,
  connectorNextPoll,
  connectorProviderTitle,
  connectorRecordsTerm,
  connectorScopeImportValue,
  connectorScopeLabel,
  connectorScopeSummary,
  formatConnectionDate,
  readSecurityEventConnectionResult,
  securityEventConnectionRunLabels,
  securityEventConnectionRunStatusLabel,
  validateConnectionRange,
} from "./SecurityEventConnectionDiagnosticsUtil";
import SecurityEventConnectionRunDetails, {
  ConnectionTime,
} from "./SecurityEventConnectionRunDetails";
import ThreatsWaitingLine from "./ThreatsWaiting/ThreatsWaitingLine";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import {
  TemplateValue,
  Translator,
  translatableTerm,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import {
  findDropdownOption,
  getTranslatedDropdownOption,
  readPickedDropdownValue,
} from "Common/UI/Components/Dropdown/DropdownChoices";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getReaderNumberLocale } from "Common/Types/DateLanguage";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

export interface ComponentProps {
  connection: SecurityEventConnection;
  canRun: boolean;
  disabledReason?: string | undefined;
  onClose: () => void;
  onUpdated: () => void;
  /*
   * "poll" queues a poll as soon as the modal opens (the table's Run now
   * action); "test" runs the synchronous connection test on open.
   */
  initialAction?: "test" | "poll" | undefined;
}

function localDateInput(date: Date): string {
  return new Date(date.getTime() - date.getTimezoneOffset() * 60_000)
    .toISOString()
    .slice(0, 16);
}

/*
 * One diagnostics modal for every provider. Wording that depends on the
 * provider comes from the catalog: the record name ("Preview detections")
 * and, for a provider with its own alertingOnly presentation, that control's
 * words ("Data to import", "Import alerts and detections").
 *
 * Test connection here is synchronous (the API runs it, no worker involved)
 * and its checklist renders inline, so the modal can say "no worker is
 * consuming the queue" in exactly the situation where a queued test would
 * hang forever.
 */
const SecurityEventConnectionDiagnostics: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [connection, setConnection] = useState<SecurityEventConnection>(
    props.connection,
  );
  const [runs, setRuns] = useState<Array<SecurityEventConnectionRun>>([]);

  /*
   * The runs' columns as wide as a person makes them (Common's
   * Table/ColumnResize): a run and its details give way, a time or a count
   * never.
   */
  const runColumns: ResizableColumns = useResizableColumns({
    tableKey: "security-connection-runs-table",
    columns: [
      { id: "run", cellNumber: 1 },
      { id: "started", cellNumber: 2 },
      { id: "status", cellNumber: 3 },
      { id: "returned", cellNumber: 4 },
      { id: "details", cellNumber: 5 },
    ],
  });
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isSubmitting, setIsSubmitting] = useState<boolean>(false);
  const [isTesting, setIsTesting] = useState<boolean>(false);
  const [testReport, setTestReport] =
    useState<SecurityConnectorTestReport | null>(null);
  const [testError, setTestError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [pollingRevision, setPollingRevision] = useState<number>(0);
  const [rangePreset, setRangePreset] = useState<string>("24");
  // The historical import's windows, in the reader's language.
  const rangeOptions: Array<DropdownOption> = [
    getTranslatedDropdownOption(
      "1",
      translator.translateText("Last hour") || "Last hour",
    ),
    getTranslatedDropdownOption(
      "24",
      translator.translateText("Last 24 hours") || "Last 24 hours",
    ),
    getTranslatedDropdownOption(
      "168",
      translator.translateText("Last 7 days") || "Last 7 days",
    ),
    getTranslatedDropdownOption(
      "custom",
      translator.translateText("Custom range") || "Custom range",
    ),
  ];
  const [startTime, setStartTime] = useState<string>(() => {
    return localDateInput(new Date(Date.now() - 24 * 60 * 60_000));
  });
  const [endTime, setEndTime] = useState<string>(() => {
    return localDateInput(new Date());
  });
  const [confirmImport, setConfirmImport] = useState<boolean>(false);
  const mounted: React.MutableRefObject<boolean> = useRef<boolean>(true);
  const requestSequence: React.MutableRefObject<number> = useRef<number>(0);
  const initialActionStarted: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  const updatedCallback: React.MutableRefObject<() => void> = useRef(
    props.onUpdated,
  );
  updatedCallback.current = props.onUpdated;

  const definition: SecurityEventConnectorDefinition | undefined =
    getSecurityEventConnectorDefinition(connection.provider);
  const providerTitle: string = connectorProviderTitle(
    connection.provider || "",
  );
  // "detections", in each sentence's own language.
  const records: TemplateValue = connectorRecordsTerm(definition);
  const scopeControl: ConnectorAlertingOnlyControl | undefined =
    definition?.supportsAlertingOnlyToggle
      ? definition.alertingOnlyControl
      : undefined;
  // "alerts and detections", or the records without a scope control.
  const importWhat: TemplateValue = connectorScopeImportValue(
    definition,
    connection.alertingOnly,
  );

  const refreshHistory: () => Promise<boolean> =
    useCallback(async (): Promise<boolean> => {
      const sequence: number = ++requestSequence.current;
      try {
        const [history, freshConnection]: [
          ListResult<SecurityEventConnectionRun>,
          SecurityEventConnection | null,
        ] = await Promise.all([
          ModelAPI.getList<SecurityEventConnectionRun>({
            modelType: SecurityEventConnectionRun,
            query: {
              projectId: props.connection.projectId!,
              securityEventConnectionId: props.connection.id!,
            },
            limit: 20,
            skip: 0,
            sort: { createdAt: SortOrder.Descending },
            select: {
              _id: true,
              securityEventConnectionId: true,
              createdAt: true,
              type: true,
              status: true,
              startedAt: true,
              completedAt: true,
              request: true,
              result: true,
              error: true,
              requestedByUserId: true,
            },
          }),
          /*
           * `secrets` is never selected: the column is write-only on the
           * model and this modal has no use for it.
           */
          ModelAPI.getItem<SecurityEventConnection>({
            modelType: SecurityEventConnection,
            id: props.connection.id!,
            select: {
              _id: true,
              projectId: true,
              name: true,
              provider: true,
              createdAt: true,
              isEnabled: true,
              pollIntervalInMinutes: true,
              alertingOnly: true,
              lastPolledAt: true,
              lastSuccessfulPollAt: true,
              lastEventIngestedAt: true,
              lastPollResult: true,
              lastError: true,
            },
          }),
        ]);
        if (!mounted.current || sequence !== requestSequence.current) {
          return false;
        }
        setRuns(history.data);
        setHistoryError(null);
        if (freshConnection) {
          setConnection(freshConnection);
        }
        setSelectedRunId((current: string | null): string | null => {
          return history.data.some(
            (run: SecurityEventConnectionRun): boolean => {
              return run.id?.toString() === current;
            },
          )
            ? current
            : history.data[0]?.id?.toString() || null;
        });
        setIsLoading(false);
        return history.data.some((run: SecurityEventConnectionRun): boolean => {
          return run.status === "queued" || run.status === "running";
        });
      } catch (err) {
        if (mounted.current && sequence === requestSequence.current) {
          setHistoryError(API.getFriendlyErrorMessage(err as Error));
          setIsLoading(false);
        }
        return true;
      }
    }, [
      props.connection.id?.toString(),
      props.connection.projectId?.toString(),
    ]);

  const runTest: () => Promise<void> = async (): Promise<void> => {
    if (!props.canRun || isTesting) {
      return;
    }
    setIsTesting(true);
    /*
     * A new test replaces the last outcome: a failed re-run must not leave
     * the previous checklist on screen next to its error.
     */
    setTestReport(null);
    setTestError(null);
    try {
      const report: SecurityConnectorTestReport =
        await runConnectionTestRequest({
          route: SECURITY_EVENT_CONNECTION_TEST_ROUTE,
          body: { connectionId: props.connection.id!.toString() },
        });
      if (!mounted.current) {
        return;
      }
      setTestReport(report);
      // The API records the test as a run row; show it in history now.
      setPollingRevision((value: number): number => {
        return value + 1;
      });
      updatedCallback.current();
    } catch (err) {
      if (mounted.current) {
        setTestError(API.getFriendlyErrorMessage(err as Error));
      }
    } finally {
      if (mounted.current) {
        setIsTesting(false);
      }
    }
  };

  const submitRun: (
    type: SecurityEventConnectionRunType,
  ) => Promise<void> = async (
    type: SecurityEventConnectionRunType,
  ): Promise<void> => {
    if (!props.canRun || isSubmitting) {
      return;
    }
    const hasRange: boolean = type === "preview" || type === "backfill";
    const validationError: string | null = hasRange
      ? validateConnectionRange(startTime, endTime)
      : null;
    if (validationError) {
      setError(translator.translateText(validationError) || validationError);
      return;
    }
    setIsSubmitting(true);
    setConfirmImport(false);
    setError(null);
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromURL(APP_API_URL).addRoute(
            `/security-event-connection/${props.connection.id!.toString()}/run`,
          ),
          headers: ModelAPI.getCommonHeaders(),
          data: {
            type,
            ...(hasRange
              ? {
                  startTime: new Date(startTime).toISOString(),
                  endTime: new Date(endTime).toISOString(),
                }
              : {}),
          },
        });
      if (response instanceof HTTPErrorResponse) {
        throw response;
      }
      const runId: unknown = response.data["runId"];
      if (typeof runId !== "string" || !runId) {
        throw new Error(
          translator.translateText(
            "The run was not returned by the server. Refresh run history before trying again.",
          ),
        );
      }
      if (!mounted.current) {
        return;
      }
      setSelectedRunId(runId);
      setPollingRevision((value: number): number => {
        return value + 1;
      });
      updatedCallback.current();
    } catch (err) {
      if (mounted.current) {
        setError(API.getFriendlyErrorMessage(err as Error));
      }
    } finally {
      if (mounted.current) {
        setIsSubmitting(false);
      }
    }
  };

  useEffect(() => {
    mounted.current = true;
    let stopped: boolean = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh: () => Promise<void> = async (): Promise<void> => {
      const pending: boolean = await refreshHistory();
      if (mounted.current && !stopped) {
        timer = setTimeout(
          () => {
            void refresh();
          },
          pending ? 3000 : 15000,
        );
      }
    };
    void refresh();
    return (): void => {
      stopped = true;
      mounted.current = false;
      requestSequence.current++;
      if (timer) {
        clearTimeout(timer);
      }
    };
  }, [refreshHistory, pollingRevision]);

  useEffect(() => {
    if (props.initialAction && !initialActionStarted.current) {
      initialActionStarted.current = true;
      if (props.initialAction === "test") {
        void runTest();
      } else {
        void submitRun(props.initialAction);
      }
    }
  }, []);

  const selectedRun: SecurityEventConnectionRun | undefined = runs.find(
    (run: SecurityEventConnectionRun): boolean => {
      return run.id?.toString() === selectedRunId;
    },
  );
  const hasPendingRun: boolean = runs.some(
    (run: SecurityEventConnectionRun): boolean => {
      return run.status === "queued" || run.status === "running";
    },
  );
  const disableActions: boolean =
    !props.canRun ||
    isLoading ||
    isSubmitting ||
    hasPendingRun ||
    Boolean(selectedRunId && !selectedRun);
  const nextPoll: Date | null = connectorNextPoll(connection);
  const rangeError: string | null = validateConnectionRange(startTime, endTime);
  const health: string = connectorHealth(connection);
  /*
   * Each run header names its column, and its resize edge, in the reader's
   * words. The first column says what kind of run each row is (Poll,
   * Test connection): "Type", since "Run" is the verb on the product's Run
   * buttons in most languages ("Ausführen").
   */
  const runTitle: string = translator.translateText("Type") || "Type";
  const startedTitle: string =
    translator.translateText("Started (UTC)") || "Started (UTC)";
  const statusTitle: string = translator.translateText("Status") || "Status";
  const returnedTitle: string =
    translator.translateText("Returned / imported") || "Returned / imported";
  const detailsTitle: string = translator.translateText("Details") || "Details";

  const setPreset: (value: string) => void = (value: string): void => {
    setRangePreset(value);
    setConfirmImport(false);
    if (value !== "custom") {
      const now: Date = new Date();
      setStartTime(
        localDateInput(new Date(now.getTime() - Number(value) * 60 * 60_000)),
      );
      setEndTime(localDateInput(now));
    }
  };

  return (
    <Modal
      title={translator.translateTemplate("Connection diagnostics: {{name}}", {
        name: connection.name || providerTitle,
      })}
      isTitleTranslated={true}
      description={translator.translateTemplate(
        "Check access, inspect what {{provider}} returns, and review imports. Times are shown in UTC; hover a time for your local clock.",
        { provider: providerTitle },
      )}
      modalWidth={ModalWidth.Large}
      onClose={(): void => {
        updatedCallback.current();
        props.onClose();
      }}
      closeButtonText="Close"
    >
      <div className="space-y-6">
        <section
          aria-label={translator.translateText("Scheduled polling")}
          className="rounded-md border border-gray-200 p-4"
        >
          <h3 className="text-base font-semibold text-gray-900">
            {translator.translateText("Scheduled polling")}
          </h3>
          <p className="mt-1 text-sm text-gray-700">
            <span
              title={translator.translateText(connectorHealthTooltip(health))}
            >
              {translator.translateText(health)}
            </span>
            <InlineSeparator />
            {connection.isEnabled
              ? translator.translatePlural(
                  {
                    one: "Enabled, every minute",
                    other: "Enabled, every {{count}} minutes",
                  },
                  connection.pollIntervalInMinutes || 5,
                )
              : translator.translateText("Disabled")}
          </p>
          <dl className="mt-3 grid gap-3 text-sm sm:grid-cols-2">
            <div>
              <dt className="text-gray-500">
                {translator.translateText("Provider")}
              </dt>
              <dd>{providerTitle}</dd>
            </div>
            <div>
              <dt className="text-gray-500">
                {translator.translateText("Last attempt (UTC)")}
              </dt>
              <dd>
                <ConnectionTime value={connection.lastPolledAt} />
              </dd>
            </div>
            <div>
              <dt className="text-gray-500">
                {translator.translateText("Last successful poll (UTC)")}
              </dt>
              <dd>
                <ConnectionTime value={connection.lastSuccessfulPollAt} />
              </dd>
            </div>
            <div>
              <dt className="text-gray-500">
                {translator.translateText("Last event imported (UTC)")}
              </dt>
              <dd>
                <ConnectionTime value={connection.lastEventIngestedAt} />
              </dd>
            </div>
            <div>
              <dt className="text-gray-500">
                {translator.translateText("Next scheduled poll (UTC)")}
              </dt>
              <dd>
                {!connection.isEnabled ? (
                  translator.translateText("Paused")
                ) : nextPoll ? (
                  <TranslatedSentence
                    template="{{time}} (approximate)"
                    slots={{ time: <ConnectionTime value={nextPoll} /> }}
                  />
                ) : (
                  translator.translateText("Next worker tick")
                )}
              </dd>
            </div>
            {definition?.supportsAlertingOnlyToggle && (
              <div>
                <dt className="text-gray-500">
                  {translator.translateText(connectorScopeLabel(definition))}
                </dt>
                <dd>
                  {translator.translateText(
                    connectorScopeSummary(definition, connection.alertingOnly),
                  )}
                </dd>
              </div>
            )}
          </dl>
          {connection.isEnabled && (
            <ThreatsWaitingLine
              result={connection.lastPollResult}
              className="mt-3"
            />
          )}
          <p className="mt-3 text-xs text-gray-500">
            {translator.translateText(
              "Enabled controls the schedule. Poll outcomes include Run now; review scheduled runs in history to confirm recurring polling.",
            )}{" "}
            {scopeControl
              ? translator.translateTemplate(
                  "To import {{nonAlerting}} too, select {{nonAlertingLabel}} under {{control}} using Edit connection.",
                  {
                    nonAlerting: translatableTerm(
                      scopeControl.nonAlertingLabel,
                      { inSentence: true },
                    ),
                    nonAlertingLabel: translatableTerm(
                      scopeControl.nonAlertingLabel,
                    ),
                    control: translatableTerm(scopeControl.title),
                  },
                )
              : translator.translateText(
                  "Change settings using Edit connection.",
                )}
          </p>
        </section>

        <section
          aria-label={translator.translateText("On-demand checks")}
          className="space-y-3"
        >
          <div className="flex flex-wrap gap-2">
            <Button
              title="Test connection"
              buttonStyle={ButtonStyleType.OUTLINE}
              disabled={!props.canRun || isTesting}
              isLoading={isTesting}
              tooltip={props.disabledReason}
              onClick={(): void => {
                void runTest();
              }}
            />
            <Button
              title="Run now"
              buttonStyle={ButtonStyleType.OUTLINE}
              disabled={disableActions}
              tooltip={props.disabledReason}
              onClick={(): void => {
                void submitRun("poll");
              }}
            />
          </div>
          <p className="text-sm text-gray-600">
            {scopeControl
              ? translator.translateTemplate(
                  "Test connection checks access to {{provider}}, what it has available to import with and without {{nonAlertingLabel}}, and whether OneUptime's workers and scheduler are running. It runs immediately and imports nothing. Run now imports the next poll window immediately, including when the schedule is paused.",
                  {
                    provider: providerTitle,
                    nonAlertingLabel: translatableTerm(
                      scopeControl.nonAlertingLabel,
                    ),
                  },
                )
              : translator.translateTemplate(
                  "Test connection checks access to {{provider}}, what it has available to import, and whether OneUptime's workers and scheduler are running. It runs immediately and imports nothing. Run now imports the next poll window immediately, including when the schedule is paused.",
                  { provider: providerTitle },
                )}
          </p>
          {!props.canRun && (
            <p className="text-sm text-gray-500">
              {props.disabledReason ||
                translator.translateText(
                  "Only Project Owners, Project Admins, and Security Admins can start runs. You can still review run history.",
                )}
            </p>
          )}
          {isTesting && (
            <p role="status" className="text-sm text-gray-600">
              {translator.translateText(CONNECTION_TEST_PROGRESS_MESSAGE)}
            </p>
          )}
          {testError && !isTesting && <ErrorMessage message={testError} />}
          {testReport && !isTesting && (
            <ConnectorTestReportView
              report={testReport}
              providerTitle={providerTitle}
            />
          )}
          {isSubmitting && (
            <p role="status" className="text-sm text-gray-600">
              {translator.translateText("Starting run…")}
            </p>
          )}
          {hasPendingRun && (
            <p className="text-sm text-gray-600">
              {translator.translateText(
                "A run is already queued or running. New actions are available when it finishes.",
              )}
            </p>
          )}
        </section>

        {error && <ErrorMessage message={error} />}
        {historyError && <ErrorMessage message={historyError} />}
        {selectedRun && (
          <SecurityEventConnectionRunDetails
            run={selectedRun}
            provider={connection.provider}
          />
        )}
        {!selectedRun && selectedRunId && !error && !historyError && (
          <p role="status" className="text-sm text-gray-600">
            {translator.translateText(
              "Waiting for the run to appear in history…",
            )}
          </p>
        )}

        <section
          aria-label={translator.translateText("Historical records")}
          className="space-y-3 rounded-md border border-gray-200 p-4"
        >
          <h3 className="text-base font-semibold text-gray-900">
            {translator.translateTemplate("Find historical {{records}}", {
              records,
            })}
          </h3>
          <p className="text-sm text-gray-600">
            {translator.translateTemplate(
              "Preview a window before importing. The first scheduled poll looks back 24 hours; older {{records}} need a historical import. Choose up to 7 days per run. When Last Error says polling moved past a minute it could not read in full, import that minute here to recover what one run can read.",
              { records },
            )}
          </p>
          <label
            className="block text-sm font-medium text-gray-700"
            htmlFor="security-event-connection-range"
          >
            {translator.translateText("Time range")}
          </label>
          <Dropdown
            inputId="security-event-connection-range"
            className="relative w-full overflow-visible"
            options={rangeOptions}
            value={findDropdownOption(rangeOptions, rangePreset)}
            // A window is always chosen: a preset or a range of its own.
            isClearable={false}
            onChange={(
              next: DropdownValue | Array<DropdownValue> | null,
            ): void => {
              const picked: string | null = readPickedDropdownValue(next);

              if (picked !== null && picked !== rangePreset) {
                setPreset(picked);
              }
            }}
          />
          <div className="grid gap-3 sm:grid-cols-2">
            <div>
              <label
                className="block text-sm text-gray-700"
                htmlFor="security-event-connection-start"
              >
                {translator.translateText("Start (your local time)")}
              </label>
              <input
                id="security-event-connection-start"
                type="datetime-local"
                value={startTime}
                className="mt-1 block w-full rounded-md border border-gray-300 p-2 text-sm"
                onChange={(
                  event: React.ChangeEvent<HTMLInputElement>,
                ): void => {
                  setStartTime(event.target.value);
                  setRangePreset("custom");
                  setConfirmImport(false);
                }}
              />
            </div>
            <div>
              <label
                className="block text-sm text-gray-700"
                htmlFor="security-event-connection-end"
              >
                {translator.translateText("End (your local time)")}
              </label>
              <input
                id="security-event-connection-end"
                type="datetime-local"
                value={endTime}
                className="mt-1 block w-full rounded-md border border-gray-300 p-2 text-sm"
                onChange={(
                  event: React.ChangeEvent<HTMLInputElement>,
                ): void => {
                  setEndTime(event.target.value);
                  setRangePreset("custom");
                  setConfirmImport(false);
                }}
              />
            </div>
          </div>
          {rangeError && (
            <p role="alert" className="text-sm text-red-700">
              {translator.translateText(rangeError)}
            </p>
          )}
          <div className="flex flex-wrap gap-2">
            <Button
              title={translator.translateTemplate("Preview {{records}}", {
                records,
              })}
              isTitleTranslated={true}
              buttonStyle={ButtonStyleType.OUTLINE}
              disabled={disableActions || Boolean(rangeError)}
              onClick={(): void => {
                void submitRun("preview");
              }}
            />
            <Button
              title="Import this time range"
              buttonStyle={ButtonStyleType.OUTLINE}
              disabled={disableActions || Boolean(rangeError)}
              onClick={(): void => {
                setConfirmImport(true);
              }}
            />
          </div>
          {confirmImport && !rangeError && (
            <div
              role="group"
              aria-label={translator.translateText("Confirm historical import")}
              className="space-y-3 rounded-md bg-indigo-50 p-3 text-sm text-gray-800"
            >
              <p>
                {translator.translateTemplate(
                  "Import {{what}} from {{start}} to {{end}} into OneUptime? Imported events become available to security rules and monitors. Already imported {{records}} are skipped.",
                  {
                    what: importWhat,
                    start: formatConnectionDate(new Date(startTime)),
                    end: formatConnectionDate(new Date(endTime)),
                    records,
                  },
                  // Each time reads as written in a right-to-left sentence.
                  { setsValuesApart: true },
                )}
              </p>
              <div className="flex flex-wrap gap-2">
                <Button
                  title="Confirm import"
                  buttonStyle={ButtonStyleType.PRIMARY}
                  disabled={disableActions}
                  onClick={(): void => {
                    void submitRun("backfill");
                  }}
                />
                <Button
                  title="Cancel import"
                  buttonStyle={ButtonStyleType.OUTLINE}
                  onClick={(): void => {
                    setConfirmImport(false);
                  }}
                />
              </div>
            </div>
          )}
        </section>

        <section
          aria-label={translator.translateText("Run history")}
          className="space-y-3"
        >
          {/*
           * Refresh history shares the heading's line, and what the list
           * holds runs under both, 4px under the heading, as Scheduled
           * polling's sentence is. Under a row as tall as the link (40px
           * with its padding) the sentence sat 20px below its heading; in a
           * column beside the link a phone squeezed it into four lines.
           */}
          <div data-testid="security-connection-run-history-header">
            <div className="flex items-center justify-between gap-2">
              <h3 className="min-w-0 text-base font-semibold text-gray-900">
                {translator.translateText("Recent runs")}
              </h3>
              {/* Its text on the heading's line, its padding hanging over it. */}
              <div className="-my-2 flex flex-shrink-0 items-center">
                <Button
                  title="Refresh history"
                  buttonStyle={ButtonStyleType.LINK}
                  onClick={(): void => {
                    setError(null);
                    void refreshHistory();
                  }}
                />
              </div>
            </div>
            <p className="mt-1 text-xs text-gray-500">
              {translator.translateText(
                "The 20 most recent runs, including connection tests and previews. Times are shown in UTC; hover a time for your local clock.",
              )}
            </p>
          </div>
          {isLoading && (
            <p role="status">
              {translator.translateText("Loading run history…")}
            </p>
          )}
          {!isLoading && runs.length === 0 && (
            <p className="text-sm text-gray-500">
              {translator.translateText(
                "No runs recorded yet. Older polls may not have diagnostic history.",
              )}
            </p>
          )}
          {runs.length > 0 && (
            <div className="overflow-x-auto">
              {runColumns.styles}
              <table
                className={`${runColumns.getTableWidthClassName("min-w-full")} text-start text-sm`}
                {...runColumns.tableAttributes}
              >
                <thead className="border-b border-gray-200 text-gray-500">
                  <tr>
                    <ResizableHeaderCell
                      className="py-2 pe-3"
                      resize={runColumns.getResize(
                        "run",
                        runTitle,
                        ColumnWidthKind.Name,
                      )}
                    >
                      <span>{runTitle}</span>
                    </ResizableHeaderCell>
                    <ResizableHeaderCell
                      className="py-2 pe-3"
                      resize={runColumns.getResize(
                        "started",
                        startedTitle,
                        ColumnWidthKind.Whole,
                      )}
                    >
                      <span>{startedTitle}</span>
                    </ResizableHeaderCell>
                    <ResizableHeaderCell
                      className="py-2 pe-3"
                      resize={runColumns.getResize(
                        "status",
                        statusTitle,
                        ColumnWidthKind.Whole,
                      )}
                    >
                      <span>{statusTitle}</span>
                    </ResizableHeaderCell>
                    <ResizableHeaderCell
                      className="py-2 pe-3"
                      resize={runColumns.getResize(
                        "returned",
                        returnedTitle,
                        ColumnWidthKind.Whole,
                      )}
                    >
                      <span>{returnedTitle}</span>
                    </ResizableHeaderCell>
                    <ResizableHeaderCell
                      className="py-2"
                      resize={runColumns.getResize(
                        "details",
                        detailsTitle,
                        ColumnWidthKind.Prose,
                      )}
                    >
                      <span>{detailsTitle}</span>
                    </ResizableHeaderCell>
                  </tr>
                </thead>
                <tbody>
                  {runs.map((run: SecurityEventConnectionRun): ReactElement => {
                    const result: SecurityEventConnectionRunResult | null =
                      run.type === "test"
                        ? null
                        : readSecurityEventConnectionResult(run.result);
                    return (
                      <tr
                        key={run.id?.toString()}
                        className="border-b border-gray-100"
                      >
                        <td className="py-2 pe-3">
                          {translator.translateText(
                            securityEventConnectionRunLabels[
                              run.type || "poll"
                            ],
                          )}
                          <div className="text-xs text-gray-500">
                            {run.requestedByUserId
                              ? translator.translateText("Requested on demand")
                              : translator.translateText("Scheduled")}
                          </div>
                        </td>
                        <td className="whitespace-nowrap py-2 pe-3">
                          <ConnectionTime
                            value={run.startedAt}
                            emptyText={translationKey("Not started")}
                          />
                        </td>
                        <td className="py-2 pe-3">
                          {securityEventConnectionRunStatusLabel(
                            run.status || "queued",
                            translator,
                          )}
                        </td>
                        <td className="py-2 pe-3">
                          {/*
                           * Grouped as the run's own figures are ("12.345"
                           * in German), so a row and its details agree.
                           */}
                          {result ? (
                            `${result.fetchedCount.toLocaleString(
                              getReaderNumberLocale(),
                            )} / ${result.ingestedCount.toLocaleString(
                              getReaderNumberLocale(),
                            )}`
                          ) : (
                            <TableEmptyValue />
                          )}
                        </td>
                        <td className="py-2">
                          <Button
                            title="View run"
                            buttonStyle={ButtonStyleType.LINK}
                            onClick={(): void => {
                              setSelectedRunId(run.id!.toString());
                            }}
                          />
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </section>
      </div>
    </Modal>
  );
};

export default SecurityEventConnectionDiagnostics;
