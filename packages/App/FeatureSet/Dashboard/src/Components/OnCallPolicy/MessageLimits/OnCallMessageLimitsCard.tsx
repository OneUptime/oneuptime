import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageMap from "../../../Utils/PageMap";
import {
  canChangeProjectNotificationChannels,
  getProjectNotificationChannelsSelect,
} from "../../NotificationMethods/ProjectNotificationChannels";
import {
  EnabledProjectChannels,
  ProjectNotificationChannel,
  ProjectNotificationChannelColumn,
  ProjectNotificationChannelsCopy,
  readEnabledProjectChannels,
} from "../../NotificationMethods/ProjectNotificationChannelsCopy";
import {
  CALL_LIMIT_CHOICES,
  ON_CALL_MESSAGE_LIMITS_TEST_ID,
  OnCallMessageLimitsCopy,
  SMS_LIMIT_CHOICES,
  WINDOW_CHOICES_IN_MINUTES,
  getLimitChoices,
  getLongestWaitText,
  getMinutesText,
} from "./OnCallMessageLimitsCopy";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import Project from "Common/Models/DatabaseModels/Project";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import {
  DEFAULT_ON_CALL_LIMIT_MINUTES,
  DEFAULT_ON_CALL_PHONE_CALL_LIMIT,
  DEFAULT_ON_CALL_SMS_LIMIT,
  MOST_ON_CALL_LIMIT_MINUTES,
  MOST_ON_CALL_MESSAGES,
  getSeveritiesLetThrough,
  readOnCallLimit,
} from "Common/Types/OnCallDutyPolicy/OnCallMessageLimit";
import Card from "Common/UI/Components/Card/Card";
import { useCardRuledListClassName } from "Common/UI/Components/Card/CardSurface";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Link from "Common/UI/Components/Link/Link";
import ModelSwitchRow from "Common/UI/Components/ModelSwitch/ModelSwitchRow";
import SaveStatus from "Common/UI/Components/SaveStatus/SaveStatus";
import useSaveOnChange, {
  SaveOnChange,
} from "Common/UI/Components/SaveStatus/useSaveOnChange";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { isRecordNameAsWritten } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateListType";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  ReactNode,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";

/*
 * ON-CALL DUTY -> SETTINGS -> SMS & CALL LIMITS (issue #14381): one card with
 * one switch, off until a Project Owner or Admin turns it on, and what it
 * goes by, drawn while it is on:
 *
 *   - how many SMS messages and calls one person gets, and within how long;
 *   - the severities whose pages always get through: the most severe one of
 *     incidents and of alerts until somebody picks others.
 *
 * Each saves the moment it is changed, and says so beside it; a change the
 * server refuses goes back, with the reason under it. Someone who may not
 * change it sees it locked, and why. While both SMS and calls are off in the
 * project, the switch says that there is nothing to limit yet.
 */

export interface ComponentProps {
  projectId: ObjectID;
}

// The three numbers, by the project columns that hold them.
interface Limits {
  onCallSmsLimit: number;
  onCallPhoneCallLimit: number;
  onCallLimitMinutes: number;
}

type LimitColumn = keyof Limits;

interface SeverityChoice {
  id: string;
  name: string;
  color: DropdownOption["color"];
  isArchived: boolean;
}

interface ProjectSettings {
  isOn: boolean;
  limits: Limits;
  // As stored: null until somebody picks severities.
  severityIds: unknown;
  areChannelsOff: boolean;
  incidentSeverities: Array<SeverityChoice>;
  alertSeverities: Array<SeverityChoice>;
}

const toSeverityChoices: (
  severities: Array<IncidentSeverity | AlertSeverity>,
) => Array<SeverityChoice> = (
  severities: Array<IncidentSeverity | AlertSeverity>,
): Array<SeverityChoice> => {
  return severities.flatMap(
    (severity: IncidentSeverity | AlertSeverity): Array<SeverityChoice> => {
      return severity.id
        ? [
            {
              id: severity.id.toString().toLowerCase(),
              name: severity.name || "",
              color: severity.color,
              isArchived: Boolean(severity.isArchived),
            },
          ]
        : [];
    },
  );
};

/*
 * The project's severities of one kind, the most severe first: the archived
 * ones too, as one of them may be among the project's choice.
 */
const loadSeverities: <T extends IncidentSeverity | AlertSeverity>(
  modelType: { new (): T },
  projectId: ObjectID,
) => Promise<Array<SeverityChoice>> = async <
  T extends IncidentSeverity | AlertSeverity,
>(
  modelType: { new (): T },
  projectId: ObjectID,
): Promise<Array<SeverityChoice>> => {
  const result: ListResult<T> = await ModelAPI.getList<T>({
    modelType: modelType,
    query: { projectId: projectId } as never,
    select: { _id: true, name: true, color: true, isArchived: true } as never,
    sort: { order: SortOrder.Ascending } as never,
    limit: LIMIT_PER_PROJECT,
    skip: 0,
  });

  return toSeverityChoices(result.data);
};

const loadSettings: (
  projectId: ObjectID,
) => Promise<ProjectSettings | null> = async (
  projectId: ObjectID,
): Promise<ProjectSettings | null> => {
  const [project, incidentSeverities, alertSeverities]: [
    Project | null,
    Array<SeverityChoice>,
    Array<SeverityChoice>,
  ] = await Promise.all([
    ModelAPI.getItem<Project>({
      modelType: Project,
      id: projectId,
      select: {
        limitOnCallSmsAndCalls: true,
        onCallSmsLimit: true,
        onCallPhoneCallLimit: true,
        onCallLimitMinutes: true,
        onCallLimitExemptSeverityIds: true,
        ...getProjectNotificationChannelsSelect(),
      },
    }),
    loadSeverities<IncidentSeverity>(IncidentSeverity, projectId),
    loadSeverities<AlertSeverity>(AlertSeverity, projectId),
  ]);

  if (!project) {
    return null;
  }

  const channels: EnabledProjectChannels = readEnabledProjectChannels(
    project as unknown as Partial<
      Record<ProjectNotificationChannelColumn, unknown>
    >,
  );

  return {
    isOn: Boolean(project.limitOnCallSmsAndCalls),
    limits: {
      onCallSmsLimit: readOnCallLimit(project.onCallSmsLimit, {
        most: MOST_ON_CALL_MESSAGES,
        fallback: DEFAULT_ON_CALL_SMS_LIMIT,
      }),
      onCallPhoneCallLimit: readOnCallLimit(project.onCallPhoneCallLimit, {
        most: MOST_ON_CALL_MESSAGES,
        fallback: DEFAULT_ON_CALL_PHONE_CALL_LIMIT,
      }),
      onCallLimitMinutes: readOnCallLimit(project.onCallLimitMinutes, {
        most: MOST_ON_CALL_LIMIT_MINUTES,
        fallback: DEFAULT_ON_CALL_LIMIT_MINUTES,
      }),
    },
    severityIds: project.onCallLimitExemptSeverityIds,
    areChannelsOff:
      !channels[ProjectNotificationChannel.SMS] &&
      !channels[ProjectNotificationChannel.Call],
    incidentSeverities: incidentSeverities,
    alertSeverities: alertSeverities,
  };
};

interface SettingRowProps<T> {
  label: string;
  labelId: string;
  setting: SaveOnChange<T>;
  // A lock on the pickers, with the reason in the reader's words.
  gate: PermissionGateResult;
  // The sentence under the pickers.
  description: string;
  pickers: ReactElement;
  dataTestId: string;
}

// A setting of the limit: its name, its pickers and where its last change is.
const SettingRow: <T>(props: SettingRowProps<T>) => ReactElement = <T,>(
  props: SettingRowProps<T>,
): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div className="px-5 py-4 md:px-6" data-testid={`${props.dataTestId}-row`}>
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
        <span id={props.labelId} className="text-sm font-medium text-gray-900">
          {translator.translateText(props.label)}
        </span>
        <SaveStatus
          state={props.setting.saveState}
          dataTestId={`${props.dataTestId}-status`}
        />
      </div>
      <div className="mt-3 max-w-2xl">
        {props.gate.isAllowed ? (
          props.pickers
        ) : (
          <Tooltip text={props.gate.disabledReason} isTextTranslated={true}>
            {props.pickers}
          </Tooltip>
        )}
      </div>
      <p
        className="mt-2 text-sm text-gray-500"
        data-testid={`${props.dataTestId}-description`}
      >
        {props.description}
      </p>
      {props.setting.error ? (
        <p
          className="mt-1 text-sm text-red-600"
          role="alert"
          data-testid={`${props.dataTestId}-error`}
        >
          <ErrorInSentence
            message={props.setting.error}
            showWhereToLook={true}
          />
        </p>
      ) : (
        <></>
      )}
    </div>
  );
};

interface PickerProps {
  // The name of the setting the picker belongs to, read out before its own.
  settingLabelId: string;
  label: string;
  dataTestId: string;
  children: (labelledBy: string) => ReactElement;
}

const LabelledPicker: FunctionComponent<PickerProps> = (
  props: PickerProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const labelId: string = `on-call-limit-picker-${useId()}`;

  return (
    <div className="min-w-0" data-testid={props.dataTestId}>
      <span id={labelId} className="block text-sm text-gray-700">
        {translator.translateText(props.label)}
      </span>
      <div className="mt-1">
        {props.children(`${props.settingLabelId} ${labelId}`)}
      </div>
    </div>
  );
};

interface LimitsSettingProps {
  projectId: ObjectID;
  initialLimits: Limits;
}

const LimitsSetting: FunctionComponent<LimitsSettingProps> = (
  props: LimitsSettingProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const labelId: string = `on-call-limits-${useId()}`;
  const dataTestId: string = `${ON_CALL_MESSAGE_LIMITS_TEST_ID}-numbers`;

  // What the project has, for a save to send only what changed.
  const savedRef: MutableRefObject<Limits> = useRef<Limits>(
    props.initialLimits,
  );

  const columns: Array<LimitColumn> = [
    "onCallSmsLimit",
    "onCallPhoneCallLimit",
    "onCallLimitMinutes",
  ];

  const setting: SaveOnChange<Limits> = useSaveOnChange<Limits>({
    initialValue: props.initialLimits,
    save: async (limits: Limits): Promise<void> => {
      const changed: Partial<Limits> = {};

      for (const column of columns) {
        if (limits[column] !== savedRef.current[column]) {
          changed[column] = limits[column];
        }
      }

      await ModelAPI.updateById<Project>({
        modelType: Project,
        id: props.projectId,
        data: { ...changed },
      });

      savedRef.current = limits;
    },
    isSame: (first: Limits, second: Limits): boolean => {
      return columns.every((column: LimitColumn): boolean => {
        return first[column] === second[column];
      });
    },
  });

  // Read on every render: the permissions arrive after the first paint.
  const gate: PermissionGateResult = PermissionGate.checkColumnUpdate(
    new Project(),
    "onCallSmsLimit",
  );

  const getPicker: (data: {
    column: LimitColumn;
    label: string;
    choices: ReadonlyArray<number>;
    getText: (value: number) => string;
  }) => ReactElement = (data: {
    column: LimitColumn;
    label: string;
    choices: ReadonlyArray<number>;
    getText: (value: number) => string;
  }): ReactElement => {
    const options: Array<DropdownOption> = getLimitChoices(
      data.choices,
      setting.value[data.column],
    ).map((value: number): DropdownOption => {
      return {
        value: value,
        label: data.getText(value),
        isUserContent: true,
        isInPageDirection: true,
      };
    });

    return (
      <LabelledPicker
        settingLabelId={labelId}
        label={data.label}
        dataTestId={`${dataTestId}-${data.column}`}
      >
        {(labelledBy: string): ReactElement => {
          return (
            <Dropdown
              options={options}
              value={options.find((option: DropdownOption): boolean => {
                return option.value === setting.value[data.column];
              })}
              ariaLabelledby={labelledBy}
              isClearable={false}
              disabled={!gate.isAllowed}
              className="relative w-full overflow-visible rounded-md"
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                if (typeof value === "number" && gate.isAllowed) {
                  setting.change({ ...setting.value, [data.column]: value });
                }
              }}
            />
          );
        }}
      </LabelledPicker>
    );
  };

  const formatNumber: (value: number) => string = (value: number): string => {
    return translator.formatNumber(value);
  };

  return (
    <SettingRow<Limits>
      label={OnCallMessageLimitsCopy.limitLabel}
      labelId={labelId}
      setting={setting}
      gate={gate}
      description={getLongestWaitText(
        setting.value.onCallLimitMinutes,
        translator,
      )}
      dataTestId={dataTestId}
      pickers={
        <div className="grid grid-cols-2 gap-4 sm:grid-cols-3">
          {getPicker({
            column: "onCallSmsLimit",
            label: OnCallMessageLimitsCopy.smsLabel,
            choices: SMS_LIMIT_CHOICES,
            getText: formatNumber,
          })}
          {getPicker({
            column: "onCallPhoneCallLimit",
            label: OnCallMessageLimitsCopy.callsLabel,
            choices: CALL_LIMIT_CHOICES,
            getText: formatNumber,
          })}
          {getPicker({
            column: "onCallLimitMinutes",
            label: OnCallMessageLimitsCopy.windowLabel,
            choices: WINDOW_CHOICES_IN_MINUTES,
            getText: (minutes: number): string => {
              return getMinutesText(minutes, translator);
            },
          })}
        </div>
      }
    />
  );
};

interface SeveritiesSettingProps {
  projectId: ObjectID;
  initialSeverityIds: Array<string>;
  incidentSeverities: Array<SeverityChoice>;
  alertSeverities: Array<SeverityChoice>;
}

const SeveritiesSetting: FunctionComponent<SeveritiesSettingProps> = (
  props: SeveritiesSettingProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const labelId: string = `on-call-limit-severities-${useId()}`;
  const dataTestId: string = `${ON_CALL_MESSAGE_LIMITS_TEST_ID}-severities`;

  const setting: SaveOnChange<Array<string>> = useSaveOnChange<Array<string>>({
    initialValue: props.initialSeverityIds,
    save: async (severityIds: Array<string>): Promise<void> => {
      await ModelAPI.updateById<Project>({
        modelType: Project,
        id: props.projectId,
        data: { onCallLimitExemptSeverityIds: severityIds },
      });
    },
    // The same severities in another order are the same setting.
    isSame: (first: Array<string>, second: Array<string>): boolean => {
      return (
        first.length === second.length &&
        first.every((id: string): boolean => {
          return second.includes(id);
        })
      );
    },
  });

  // Read on every render: the permissions arrive after the first paint.
  const gate: PermissionGateResult = PermissionGate.checkColumnUpdate(
    new Project(),
    "onCallLimitExemptSeverityIds",
  );

  const getPicker: (data: {
    list: StateListType;
    label: string;
    severities: Array<SeverityChoice>;
  }) => ReactElement = (data: {
    list: StateListType;
    label: string;
    severities: Array<SeverityChoice>;
  }): ReactElement => {
    // Every severity in use, and any archived one that is still picked.
    const options: Array<DropdownOption> = data.severities
      .filter((severity: SeverityChoice): boolean => {
        return !severity.isArchived || setting.value.includes(severity.id);
      })
      .map((severity: SeverityChoice): DropdownOption => {
        return {
          value: severity.id,
          label: severity.name,
          isUserContent: isRecordNameAsWritten(data.list, severity.name),
          isArchived: severity.isArchived,
          ...(severity.color ? { color: severity.color } : {}),
        };
      });

    return (
      <LabelledPicker
        settingLabelId={labelId}
        label={data.label}
        dataTestId={`${dataTestId}-${data.list}`}
      >
        {(labelledBy: string): ReactElement => {
          return (
            <Dropdown
              options={options}
              value={options.filter((option: DropdownOption): boolean => {
                return setting.value.includes(String(option.value));
              })}
              isMultiSelect={true}
              ariaLabelledby={labelledBy}
              isClearable={false}
              disabled={!gate.isAllowed}
              placeholder={OnCallMessageLimitsCopy.severityPlaceholder}
              className="relative w-full overflow-visible rounded-md"
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                if (!gate.isAllowed) {
                  return;
                }

                const picked: Array<string> = (
                  Array.isArray(value) ? value : []
                ).map(String);

                // The other kind's picks stay as they are.
                setting.change([
                  ...setting.value.filter((id: string): boolean => {
                    return !data.severities.some(
                      (severity: SeverityChoice): boolean => {
                        return severity.id === id;
                      },
                    );
                  }),
                  ...picked,
                ]);
              }}
            />
          );
        }}
      </LabelledPicker>
    );
  };

  return (
    <SettingRow<Array<string>>
      label={OnCallMessageLimitsCopy.severitiesLabel}
      labelId={labelId}
      setting={setting}
      gate={gate}
      description={
        translator.translateText(
          setting.value.length > 0
            ? OnCallMessageLimitsCopy.severitiesDescription
            : OnCallMessageLimitsCopy.severitiesNone,
        ) || ""
      }
      dataTestId={dataTestId}
      pickers={
        <div className="grid gap-4 sm:grid-cols-2">
          {getPicker({
            list: StateListType.IncidentSeverity,
            label: OnCallMessageLimitsCopy.incidentSeveritiesLabel,
            severities: props.incidentSeverities,
          })}
          {getPicker({
            list: StateListType.AlertSeverity,
            label: OnCallMessageLimitsCopy.alertSeveritiesLabel,
            severities: props.alertSeverities,
          })}
        </div>
      }
    />
  );
};

const OnCallMessageLimitsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const ruledListClassName: string = useCardRuledListClassName();
  const translator: Translator = useTranslator();
  const [settings, setSettings] = useState<ProjectSettings | null>(null);
  const [isOn, setIsOn] = useState<boolean>(false);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const fetchSettings: () => Promise<void> = async (): Promise<void> => {
    setIsLoading(true);
    setError("");

    try {
      const loaded: ProjectSettings | null = await loadSettings(
        props.projectId,
      );

      setSettings(loaded);
      setIsOn(Boolean(loaded?.isOn));

      if (!loaded) {
        setError(
          translator.translateText("Project not found.") ||
            "Project not found.",
        );
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  useEffect(() => {
    void fetchSettings();
  }, [props.projectId.toString()]);

  // That both channels are off, for whoever turned the limit on.
  const getChannelsOffWarning: () => ReactNode = (): ReactNode => {
    if (!canChangeProjectNotificationChannels()) {
      return translator.translateText(OnCallMessageLimitsCopy.channelsOff);
    }

    return (
      <TranslatedSentence
        template={OnCallMessageLimitsCopy.channelsOffTurnOn}
        slots={{
          settingsLink: (
            <Link
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.SETTINGS_NOTIFICATION_SETTINGS] as Route,
              )}
              className="font-medium text-indigo-600 underline hover:text-indigo-800"
            >
              {translator.translateText(
                ProjectNotificationChannelsCopy.settingsLinkText,
              )}
            </Link>
          ),
        }}
      />
    );
  };

  const getBody: () => ReactElement = (): ReactElement => {
    if (isLoading) {
      return <DetailListSkeleton fields={3} columns={1} />;
    }

    if (error || !settings) {
      return (
        <ErrorMessage
          message={error}
          onRefreshClick={() => {
            void fetchSettings();
          }}
        />
      );
    }

    return (
      /*
       * Full-bleed rows, ruled like the card's own header rule: the body
       * reaches the card's edges and each row brings its own padding back.
       */
      <div className={ruledListClassName}>
        <div className="px-5 py-4 md:px-6">
          <ModelSwitchRow<Project>
            modelType={Project}
            modelId={props.projectId}
            column="limitOnCallSmsAndCalls"
            initialValue={settings.isOn}
            title={OnCallMessageLimitsCopy.switchTitle}
            getDescription={(isSwitchOn: boolean): string => {
              return isSwitchOn
                ? OnCallMessageLimitsCopy.switchOn
                : OnCallMessageLimitsCopy.switchOff;
            }}
            getWarning={(isSwitchOn: boolean): ReactNode => {
              return isSwitchOn && settings.areChannelsOff
                ? getChannelsOffWarning()
                : undefined;
            }}
            onSaved={setIsOn}
            dataTestId={`${ON_CALL_MESSAGE_LIMITS_TEST_ID}-switch`}
          />
        </div>
        {isOn ? (
          <>
            <LimitsSetting
              projectId={props.projectId}
              initialLimits={settings.limits}
            />
            <SeveritiesSetting
              projectId={props.projectId}
              initialSeverityIds={getSeveritiesLetThrough({
                chosen: settings.severityIds,
                severities: [
                  settings.incidentSeverities,
                  settings.alertSeverities,
                ],
              })}
              incidentSeverities={settings.incidentSeverities}
              alertSeverities={settings.alertSeverities}
            />
          </>
        ) : (
          <></>
        )}
      </div>
    );
  };

  return (
    <Card
      title={OnCallMessageLimitsCopy.cardTitle}
      description={OnCallMessageLimitsCopy.cardDescription}
    >
      <div data-testid={ON_CALL_MESSAGE_LIMITS_TEST_ID}>{getBody()}</div>
    </Card>
  );
};

export default OnCallMessageLimitsCard;
