import URL from "Common/Types/API/URL";
import Route from "Common/Types/API/Route";
import CardListSkeleton from "Common/UI/Components/Skeleton/CardListSkeleton";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import Toast from "Common/UI/Utils/Toast";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { RUNBOOK_URL } from "Common/UI/Config";
import ProjectUtil from "Common/UI/Utils/Project";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  RUNNABLE_RUNBOOKS_PAGE_SIZE,
  getRunnableRunbooksQuery,
} from "Common/Utils/Runbook/RunnableRunbooks";
import { RunbookStep } from "Common/Types/Runbook/RunbookStep";
import RunbookStepType, {
  isRunnerExecutedStepType,
} from "Common/Types/Runbook/RunbookStepType";
import { stepRequiresApprovalBeforeRunning } from "Common/Types/Runbook/RunbookStepApproval";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

// How long typing pauses before the runbooks are searched.
export const RUNBOOK_PICKER_SEARCH_DEBOUNCE_MS: number = 250;

/*
 * Where each runbook's Run sits: at its own width beside the runbook. A
 * button is as wide as its row below md, which beside the runbook's name
 * left the name no room at all.
 */
export const RUNBOOK_PICKER_RUN_CLASS_NAME: string = "shrink-0";

function getRunbookSteps(runbook: Runbook): Array<RunbookStep> {
  if (!Array.isArray(runbook.steps)) {
    return [];
  }

  return (runbook.steps as unknown as Array<RunbookStep>)
    .filter((step: RunbookStep): boolean => {
      return Boolean(step && typeof step === "object");
    })
    .slice()
    .sort((a: RunbookStep, b: RunbookStep): number => {
      return (a.order ?? 0) - (b.order ?? 0);
    });
}

function getStepTypeLabel(
  stepType: RunbookStepType,
  translator: Translator,
): string {
  switch (stepType) {
    case RunbookStepType.Manual:
      return translator.translateText("Manual") || "Manual";
    case RunbookStepType.JavaScript:
      return translator.translateText("JavaScript") || "JavaScript";
    case RunbookStepType.HttpRequest:
      return translator.translateText("HTTP request") || "HTTP request";
    case RunbookStepType.Bash:
      return translator.translateText("Bash") || "Bash";
    case RunbookStepType.SSH:
      return translator.translateText("SSH") || "SSH";
    case RunbookStepType.Kubernetes:
    case RunbookStepType.Kubectl:
      return "kubectl";
    case RunbookStepType.AI:
      return translator.translateText("AI") || "AI";
    default:
      return String(stepType);
  }
}

export interface ComponentProps {
  isOpen: boolean;
  onClose: () => void;
  onStarted?: (() => void) | undefined;
  incidentId?: ObjectID | undefined;
  alertId?: ObjectID | undefined;
  scheduledMaintenanceId?: ObjectID | undefined;
}

const RunbookPicker: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [error, setError] = useState<string>("");
  const [startingRunbookId, setStartingRunbookId] = useState<string | null>(
    null,
  );
  // The runbook picked from the list to inspect its steps before starting.
  const [previewRunbook, setPreviewRunbook] = useState<Runbook | null>(null);
  // The page of runbooks the last search found, by name, and how many match.
  const [runbooks, setRunbooks] = useState<Array<Runbook>>([]);
  const [matchCount, setMatchCount] = useState<number>(0);
  /*
   * Whether the project has a runbook to run at all, from the read with
   * nothing typed: a search that finds nothing then says "No matches", and
   * a project with none says "No runbooks yet" whatever is typed.
   */
  const [hasRunbooks, setHasRunbooks] = useState<boolean>(true);
  const [isLoadingRunbooks, setIsLoadingRunbooks] = useState<boolean>(false);
  // What is typed, and the text the list was last searched for.
  const [pickerSearch, setPickerSearch] = useState<string>("");
  const pickerSearchRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  const [searchedText, setSearchedText] = useState<string>("");
  // Only the latest search may write the list.
  const searchIdRef: MutableRefObject<number> = useRef<number>(0);

  const linkagePayload: Record<string, string> = {};
  if (props.incidentId) {
    linkagePayload["incidentId"] = props.incidentId.toString();
  }
  if (props.alertId) {
    linkagePayload["alertId"] = props.alertId.toString();
  }
  if (props.scheduledMaintenanceId) {
    linkagePayload["scheduledMaintenanceId"] =
      props.scheduledMaintenanceId.toString();
  }

  /*
   * The project's enabled runbooks whose name holds `searchText`, a page at
   * a time, by name: searched on the server (#10580). The dialog read the
   * first 200 when it opened and searched those in the browser, so a
   * runbook whose name sorted late in a project with more was never
   * offered, and a search for it said "No matches".
   */
  const loadRunbooks: (searchText: string) => Promise<void> = async (
    searchText: string,
  ): Promise<void> => {
    const searchId: number = ++searchIdRef.current;

    setIsLoadingRunbooks(true);

    try {
      const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

      if (!projectId) {
        setRunbooks([]);
        setMatchCount(0);
        return;
      }

      const result: ListResult<Runbook> = await ModelAPI.getList<Runbook>({
        modelType: Runbook,
        query: getRunnableRunbooksQuery({
          projectId: projectId,
          searchText: searchText,
        }),
        limit: RUNNABLE_RUNBOOKS_PAGE_SIZE,
        skip: 0,
        select: { _id: true, name: true, description: true, steps: true },
        sort: { name: SortOrder.Ascending },
      });

      if (searchId !== searchIdRef.current) {
        return;
      }

      setRunbooks(result.data);
      setMatchCount(
        typeof result.count === "number" && result.count >= result.data.length
          ? result.count
          : result.data.length,
      );

      if (!searchText) {
        setHasRunbooks(result.data.length > 0);
      }
    } catch (err) {
      if (searchId === searchIdRef.current) {
        setError(API.getFriendlyMessage(err));
      }
    } finally {
      if (searchId === searchIdRef.current) {
        setIsLoadingRunbooks(false);
      }
    }
  };

  // Opened, it starts with nothing typed; closed, it forgets the search and preview.
  useEffect(() => {
    setPickerSearch("");
    setSearchedText("");
    setPreviewRunbook(null);
  }, [props.isOpen]);

  // What is typed is searched once typing pauses.
  useEffect(() => {
    if (!props.isOpen) {
      return;
    }

    const trimmed: string = pickerSearch.trim();
    const timeout: ReturnType<typeof setTimeout> = setTimeout(
      () => {
        setSearchedText(trimmed);
      },
      trimmed ? RUNBOOK_PICKER_SEARCH_DEBOUNCE_MS : 0,
    );

    return () => {
      clearTimeout(timeout);
    };
  }, [pickerSearch, props.isOpen]);

  useEffect(() => {
    if (props.isOpen) {
      void loadRunbooks(searchedText);
    }
  }, [props.isOpen, searchedText]);

  const startRunbook: (runbookId: string) => Promise<void> = async (
    runbookId: string,
  ): Promise<void> => {
    setStartingRunbookId(runbookId);
    setError("");
    try {
      const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.post<JSONObject>({
          url: URL.fromString(RUNBOOK_URL.toString()).addRoute(
            "/run/" + runbookId,
          ),
          data: linkagePayload,
          headers: ModelAPI.getCommonHeaders({}),
        });
      if (result instanceof HTTPErrorResponse) {
        throw result;
      }

      const executionIdRaw: unknown = result.data?.["runbookExecutionId"];
      const executionId: string | null =
        typeof executionIdRaw === "string" && executionIdRaw.trim().length > 0
          ? executionIdRaw.trim()
          : null;

      setPreviewRunbook(null);
      props.onClose();
      if (props.onStarted) {
        props.onStarted();
      }

      Toast.success(
        translator.translateText("Runbook started") || "Runbook started",
        { dataTestId: "runbook-started-toast" },
      );

      if (executionId) {
        const executionRoute: Route = RouteUtil.populateRouteParams(
          RouteMap[PageMap.RUNBOOK_VIEW_EXECUTION] as Route,
          {
            modelId: new ObjectID(runbookId),
            subModelId: new ObjectID(executionId),
          },
        );

        Navigation.navigate(executionRoute);
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setStartingRunbookId(null);
    }
  };

  if (!props.isOpen) {
    return error ? (
      <ConfirmModal
        title="Could not start runbook"
        description={error}
        // Its title says what failed: the explanation does not again (#7680).
        titleSaysWhatFailed={true}
        submitButtonText="Close"
        submitButtonType={ButtonStyleType.NORMAL}
        onSubmit={() => {
          setError("");
        }}
      />
    ) : (
      <Fragment />
    );
  }

  const previewRunbookId: string = previewRunbook?._id?.toString() || "";
  const previewSteps: Array<RunbookStep> = previewRunbook
    ? getRunbookSteps(previewRunbook)
    : [];
  const previewHasRunnerSteps: boolean = previewSteps.some(
    (step: RunbookStep): boolean => {
      return isRunnerExecutedStepType(step.type);
    },
  );
  const isPreviewStarting: boolean =
    Boolean(previewRunbookId) && startingRunbookId === previewRunbookId;

  return (
    <Fragment>
      {previewRunbook ? (
        <Modal
          title="Review Runbook Steps"
          description="Review the steps this runbook will run before starting it."
          isLoading={isPreviewStarting}
          disableSubmitButton={startingRunbookId !== null}
          modalWidth={ModalWidth.Large}
          closeButtonText="Back"
          submitButtonText={isPreviewStarting ? "Starting..." : "Run Runbook"}
          submitButtonStyleType={ButtonStyleType.PRIMARY}
          onClose={() => {
            if (startingRunbookId === null) {
              setPreviewRunbook(null);
            }
          }}
          onSubmit={() => {
            if (previewRunbookId) {
              void startRunbook(previewRunbookId);
            }
          }}
        >
          <div className="space-y-4" data-testid="runbook-picker-preview">
            <div className="rounded-lg border border-gray-200 bg-gray-50 px-4 py-3">
              <div className="flex items-center gap-2">
                <Icon
                  icon={IconProp.BookOpen}
                  size={SizeProp.Regular}
                  className="text-indigo-500 shrink-0"
                />
                <IsolatedLine
                  as="span"
                  text={
                    previewRunbook.name ||
                    translator.translateText("Untitled runbook") ||
                    ""
                  }
                  className="text-sm font-semibold text-gray-900"
                  dataTestId="runbook-picker-preview-name"
                />
              </div>
              {previewRunbook.description ? (
                <IsolatedLine
                  as="p"
                  text={previewRunbook.description}
                  className="mt-1 text-xs text-gray-600"
                  dataTestId="runbook-picker-preview-description"
                />
              ) : null}
            </div>

            {previewHasRunnerSteps ? (
              <div
                className="flex items-start gap-2.5 rounded-lg border border-amber-200 bg-amber-50 px-3.5 py-2.5 text-xs text-amber-900"
                role="note"
                data-testid="runbook-picker-runner-warning"
              >
                <Icon
                  icon={IconProp.Alert}
                  size={SizeProp.Small}
                  className="mt-0.5 shrink-0 text-amber-600"
                />
                <span>
                  {translator.translateText(
                    "This runbook includes steps that run commands or scripts on your infrastructure.",
                  )}
                </span>
              </div>
            ) : null}

            {previewSteps.length === 0 ? (
              <p className="text-sm text-gray-500">
                {translator.translateText(
                  "This runbook has no steps listed yet.",
                )}
              </p>
            ) : (
              <ol
                className="max-h-80 space-y-2 overflow-y-auto"
                data-testid="runbook-picker-preview-steps"
              >
                {previewSteps.map(
                  (step: RunbookStep, index: number): ReactElement => {
                    const stepTitle: string =
                      step.title?.trim() ||
                      translator.translateTemplate("Step {{number}}", {
                        number: index + 1,
                      });
                    const requiresApproval: boolean =
                      stepRequiresApprovalBeforeRunning(step);

                    return (
                      <li
                        key={step.id || String(index)}
                        className="flex items-start justify-between gap-3 rounded-lg border border-gray-200 bg-white px-3.5 py-2.5"
                        data-testid="runbook-picker-preview-step"
                      >
                        <div className="flex min-w-0 items-start gap-2.5">
                          <span className="mt-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-gray-100 text-xs font-medium text-gray-600">
                            {index + 1}
                          </span>
                          <div className="min-w-0">
                            <IsolatedLine
                              as="p"
                              text={stepTitle}
                              className="text-sm font-medium text-gray-900"
                            />
                            {step.description ? (
                              <IsolatedLine
                                as="p"
                                text={step.description}
                                className="mt-0.5 text-xs text-gray-500 line-clamp-2"
                              />
                            ) : null}
                          </div>
                        </div>
                        <div className="flex shrink-0 flex-wrap items-center justify-end gap-1.5">
                          {requiresApproval ? (
                            <span className="rounded-md bg-amber-50 px-2 py-0.5 text-xs font-medium text-amber-800 ring-1 ring-inset ring-amber-200">
                              {translator.translateText("Needs approval")}
                            </span>
                          ) : null}
                          <span className="rounded-md bg-gray-100 px-2 py-0.5 text-xs font-medium text-gray-700">
                            {getStepTypeLabel(step.type, translator)}
                          </span>
                        </div>
                      </li>
                    );
                  },
                )}
              </ol>
            )}
          </div>
        </Modal>
      ) : (
        <Modal
          title="Run a Runbook"
          description="Pick a runbook to run. It will be attached to this event so you can track it from here."
          isLoading={false}
          modalWidth={ModalWidth.Large}
          onClose={() => {
            props.onClose();
          }}
        >
          <div className="space-y-3">
            <div className="group relative">
              <span
                aria-hidden="true"
                className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-3 text-gray-400 transition-colors duration-150 group-focus-within:text-indigo-500"
              >
                <Icon icon={IconProp.Search} size={SizeProp.Regular} />
              </span>
              <input
                ref={pickerSearchRef}
                data-unsaved-changes-ignore
                type="text"
                aria-label={translator
                  .translateText("Search runbooks...")
                  ?.replace(/[…]+$|\.{3}$/, "")
                  .trim()}
                placeholder={translator.translateText("Search runbooks...")}
                value={pickerSearch}
                onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                  setPickerSearch(e.target.value);
                }}
                onKeyDown={(e: React.KeyboardEvent<HTMLInputElement>) => {
                  if (e.key === "Escape" && pickerSearch) {
                    e.preventDefault();
                    e.stopPropagation();
                    setPickerSearch("");
                  }
                }}
                className={`block w-full rounded-md border border-gray-300 bg-white ps-10 py-2 text-sm text-gray-900 placeholder-gray-400 transition-colors focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500 ${
                  pickerSearch ? "pe-8" : "pe-3"
                }`}
              />
              {pickerSearch ? (
                <button
                  type="button"
                  aria-label={translator.translateText("Clear search")}
                  title={translator.translateText("Clear search")}
                  onMouseDown={(e: React.MouseEvent<HTMLButtonElement>) => {
                    e.preventDefault();
                  }}
                  onClick={() => {
                    setPickerSearch("");
                    pickerSearchRef.current?.focus();
                  }}
                  className="absolute inset-y-0 end-1.5 my-auto flex h-6 w-6 items-center justify-center rounded-md text-gray-400 transition-colors hover:bg-gray-100 hover:text-gray-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                >
                  <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
                </button>
              ) : (
                <></>
              )}
            </div>

            {isLoadingRunbooks ? (
              <div className="flex justify-center py-6">
                <CardListSkeleton count={3} lines={1} />
              </div>
            ) : runbooks.length === 0 ? (
              <div className="rounded-lg border border-dashed border-gray-300 bg-gray-50 px-6 py-8 text-center">
                <div className="mx-auto h-10 w-10 rounded-full bg-white border border-gray-200 flex items-center justify-center mb-3">
                  <Icon
                    icon={IconProp.BookOpen}
                    size={SizeProp.Regular}
                    className="text-gray-400"
                  />
                </div>
                <p className="text-sm font-medium text-gray-900">
                  {translator.translateText(
                    hasRunbooks ? "No matches" : "No runbooks yet",
                  )}
                </p>
                <p className="text-xs text-gray-500 mt-1">
                  {translator.translateText(
                    hasRunbooks
                      ? "Try a different search term."
                      : "Create a runbook first, then come back to attach one.",
                  )}
                </p>
              </div>
            ) : (
              <ul className="space-y-2 max-h-96 overflow-y-auto">
                {runbooks.map((rb: Runbook) => {
                  const rbId: string = rb._id?.toString() || "";
                  const isStarting: boolean = startingRunbookId === rbId;
                  return (
                    <li key={rbId}>
                      <div className="flex items-start justify-between gap-3 rounded-lg border border-gray-200 bg-white px-4 py-3 hover:border-indigo-300 hover:shadow-sm transition">
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-2">
                            <Icon
                              icon={IconProp.BookOpen}
                              size={SizeProp.Regular}
                              className="text-indigo-500 shrink-0"
                            />
                            {/*
                             * The runbook's name and description are the
                             * project's own, read the way they are written
                             * (IsolatedLine): cut short at their own end.
                             */}
                            <IsolatedLine
                              as="span"
                              text={
                                rb.name ||
                                translator.translateText("Untitled runbook") ||
                                ""
                              }
                              className="text-sm font-semibold text-gray-900 truncate"
                              dataTestId="runbook-picker-name"
                            />
                          </div>
                          {rb.description && (
                            <IsolatedLine
                              as="p"
                              text={rb.description}
                              className="text-xs text-gray-500 mt-1 line-clamp-2"
                              dataTestId="runbook-picker-description"
                            />
                          )}
                        </div>
                        {/*
                         * One Run per row, so a plain one: a filled button on
                         * every row is as many "main actions" as there are
                         * runbooks. It keeps its own width: a button is as
                         * wide as its row on a phone, and beside the runbook
                         * it took the whole row, so no runbook showed its
                         * name or what it does.
                         */}
                        <div
                          className={RUNBOOK_PICKER_RUN_CLASS_NAME}
                          data-testid="runbook-picker-run"
                        >
                          <Button
                            title={isStarting ? "Starting..." : "Run"}
                            buttonStyle={ButtonStyleType.NORMAL}
                            buttonSize={ButtonSize.Small}
                            icon={IconProp.Play}
                            onClick={() => {
                              setPreviewRunbook(rb);
                            }}
                            disabled={startingRunbookId !== null}
                          />
                        </div>
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}

            {/*
             * More runbooks match than one read lists: how many, and how to
             * find the rest - typing more of a name narrows them.
             */}
            {!isLoadingRunbooks && matchCount > runbooks.length ? (
              <p
                className="text-xs text-gray-500"
                data-testid="runbook-picker-more"
              >
                {translator.translateTemplate(
                  "Showing {{shown}} of {{total}}. Type to narrow the list.",
                  {
                    shown: translator.formatNumber(runbooks.length),
                    total: translator.formatNumber(matchCount),
                  },
                )}
              </p>
            ) : null}
          </div>
        </Modal>
      )}

      {error ? (
        <ConfirmModal
          title="Could not start runbook"
          description={error}
          // Its title says what failed: the explanation does not again (#7680).
          titleSaysWhatFailed={true}
          submitButtonText="Close"
          submitButtonType={ButtonStyleType.NORMAL}
          onSubmit={() => {
            setError("");
          }}
        />
      ) : null}
    </Fragment>
  );
};

export default RunbookPicker;
