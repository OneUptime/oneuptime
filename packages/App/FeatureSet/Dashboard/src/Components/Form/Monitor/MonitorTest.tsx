import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import Probe from "Common/Models/DatabaseModels/Probe";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import { JSONObject } from "Common/Types/JSON";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import ObjectID from "Common/Types/ObjectID";
import MonitorTest from "Common/Models/DatabaseModels/MonitorTest";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import MonitorProbe, {
  MonitorStepProbeResponse,
} from "Common/Models/DatabaseModels/MonitorProbe";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import API from "Common/UI/Utils/API/API";
import ButtonType from "Common/UI/Components/Button/ButtonTypes";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Loader, { LoaderType } from "Common/UI/Components/Loader/Loader";
import SummaryInfo from "../../Monitor/SummaryView/SummaryInfo";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  createTranslator,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import MonitorTestVerdict from "./MonitorTestVerdict";
import { WhoIsToldDraftInput } from "../../Monitor/Overview/WhoIsToldApi";
import { getDraftLabelIds } from "../../Monitor/Overview/MonitorDraftWhoIsTold";

/*
 * Stepped fast polling schedule for on-demand monitor tests.
 *
 * Instead of waiting a flat 15 seconds before the very first check, the
 * dashboard starts polling after 2 seconds and backs off smoothly up to 8s
 * over the same 2.5-minute total timeout budget (150,000ms). Exported so tests
 * can advance fake timers using the exact schedule without magic numbers.
 */
export const MONITOR_TEST_POLL_SCHEDULE_IN_MS: ReadonlyArray<number> = [
  2000, 2000, 3000, 5000, 8000,
];
export const MONITOR_TEST_POLL_INTERVAL_IN_MS: number =
  MONITOR_TEST_POLL_SCHEDULE_IN_MS[0]!;
export const MONITOR_TEST_TOTAL_TIMEOUT_IN_MS: number = 150000;

export function getMonitorTestPollDelayInMs(attemptIndex: number): number {
  const clampedIndex: number = Math.max(
    0,
    Math.min(attemptIndex, MONITOR_TEST_POLL_SCHEDULE_IN_MS.length - 1),
  );

  return MONITOR_TEST_POLL_SCHEDULE_IN_MS[clampedIndex]!;
}

// How many stepped polls fit into the 2.5-minute timeout budget (22).
export const MONITOR_TEST_MAX_POLL_ATTEMPTS: number = ((): number => {
  let elapsed: number = 0;
  let attempts: number = 0;

  while (elapsed < MONITOR_TEST_TOTAL_TIMEOUT_IN_MS) {
    elapsed += getMonitorTestPollDelayInMs(attempts);
    attempts++;
  }

  return attempts;
})();

export const MONITOR_TEST_STAGE_LABELS: ReadonlyArray<string> = [
  translationKey("Queued"),
  translationKey("Checking"),
  translationKey("Evaluating criteria"),
];

export function getMonitorTestStageIndex(data: {
  hasCreatedTest: boolean;
  pollAttempt: number;
}): number {
  if (!data.hasCreatedTest || data.pollAttempt < 1) {
    return 0;
  }

  if (data.pollAttempt < 3) {
    return 1;
  }

  return 2;
}

const ENGLISH_TRANSLATOR: Translator = createTranslator(undefined);

/*
 * Formats elapsed test time as "0:04" using the reader's digits.
 */
export function formatMonitorTestElapsedTime(
  elapsedSeconds: number,
  translator: Translator = ENGLISH_TRANSLATOR,
): string {
  const totalSeconds: number = Math.max(0, Math.floor(elapsedSeconds));
  const minutes: number = Math.floor(totalSeconds / 60);
  const seconds: number = totalSeconds % 60;
  const formattedMinutes: string = translator.formatNumber(minutes);
  const formattedSeconds: string =
    seconds < 10
      ? `${translator.formatNumber(0)}${translator.formatNumber(seconds)}`
      : translator.formatNumber(seconds);

  return `${formattedMinutes}:${formattedSeconds}`;
}

/*
 * What the budget running out says (#6836). Most often no probe picked the
 * test up - the probe chosen is offline - so it says where to look, and
 * what else to try, rather than "try again later".
 */
export const MONITOR_TEST_TIMED_OUT_MESSAGE: string = translationKey(
  "The test did not finish in time. The probe may be offline: check it under Probes, or pick another probe, then test again.",
);

// The dialog's words, said where they are drawn.
export const MONITOR_TEST_WORDS: Readonly<{
  description: string;
  probeDescription: string;
  onlyProbe: string;
  resultDescription: string;
}> = {
  description: translationKey("Runs one check now, and shows what it finds."),
  probeDescription: translationKey("Where the check runs from."),
  onlyProbe: translationKey("The check runs from {{probe}}."),
  resultDescription: translationKey(
    "What one check found, and what would follow.",
  ),
};

export interface ComponentProps {
  monitorId?: ObjectID | undefined;
  monitorSteps: MonitorSteps;
  monitorType: MonitorType;
  probes: Array<Probe>;
  /*
   * The probes that check this monitor, the likeliest first (#7985): the
   * probes Create Monitor's form has picked, or the monitor's own, the one
   * its summary shows first. The test starts on the first of them it
   * offers; a project with one probe starts on that one, and asks nothing.
   */
  preferredProbeIds?: Array<string> | undefined;
  /*
   * For what would follow the result (#7074): a monitor not created yet is
   * read as the form holds it, by its name and labels. A saved monitor's
   * are read from it.
   */
  monitorName?: string | undefined;
  labels?: Array<unknown> | undefined;
  buttonSize: ButtonSize;
  /*
   * Custom button label when embedded in a specific setup block (such as
   * "Test Connection" inside Database Health). Defaults to "Test Monitor".
   */
  buttonTitle?: string | undefined;
  isButtonTitleTranslated?: boolean | undefined;
  isTitleHiddenOnPhone?: boolean | undefined;
  dataTestId?: string | undefined;
  /*
   * Classes for the wrapper around the trigger button. None by default: the
   * button has no margin of its own, and the row it sits in spaces it.
   */
  className?: string | undefined;
}

/*
 * The probe Test Monitor starts on (#7985): the first preferred probe it
 * offers, else the only probe there is, else none - the person picks. It
 * opened on an empty Select Probe in a project with one probe, and with
 * the form's two probes already picked.
 */
export function getStartingTestProbeId(data: {
  probes: ReadonlyArray<Probe>;
  preferredProbeIds?: ReadonlyArray<string> | undefined;
}): string | undefined {
  const offered: Array<string> = data.probes
    .map((probe: Probe): string => {
      return probe._id?.toString() || "";
    })
    .filter((id: string): boolean => {
      return Boolean(id);
    });

  for (const id of data.preferredProbeIds || []) {
    if (offered.includes(id)) {
      return id;
    }
  }

  return offered.length === 1 ? offered[0] : undefined;
}

/*
 * The probes a form or a monitor holds, as ids: a picker's values, the
 * monitor's own probe rows (their probeId), or ids as they come.
 */
export function toProbeIds(values: unknown): Array<string> {
  if (!Array.isArray(values)) {
    return [];
  }

  const ids: Array<string> = [];

  for (const value of values) {
    let id: string = "";

    if (typeof value === "string") {
      id = value;
    } else if (value instanceof ObjectID) {
      id = value.toString();
    } else if (value && typeof value === "object") {
      const item: { value?: unknown; _id?: unknown; probeId?: unknown } =
        value as { value?: unknown; _id?: unknown; probeId?: unknown };
      const raw: unknown = item.probeId ?? item.value ?? item._id;
      id = raw ? String(raw) : "";
    }

    if (id && !ids.includes(id)) {
      ids.push(id);
    }
  }

  return ids;
}

/*
 * The probes that check a monitor, switched on, oldest first. None when
 * they cannot be read: Test Monitor then starts as it would with none.
 */
export async function getCheckingProbeIds(
  monitorId: ObjectID,
): Promise<Array<string>> {
  try {
    const result: ListResult<MonitorProbe> = await ModelAPI.getList({
      modelType: MonitorProbe,
      query: { monitorId: monitorId },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: { probeId: true, isEnabled: true },
      sort: { createdAt: SortOrder.Ascending },
    });

    return toProbeIds(
      result.data.filter((row: MonitorProbe): boolean => {
        return row.isEnabled !== false;
      }),
    );
  } catch {
    return [];
  }
}

const MonitorTestForm: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [showTestModal, setShowTestModal] = useState<boolean>(false);
  const [showResultModal, setShowResultModal] = useState<boolean>(false);
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);
  const [monitorStepProbeResponse, setMonitorStepProbeResponse] =
    useState<MonitorStepProbeResponse | null>(null);
  // The probe the test runs on, named in its result and kept for Run Again.
  const [testedProbeName, setTestedProbeName] = useState<string | undefined>(
    undefined,
  );
  const [lastProbeId, setLastProbeId] = useState<ObjectID | null>(null);
  const [elapsedSeconds, setElapsedSeconds] = useState<number>(0);
  const [pollAttempt, setPollAttempt] = useState<number>(0);
  const [hasCreatedTest, setHasCreatedTest] = useState<boolean>(false);
  /*
   * The steps as the test ran them: what would follow the result is read
   * for them, not for whatever the form holds by the time it arrives.
   */
  const [testedSteps, setTestedSteps] = useState<MonitorSteps | null>(null);

  /*
   * The stepped poll timeout and elapsed-second timer currently in flight,
   * paired with a monotonic run id so closing, re-running, or unmounting
   * cancels every pending timer and ignores any late promise resolution.
   */
  const pollTimeoutRef: React.MutableRefObject<NodeJS.Timeout | null> =
    useRef<NodeJS.Timeout | null>(null);
  const elapsedTimerRef: React.MutableRefObject<NodeJS.Timeout | null> =
    useRef<NodeJS.Timeout | null>(null);
  const activeRunIdRef: React.MutableRefObject<number> = useRef<number>(0);

  /*
   * The create round trip happens before there is a timer to cancel, so
   * unmounting during it would otherwise start a poll that nothing owns.
   */
  const isMountedRef: React.MutableRefObject<boolean> = useRef<boolean>(true);

  type StopPollingFunction = () => void;
  const stopPolling: StopPollingFunction = (): void => {
    activeRunIdRef.current = activeRunIdRef.current + 1;

    if (pollTimeoutRef.current) {
      clearTimeout(pollTimeoutRef.current);
      pollTimeoutRef.current = null;
    }

    if (elapsedTimerRef.current) {
      clearInterval(elapsedTimerRef.current);
      elapsedTimerRef.current = null;
    }
  };

  useEffect(() => {
    isMountedRef.current = true;

    return () => {
      isMountedRef.current = false;
      stopPolling();
    };
  }, []);

  // only show this monitor if this monitor is probeable.

  const isProbeable: boolean = MonitorTypeHelper.isProbableMonitor(
    props.monitorType,
  );

  /*
   * Running a test creates a MonitorTest row, and that is a create permission
   * the read audience of a monitor does not necessarily hold - a Viewer can
   * open every page this button appears on. Hidden rather than disabled, which
   * is the rule the rest of the dashboard follows for an on-demand run (see
   * the diagnostics buttons on the network device page): the permission
   * snapshot arrives on a response header, so a gate that has not loaded yet
   * answers "not allowed" with nothing honest to say, and a disabled button
   * would accuse a permitted user of lacking a permission they hold.
   */
  const canRunTest: boolean = PermissionGate.check(
    new MonitorTest(),
    ModelAction.Create,
  ).isAllowed;

  type ProcessResultFunction = (probeId: ObjectID) => Promise<void>;
  const processResult: ProcessResultFunction = async (
    probeId: ObjectID,
  ): Promise<void> => {
    // A previous run must not keep writing over this one's state.
    stopPolling();
    const runId: number = activeRunIdRef.current;

    try {
      setError(null);
      setMonitorStepProbeResponse(null);
      setIsLoading(true);
      setElapsedSeconds(0);
      setPollAttempt(0);
      setHasCreatedTest(false);
      setLastProbeId(probeId);
      setTestedProbeName(
        props.probes
          .find((probe: Probe): boolean => {
            return probe._id?.toString() === probeId?.toString();
          })
          ?.name?.toString() || undefined,
      );
      setShowTestModal(false);
      setShowResultModal(true);
      setTestedSteps(props.monitorSteps);

      // Tick the elapsed clock once per second while waiting for the probe.
      elapsedTimerRef.current = setInterval(() => {
        if (!isMountedRef.current || activeRunIdRef.current !== runId) {
          return;
        }

        setElapsedSeconds((seconds: number): number => {
          return seconds + 1;
        });
      }, 1000);

      // save the monitor step to the database.
      const monitorTestObj: MonitorTest = new MonitorTest();
      monitorTestObj.monitorSteps = props.monitorSteps;
      monitorTestObj.probeId = probeId;
      monitorTestObj.monitorType = props.monitorType;
      monitorTestObj.isInQueue = true;
      if (props.monitorId) {
        monitorTestObj.monitorId = props.monitorId;
      }

      const monitorTest: HTTPResponse<MonitorTest> = (await ModelAPI.create({
        model: monitorTestObj,
        modelType: MonitorTest,
      })) as HTTPResponse<MonitorTest>;

      if (!isMountedRef.current || activeRunIdRef.current !== runId) {
        // The user left or started a newer run while creating the test row.
        return;
      }

      setHasCreatedTest(true);

      const monitorTestId: ObjectID = monitorTest.data.id!;
      let attempts: number = 0;
      let elapsedWaitMs: number = 0;

      const scheduleNextPoll: () => void = (): void => {
        if (!isMountedRef.current || activeRunIdRef.current !== runId) {
          return;
        }

        const delayMs: number = getMonitorTestPollDelayInMs(attempts);

        pollTimeoutRef.current = setTimeout(async () => {
          pollTimeoutRef.current = null;

          if (!isMountedRef.current || activeRunIdRef.current !== runId) {
            return;
          }

          attempts++;
          elapsedWaitMs += delayMs;
          setPollAttempt(attempts);

          /*
           * Count a transient poll failure against the budget rather than
           * ending a test that may still report back on the next tick.
           */
          let result: MonitorTest | null = null;
          let pollError: unknown = null;

          try {
            result = (await ModelAPI.getItem({
              modelType: MonitorTest,
              id: monitorTestId,
              select: {
                monitorStepProbeResponse: true,
              },
            })) as MonitorTest | null;
          } catch (err) {
            result = null;
            pollError = err;
          }

          if (!isMountedRef.current || activeRunIdRef.current !== runId) {
            return;
          }

          if (result?.monitorStepProbeResponse) {
            setMonitorStepProbeResponse(result.monitorStepProbeResponse);
            stopPolling();
            setIsLoading(false);
            setError(null);
            return;
          }

          if (
            elapsedWaitMs >= MONITOR_TEST_TOTAL_TIMEOUT_IN_MS ||
            attempts >= MONITOR_TEST_MAX_POLL_ATTEMPTS
          ) {
            stopPolling();
            setIsLoading(false);
            setError(
              pollError
                ? API.getFriendlyMessage(pollError)
                : MONITOR_TEST_TIMED_OUT_MESSAGE,
            );
            return;
          }

          scheduleNextPoll();
        }, delayMs);
      };

      scheduleNextPoll();
    } catch (err) {
      if (!isMountedRef.current || activeRunIdRef.current !== runId) {
        return;
      }

      stopPolling();
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    }
  };

  if (!isProbeable || !canRunTest) {
    return <></>;
  }

  const startingProbeId: string | undefined = getStartingTestProbeId({
    probes: props.probes,
    preferredProbeIds: props.preferredProbeIds,
  });

  // One probe in all: nothing to pick, so the dialog says which runs it.
  const onlyProbe: Probe | undefined =
    props.probes.length === 1 ? props.probes[0] : undefined;

  const resultResponses: Array<ProbeMonitorResponse> = monitorStepProbeResponse
    ? Object.values(monitorStepProbeResponse)
    : [];

  // The monitor the test ran, as who is told reads it (#7074).
  const testedDraft: WhoIsToldDraftInput | null = testedSteps
    ? {
        monitorId: props.monitorId,
        name: props.monitorName || "",
        monitorType: props.monitorType,
        monitorSteps: testedSteps,
        labelIds: getDraftLabelIds(props.labels),
      }
    : null;

  const activeStageIndex: number = getMonitorTestStageIndex({
    hasCreatedTest: hasCreatedTest,
    pollAttempt: pollAttempt,
  });

  const isCompleted: boolean =
    !isLoading && Boolean(monitorStepProbeResponse || error);

  const completedFooterActions: ReactElement | undefined = isCompleted ? (
    <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
      {lastProbeId ? (
        <Button
          buttonStyle={ButtonStyleType.NORMAL}
          title="Run Again"
          icon={IconProp.Refresh}
          dataTestId="test-monitor-run-again-button"
          onClick={() => {
            void processResult(lastProbeId);
          }}
        />
      ) : (
        <></>
      )}
      {props.probes.length > 1 ? (
        <Button
          buttonStyle={ButtonStyleType.OUTLINE}
          title="Test Another Probe"
          icon={IconProp.Signal}
          dataTestId="test-monitor-another-probe-button"
          onClick={() => {
            stopPolling();
            setMonitorStepProbeResponse(null);
            setError(null);
            setIsLoading(false);
            setShowResultModal(false);
            setShowTestModal(true);
          }}
        />
      ) : (
        <></>
      )}
    </div>
  ) : undefined;

  return (
    <div>
      <div className={props.className}>
        <Button
          buttonStyle={ButtonStyleType.NORMAL}
          buttonSize={props.buttonSize}
          title={props.buttonTitle || "Test Monitor"}
          isTitleTranslated={
            props.buttonTitle ? props.isButtonTitleTranslated : false
          }
          isTitleHiddenOnPhone={props.isTitleHiddenOnPhone}
          dataTestId={props.dataTestId || "test-monitor-button"}
          icon={IconProp.Play}
          onClick={() => {
            // flush all the previous results.
            stopPolling();
            setMonitorStepProbeResponse(null);
            setError(null);
            setIsLoading(false);
            setShowTestModal(true);
          }}
        />
      </div>

      {/*
       * One probe in the project: no picker to open for the only entry in
       * it (#7985) - the dialog says which probe runs the check, and Run
       * Test runs it there.
       */}
      {showTestModal && onlyProbe ? (
        <Modal
          title={"Test Monitor"}
          description={MONITOR_TEST_WORDS.description}
          onClose={() => {
            return setShowTestModal(false);
          }}
          onSubmit={() => {
            void processResult(new ObjectID(onlyProbe._id!.toString()));
          }}
          submitButtonText="Run Test"
          submitButtonStyleType={ButtonStyleType.PRIMARY}
        >
          <p
            className="text-sm text-gray-700"
            data-testid="test-monitor-only-probe"
          >
            <TranslatedSentence
              template={MONITOR_TEST_WORDS.onlyProbe}
              slots={{
                // A probe's name is its owner's, drawn as written.
                probe: (
                  <span className="font-medium text-gray-900" dir="auto">
                    {onlyProbe.name?.toString() || ""}
                  </span>
                ),
              }}
            />
          </p>
        </Modal>
      ) : (
        <></>
      )}

      {showTestModal && !onlyProbe ? (
        <BasicFormModal
          title={"Test Monitor"}
          description={MONITOR_TEST_WORDS.description}
          onClose={() => {
            return setShowTestModal(false);
          }}
          onSubmit={async (data: JSONObject) => {
            await processResult(new ObjectID(String(data["probe"])));
          }}
          submitButtonText="Run Test"
          submitButtonStyleType={ButtonStyleType.PRIMARY}
          formProps={{
            /*
             * Starts on a probe that checks this monitor (#7985): the
             * first the form or the monitor has.
             */
            initialValues: startingProbeId ? { probe: startingProbeId } : {},
            fields: [
              {
                field: {
                  probe: true,
                },
                title: "Select Probe",
                description: MONITOR_TEST_WORDS.probeDescription,
                fieldType: FormFieldSchemaType.Dropdown,
                dropdownOptions: DropdownUtil.getDropdownOptionsFromEntityArray(
                  {
                    array: props.probes,
                    labelField: "name",
                    valueField: "_id",
                  },
                ),
                required: true,
                placeholder: "",
              },
            ],
          }}
        />
      ) : (
        <></>
      )}

      {showResultModal && (
        <Modal
          title="Monitor Test Result"
          description={MONITOR_TEST_WORDS.resultDescription}
          submitButtonText="Close"
          submitButtonType={ButtonType.Button}
          submitButtonStyleType={ButtonStyleType.NORMAL}
          leftFooterElement={completedFooterActions}
          onSubmit={() => {
            /*
             * Closing the result is the user saying they are done waiting, so
             * the poll goes with it rather than running on in the background.
             */
            stopPolling();
            setIsLoading(false);
            setShowResultModal(false);
          }}
          modalWidth={ModalWidth.Large}
        >
          <div>
            {error && <ErrorMessage message={error} />}
            {isLoading && (
              <div
                data-testid="test-monitor-running-state"
                className="mx-auto my-8 max-w-lg text-center"
              >
                <div className="mb-4 flex flex-wrap items-center justify-center gap-x-3 gap-y-1 text-sm text-gray-700">
                  {testedProbeName ? (
                    <span data-testid="test-monitor-running-probe">
                      <TranslatedSentence
                        template="Running check from {{probe}}"
                        slots={{
                          probe: (
                            <span
                              className="font-semibold text-gray-900"
                              dir="auto"
                            >
                              {testedProbeName}
                            </span>
                          ),
                        }}
                      />
                    </span>
                  ) : (
                    <span>{translator.translateText("Running check")}</span>
                  )}
                  <span
                    data-testid="test-monitor-elapsed-time"
                    className="font-mono text-xs font-medium tabular-nums text-gray-600"
                  >
                    {formatMonitorTestElapsedTime(elapsedSeconds, translator)}
                  </span>
                </div>

                <Loader
                  className="m-auto"
                  loaderType={LoaderType.Bar}
                  size={200}
                />

                <ol
                  aria-label={translator.translateText("Test progress")}
                  data-testid="test-monitor-stage-progress"
                  className="mt-6 flex items-center justify-center gap-2"
                >
                  {MONITOR_TEST_STAGE_LABELS.map(
                    (stageLabel: string, index: number): ReactElement => {
                      const isDone: boolean = index < activeStageIndex;
                      const isCurrent: boolean = index === activeStageIndex;

                      return (
                        <React.Fragment key={stageLabel}>
                          {index > 0 ? (
                            <li
                              aria-hidden="true"
                              className={`h-px w-6 flex-shrink-0 ${
                                isDone || isCurrent
                                  ? "bg-indigo-300"
                                  : "bg-gray-200"
                              }`}
                            />
                          ) : (
                            <></>
                          )}
                          <li
                            data-testid={`test-monitor-stage-${index}`}
                            aria-current={isCurrent ? "step" : undefined}
                            className="flex items-center gap-1.5"
                          >
                            {isDone ? (
                              <span className="inline-flex h-4 w-4 items-center justify-center rounded-full bg-emerald-100 text-emerald-700">
                                <Icon
                                  icon={IconProp.Check}
                                  className="h-3 w-3"
                                />
                              </span>
                            ) : isCurrent ? (
                              <span
                                aria-hidden="true"
                                className="inline-block h-2.5 w-2.5 rounded-full bg-indigo-600 animate-pulse motion-reduce:animate-none"
                              />
                            ) : (
                              <span
                                aria-hidden="true"
                                className="inline-block h-2.5 w-2.5 rounded-full border border-gray-300 bg-white"
                              />
                            )}
                            <span
                              className={`text-xs ${
                                isCurrent
                                  ? "font-semibold text-gray-900"
                                  : isDone
                                    ? "font-medium text-emerald-700"
                                    : "text-gray-500"
                              }`}
                            >
                              {translator.translateText(stageLabel)}
                            </span>
                          </li>
                        </React.Fragment>
                      );
                    },
                  )}
                </ol>

                <p className="mt-4 text-xs text-gray-500">
                  {translator.translateText(
                    "Waiting for the probe to run the check and report back. Results appear here automatically.",
                  )}
                </p>
              </div>
            )}
            {monitorStepProbeResponse && (
              <div className="mt-3 space-y-6">
                {/*
                 * What the answer means first (#7074): the criteria it
                 * matched, and what would follow - then what the probe
                 * found, with how each criteria judged it.
                 */}
                {testedDraft ? (
                  <MonitorTestVerdict
                    probeMonitorResponses={resultResponses}
                    draft={testedDraft}
                  />
                ) : (
                  <></>
                )}
                <SummaryInfo
                  monitorType={props.monitorType}
                  probeMonitorResponses={resultResponses}
                  probeName={testedProbeName}
                />
              </div>
            )}
          </div>
        </Modal>
      )}
    </div>
  );
};

export default MonitorTestForm;
