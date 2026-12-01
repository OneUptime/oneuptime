import Project from "Common/Models/DatabaseModels/Project";
import Decimal from "Common/Types/Decimal";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB,
  TELEMETRY_INGESTION_BUDGET_MAX_DAILY_GB,
  TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS,
  TELEMETRY_INGESTION_BUDGET_SIGNALS,
  TelemetryIngestionBudgetSignal,
  TelemetryIngestionBudgetSignalStatus,
  TelemetryIngestionBudgetStatus,
  TelemetryIngestionBudgetValueKind,
  getTelemetryIngestionBudgetValueProblem,
  normalizeTelemetryIngestionBudgetValue,
  telemetryIngestionBudgetGBToBytes,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import { Translator } from "Common/Types/Translator";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FieldError from "Common/UI/Components/Forms/Fields/FieldError";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import { formatTelemetryIngestionBudgetBytes } from "Common/UI/Components/TelemetryIngestionBudget/TelemetryIngestionBudgetWords";
import { getTelemetryUsageSignalTitle } from "Common/UI/Components/TelemetryUsage/TelemetryUsageWords";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useState,
} from "react";

/*
 * Project-admin per-signal daily ingestion budgets (issue #11838), on
 * Project Settings > Telemetry & APM > Usage: lets Project Owners and Admins
 * split the project's daily budget across individual signals (Logs, Traces,
 * Metrics, Profiles, Security Events) so one noisy signal cannot consume the
 * entire shared budget.
 */

export const PROJECT_SIGNAL_BUDGETS_CARD_TITLE: string =
  translationKey("Signal Budgets");
export const PROJECT_SIGNAL_BUDGETS_CARD_DESCRIPTION: string = translationKey(
  "Split your project's daily budget across individual signals so one noisy signal cannot use it all.",
);
export const SPLIT_BY_SIGNAL_BUTTON_TITLE: string =
  translationKey("Split by Signal");
export const EDIT_SIGNAL_BUDGETS_BUTTON_TITLE: string = translationKey(
  "Edit Signal Budgets",
);
export const SAVE_SIGNAL_BUDGETS_BUTTON_TITLE: string = translationKey(
  "Save Signal Budgets",
);
export const SIGNAL_BUDGETS_MODAL_DESCRIPTION: string = translationKey(
  "Set a daily cap in GB for any signal, or leave it empty to share the project's budget.",
);
export const PROJECT_SIGNAL_BUDGETS_TEST_ID: string =
  "project-signal-budgets-card";
export const PROJECT_SIGNAL_BUDGETS_MODAL_TEST_ID: string =
  "project-signal-budgets-modal";

export type SignalBudgetValues = Record<
  TelemetryIngestionBudgetSignal,
  number | null
>;
export type SignalBudgetDrafts = Record<TelemetryIngestionBudgetSignal, string>;
export type SignalBudgetErrors = Partial<
  Record<TelemetryIngestionBudgetSignal, string>
>;

export interface SignalBudgetCeiling {
  maxBytes: number | null;
  isFromTotal: boolean;
}

export interface ProjectSignalBudgetCeilings {
  projectTotalBytes: number | null;
  bySignal: Record<TelemetryIngestionBudgetSignal, SignalBudgetCeiling>;
}

export const emptySignalBudgetValues: () => SignalBudgetValues =
  (): SignalBudgetValues => {
    return TELEMETRY_INGESTION_BUDGET_SIGNALS.reduce(
      (
        acc: SignalBudgetValues,
        signal: TelemetryIngestionBudgetSignal,
      ): SignalBudgetValues => {
        acc[signal] = null;
        return acc;
      },
      {} as SignalBudgetValues,
    );
  };

const valuesToDrafts: (values: SignalBudgetValues) => SignalBudgetDrafts = (
  values: SignalBudgetValues,
): SignalBudgetDrafts => {
  return TELEMETRY_INGESTION_BUDGET_SIGNALS.reduce(
    (
      acc: SignalBudgetDrafts,
      signal: TelemetryIngestionBudgetSignal,
    ): SignalBudgetDrafts => {
      const value: number | null = values[signal];
      acc[signal] = value === null ? "" : String(value);
      return acc;
    },
    {} as SignalBudgetDrafts,
  );
};

const readDecimalColumn: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  if (value instanceof Decimal) {
    return typeof value.value === "number" &&
      Number.isFinite(value.value) &&
      value.value > 0
      ? value.value
      : null;
  }

  if (
    typeof value === "object" &&
    "value" in (value as Record<string, unknown>)
  ) {
    const inner: unknown = (value as Record<string, unknown>)["value"];
    const parsed: number = Number(inner);

    return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
  }

  const parsed: number = Number(value);

  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
};

export const readProjectSignalBudgetsFromModel: (
  project: Project | null,
) => SignalBudgetValues = (project: Project | null): SignalBudgetValues => {
  const result: SignalBudgetValues = emptySignalBudgetValues();

  if (!project) {
    return result;
  }

  for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
    const column: string =
      TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS[signal];
    result[signal] = readDecimalColumn(
      (project as unknown as Record<string, unknown>)[column],
    );
  }

  return result;
};

export const countConfiguredSignalBudgets: (
  values: SignalBudgetValues,
) => number = (values: SignalBudgetValues): number => {
  return TELEMETRY_INGESTION_BUDGET_SIGNALS.filter(
    (signal: TelemetryIngestionBudgetSignal): boolean => {
      return values[signal] !== null;
    },
  ).length;
};

export const getSignalBudgetCeilings: (
  status: TelemetryIngestionBudgetStatus | null | undefined,
) => ProjectSignalBudgetCeilings = (
  status: TelemetryIngestionBudgetStatus | null | undefined,
): ProjectSignalBudgetCeilings => {
  const projectTotalBytes: number | null =
    status?.projectTotal?.dailyBudgetBytes ?? null;

  const bySignal: Record<TelemetryIngestionBudgetSignal, SignalBudgetCeiling> =
    {} as Record<TelemetryIngestionBudgetSignal, SignalBudgetCeiling>;

  for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
    const signalStatus: TelemetryIngestionBudgetSignalStatus | undefined =
      status?.project?.signals.find(
        (entry: TelemetryIngestionBudgetSignalStatus): boolean => {
          return entry.signal === signal;
        },
      );
    const adminBytes: number | null =
      signalStatus?.adminDailyBudgetBytes ?? null;

    if (adminBytes !== null && projectTotalBytes !== null) {
      bySignal[signal] =
        projectTotalBytes < adminBytes
          ? { maxBytes: projectTotalBytes, isFromTotal: true }
          : { maxBytes: adminBytes, isFromTotal: false };
    } else if (projectTotalBytes !== null) {
      bySignal[signal] = { maxBytes: projectTotalBytes, isFromTotal: true };
    } else if (adminBytes !== null) {
      bySignal[signal] = { maxBytes: adminBytes, isFromTotal: false };
    } else {
      bySignal[signal] = { maxBytes: null, isFromTotal: false };
    }
  }

  return {
    projectTotalBytes,
    bySignal,
  };
};

export const validateSignalBudgetDrafts: (data: {
  drafts: SignalBudgetDrafts;
  ceilings: ProjectSignalBudgetCeilings;
  translator: Translator;
}) => {
  errors: SignalBudgetErrors;
  normalized: SignalBudgetValues;
  allocatedGB: number;
  hasErrors: boolean;
} = (data: {
  drafts: SignalBudgetDrafts;
  ceilings: ProjectSignalBudgetCeilings;
  translator: Translator;
}): {
  errors: SignalBudgetErrors;
  normalized: SignalBudgetValues;
  allocatedGB: number;
  hasErrors: boolean;
} => {
  const errors: SignalBudgetErrors = {};
  const normalized: SignalBudgetValues = emptySignalBudgetValues();
  let allocatedGB: number = 0;

  for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
    const raw: string = (data.drafts[signal] || "").trim();

    if (raw === "") {
      normalized[signal] = null;
      continue;
    }

    const problem: string | null = getTelemetryIngestionBudgetValueProblem({
      value: raw,
      kind: TelemetryIngestionBudgetValueKind.DailyBudget,
      allowZero: false,
    });

    if (problem) {
      errors[signal] = problem;
      continue;
    }

    const valueGB: number | null = normalizeTelemetryIngestionBudgetValue(raw);

    if (valueGB === null) {
      normalized[signal] = null;
      continue;
    }

    const ceiling: SignalBudgetCeiling = data.ceilings.bySignal[signal];
    const bytes: number = telemetryIngestionBudgetGBToBytes(valueGB);

    if (ceiling.maxBytes !== null && bytes > ceiling.maxBytes) {
      const capLabel: string = formatTelemetryIngestionBudgetBytes(
        ceiling.maxBytes,
        data.translator,
      );
      errors[signal] = ceiling.isFromTotal
        ? data.translator.translateTemplate(
            "Cannot exceed the project's total daily budget of {{limit}}.",
            { limit: capLabel },
          )
        : data.translator.translateTemplate(
            "Cannot exceed the project limit of {{limit}} for this signal.",
            { limit: capLabel },
          );
      continue;
    }

    normalized[signal] = valueGB;
    allocatedGB += valueGB;
  }

  return {
    errors,
    normalized,
    allocatedGB,
    hasErrors: Object.keys(errors).length > 0,
  };
};

export const canEditProjectSignalBudgets: () => boolean = (): boolean => {
  const gate: PermissionGateResult = PermissionGate.checkColumnUpdate(
    new Project(),
    TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS[
      TELEMETRY_INGESTION_BUDGET_SIGNALS[0]!
    ],
  );

  return gate.isAllowed;
};

export interface ProjectSignalBudgetsModalProps {
  projectId: ObjectID;
  initialValues: SignalBudgetValues;
  budgetStatus?: TelemetryIngestionBudgetStatus | null | undefined;
  onClose: () => void;
  onSaved: (saved: SignalBudgetValues) => void;
}

export const ProjectSignalBudgetsModal: FunctionComponent<
  ProjectSignalBudgetsModalProps
> = (props: ProjectSignalBudgetsModalProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [drafts, setDrafts] = useState<SignalBudgetDrafts>(() => {
    return valuesToDrafts(props.initialValues);
  });
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [saveError, setSaveError] = useState<string>("");

  const ceilings: ProjectSignalBudgetCeilings = useMemo(() => {
    return getSignalBudgetCeilings(props.budgetStatus);
  }, [props.budgetStatus]);

  const validation: {
    errors: SignalBudgetErrors;
    normalized: SignalBudgetValues;
    allocatedGB: number;
    hasErrors: boolean;
  } = useMemo(() => {
    return validateSignalBudgetDrafts({
      drafts,
      ceilings,
      translator,
    });
  }, [drafts, ceilings, translator]);

  const isDirty: boolean = useMemo(() => {
    const initial: SignalBudgetDrafts = valuesToDrafts(props.initialValues);

    return TELEMETRY_INGESTION_BUDGET_SIGNALS.some(
      (signal: TelemetryIngestionBudgetSignal): boolean => {
        return drafts[signal].trim() !== initial[signal].trim();
      },
    );
  }, [drafts, props.initialValues]);

  const handleSave: () => Promise<void> = async (): Promise<void> => {
    if (validation.hasErrors) {
      return;
    }

    setIsSaving(true);
    setSaveError("");

    try {
      const payload: JSONObject = {};

      for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
        const column: string =
          TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS[signal];
        payload[column] = validation.normalized[signal];
      }

      await ModelAPI.updateById<Project>({
        modelType: Project,
        id: props.projectId,
        data: payload,
      });

      props.onSaved(validation.normalized);
    } catch (err: unknown) {
      setSaveError(API.getFriendlyMessage(err));
    } finally {
      setIsSaving(false);
    }
  };

  const totalDailyBytes: number | null = ceilings.projectTotalBytes;
  const totalDailyGB: number | null =
    totalDailyBytes !== null
      ? totalDailyBytes / TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB
      : null;
  const allocationPercent: number =
    totalDailyGB && totalDailyGB > 0
      ? Math.min(100, Math.round((validation.allocatedGB / totalDailyGB) * 100))
      : 0;

  return (
    <Modal
      title={EDIT_SIGNAL_BUDGETS_BUTTON_TITLE}
      description={SIGNAL_BUDGETS_MODAL_DESCRIPTION}
      modalWidth={ModalWidth.Normal}
      submitButtonText={SAVE_SIGNAL_BUDGETS_BUTTON_TITLE}
      submitButtonStyleType={ButtonStyleType.PRIMARY}
      isLoading={isSaving}
      disableSubmitButton={validation.hasErrors}
      isDirty={isDirty}
      error={saveError}
      onClose={props.onClose}
      onSubmit={() => {
        void handleSave();
      }}
    >
      <div
        className="space-y-4"
        data-testid={PROJECT_SIGNAL_BUDGETS_MODAL_TEST_ID}
      >
        {totalDailyBytes !== null ? (
          <div className="rounded-md border border-gray-200 bg-gray-50 p-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2 text-sm">
              <span className="font-medium text-gray-900">
                {translator.translateTemplate("Project total: {{total}}", {
                  total: formatTelemetryIngestionBudgetBytes(
                    totalDailyBytes,
                    translator,
                  ),
                })}
              </span>
              <span className="text-gray-600 tabular-nums">
                {translator.translateTemplate(
                  "{{allocated}} of {{total}} allocated",
                  {
                    allocated: formatTelemetryIngestionBudgetBytes(
                      telemetryIngestionBudgetGBToBytes(validation.allocatedGB),
                      translator,
                    ),
                    total: formatTelemetryIngestionBudgetBytes(
                      totalDailyBytes,
                      translator,
                    ),
                  },
                )}
              </span>
            </div>
            <div
              className="mt-2 h-2 w-full overflow-hidden rounded-full bg-gray-200"
              role="presentation"
            >
              <div
                className="h-2 rounded-full bg-indigo-500 transition-all"
                style={{ width: `${allocationPercent}%` }}
              />
            </div>
            {totalDailyGB !== null && validation.allocatedGB > totalDailyGB ? (
              <p className="mt-2 text-xs text-gray-500">
                {translator.translateTemplate(
                  "Signal caps add up to more than {{total}}. The project's {{total}} total still caps all signals combined.",
                  {
                    total: formatTelemetryIngestionBudgetBytes(
                      totalDailyBytes,
                      translator,
                    ),
                  },
                )}
              </p>
            ) : (
              <></>
            )}
          </div>
        ) : (
          <></>
        )}

        <div className="space-y-3.5">
          {TELEMETRY_INGESTION_BUDGET_SIGNALS.map(
            (signal: TelemetryIngestionBudgetSignal): ReactElement => {
              const inputId: string = `project-signal-budget-${signal}`;
              const errorId: string = `project-signal-budget-error-${signal}`;
              const ceiling: SignalBudgetCeiling = ceilings.bySignal[signal];
              const fieldError: string | undefined = validation.errors[signal];

              return (
                <div key={signal}>
                  <div className="mb-1 flex items-center justify-between gap-2">
                    <label
                      htmlFor={inputId}
                      className="text-sm font-medium text-gray-700"
                    >
                      {getTelemetryUsageSignalTitle(signal, translator)}
                    </label>
                    {ceiling.maxBytes !== null ? (
                      <span className="text-xs text-gray-500 tabular-nums">
                        {translator.translateTemplate("Max {{limit}}", {
                          limit: formatTelemetryIngestionBudgetBytes(
                            ceiling.maxBytes,
                            translator,
                          ),
                        })}
                      </span>
                    ) : (
                      <span className="text-xs text-gray-400 tabular-nums">
                        {translator.translateTemplate("Max {{limit}}", {
                          limit: `${TELEMETRY_INGESTION_BUDGET_MAX_DAILY_GB.toLocaleString("en-US")}\u00A0GB`,
                        })}
                      </span>
                    )}
                  </div>
                  <div className="flex items-center gap-2">
                    <div className="flex-1">
                      <Input
                        id={inputId}
                        type={InputType.NUMBER}
                        value={drafts[signal]}
                        placeholder="No separate limit"
                        ariaInvalid={Boolean(fieldError)}
                        ariaDescribedby={fieldError ? errorId : undefined}
                        dataTestId={`project-signal-budget-input-${signal}`}
                        onChange={(nextValue: string) => {
                          setDrafts(
                            (prev: SignalBudgetDrafts): SignalBudgetDrafts => {
                              return {
                                ...prev,
                                [signal]: nextValue,
                              };
                            },
                          );
                        }}
                      />
                    </div>
                    <span className="shrink-0 text-sm text-gray-500">
                      {translator.translateText("GB per day")}
                    </span>
                  </div>
                  {fieldError ? (
                    <FieldError
                      id={errorId}
                      message={fieldError}
                      dataTestId={`project-signal-budget-error-${signal}`}
                    />
                  ) : (
                    <></>
                  )}
                </div>
              );
            },
          )}
        </div>
      </div>
    </Modal>
  );
};

export interface ComponentProps {
  projectId?: ObjectID | undefined;
  budgetStatus?: TelemetryIngestionBudgetStatus | null | undefined;
  refreshToken?: number | undefined;
  onEditClick?: ((currentValues: SignalBudgetValues) => void) | undefined;
  onValuesLoaded?: ((values: SignalBudgetValues) => void) | undefined;
  onCountChange?: ((count: number) => void) | undefined;
  onSaved?: (() => void) | undefined;
}

const ProjectSignalBudgetsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const projectId: ObjectID | null =
    props.projectId || ProjectUtil.getCurrentProjectId();

  const [values, setValues] = useState<SignalBudgetValues>(
    emptySignalBudgetValues,
  );
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [loadError, setLoadError] = useState<string>("");
  const [isLocalModalOpen, setIsLocalModalOpen] = useState<boolean>(false);

  const canEdit: boolean = canEditProjectSignalBudgets();

  const ceilings: ProjectSignalBudgetCeilings = useMemo(() => {
    return getSignalBudgetCeilings(props.budgetStatus);
  }, [props.budgetStatus]);

  const loadValues: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      if (!projectId) {
        setIsLoading(false);
        return;
      }

      setIsLoading(true);
      setLoadError("");

      try {
        const select: Record<string, boolean> = { _id: true };

        for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
          select[TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS[signal]] =
            true;
        }

        const project: Project | null = await ModelAPI.getItem<Project>({
          modelType: Project,
          id: projectId,
          select: select as unknown as Record<string, true>,
        });

        const loaded: SignalBudgetValues =
          readProjectSignalBudgetsFromModel(project);
        setValues(loaded);
        props.onValuesLoaded?.(loaded);
        props.onCountChange?.(countConfiguredSignalBudgets(loaded));
      } catch (err: unknown) {
        setLoadError(API.getFriendlyMessage(err));
      } finally {
        setIsLoading(false);
      }
    }, [projectId?.toString(), props.refreshToken]);

  useEffect(() => {
    void loadValues();
  }, [loadValues]);

  const totalDailyBytes: number | null = ceilings.projectTotalBytes;
  const savedAllocatedGB: number = TELEMETRY_INGESTION_BUDGET_SIGNALS.reduce(
    (sum: number, signal: TelemetryIngestionBudgetSignal): number => {
      return sum + (values[signal] ?? 0);
    },
    0,
  );

  const buttons: Array<CardButtonSchema> = canEdit
    ? [
        {
          title: EDIT_SIGNAL_BUDGETS_BUTTON_TITLE,
          buttonStyle: ButtonStyleType.NORMAL,
          icon: IconProp.Edit,
          onClick: () => {
            if (props.onEditClick) {
              props.onEditClick(values);
            } else {
              setIsLocalModalOpen(true);
            }
          },
        },
      ]
    : [];

  return (
    <Fragment>
      <div data-testid={PROJECT_SIGNAL_BUDGETS_TEST_ID}>
        <Card
          title={PROJECT_SIGNAL_BUDGETS_CARD_TITLE}
          description={PROJECT_SIGNAL_BUDGETS_CARD_DESCRIPTION}
          buttons={buttons}
        >
          {isLoading ? (
            <DetailListSkeleton fields={5} />
          ) : loadError ? (
            <ErrorMessage
              message={loadError}
              onRefreshClick={() => {
                void loadValues();
              }}
            />
          ) : (
            <div className="space-y-4">
              {totalDailyBytes !== null ? (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-gray-200 bg-gray-50 px-3.5 py-2.5 text-sm">
                  <div className="font-medium text-gray-900 tabular-nums">
                    {translator.translateTemplate(
                      "Project total daily budget: {{total}}",
                      {
                        total: formatTelemetryIngestionBudgetBytes(
                          totalDailyBytes,
                          translator,
                        ),
                      },
                    )}
                  </div>
                  <div className="text-gray-600 tabular-nums">
                    {savedAllocatedGB > 0
                      ? translator.translateTemplate(
                          "{{allocated}} allocated across signals",
                          {
                            allocated: formatTelemetryIngestionBudgetBytes(
                              telemetryIngestionBudgetGBToBytes(
                                savedAllocatedGB,
                              ),
                              translator,
                            ),
                          },
                        )
                      : translator.translateText(
                          "All signals share the project total",
                        )}
                  </div>
                </div>
              ) : (
                <></>
              )}

              <dl className="divide-y divide-gray-100">
                {TELEMETRY_INGESTION_BUDGET_SIGNALS.map(
                  (signal: TelemetryIngestionBudgetSignal): ReactElement => {
                    const valueGB: number | null = values[signal];
                    const ceiling: SignalBudgetCeiling =
                      ceilings.bySignal[signal];

                    return (
                      <div
                        key={signal}
                        data-testid={`project-signal-budget-row-${signal}`}
                        className="flex items-center justify-between gap-4 py-2.5 text-sm"
                      >
                        <dt className="font-medium text-gray-900">
                          {getTelemetryUsageSignalTitle(signal, translator)}
                        </dt>
                        <dd className="text-right tabular-nums">
                          {valueGB !== null ? (
                            <span className="font-medium text-gray-900">
                              {translator.translateTemplate(
                                "{{amount}} per day",
                                {
                                  amount: formatTelemetryIngestionBudgetBytes(
                                    telemetryIngestionBudgetGBToBytes(valueGB),
                                    translator,
                                  ),
                                },
                              )}
                            </span>
                          ) : (
                            <span className="text-gray-400">
                              {ceiling.maxBytes !== null
                                ? translator.translateText("Shared pool")
                                : translator.translateText("No separate limit")}
                            </span>
                          )}
                        </dd>
                      </div>
                    );
                  },
                )}
              </dl>
            </div>
          )}
        </Card>
      </div>

      {isLocalModalOpen && projectId ? (
        <ProjectSignalBudgetsModal
          projectId={projectId}
          initialValues={values}
          budgetStatus={props.budgetStatus}
          onClose={() => {
            setIsLocalModalOpen(false);
          }}
          onSaved={(saved: SignalBudgetValues) => {
            setValues(saved);
            props.onValuesLoaded?.(saved);
            props.onCountChange?.(countConfiguredSignalBudgets(saved));
            setIsLocalModalOpen(false);
            props.onSaved?.();
          }}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default ProjectSignalBudgetsCard;
