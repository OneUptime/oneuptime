import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import {
  RAISED_LOG_LEVEL_DURATIONS_IN_MINUTES,
  RAISED_LOG_LEVEL_NAMES,
  RAISED_LOG_LEVEL_SERVICES,
  RaisedLogLevel,
  RaisedLogLevelName,
  RaisedLogLevelService,
  parseRaisedLogLevel,
} from "Common/Types/AdminDashboard/RaisedLogLevel";
import IconProp from "Common/Types/Icon/IconProp";
import {
  InstallKindWords,
  getInstallKindWords,
} from "Common/Types/InstallationHealth/InstallKindWords";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import { ServerInstallKind } from "Common/Types/ServerSetup/ServerSetupChecklist";
import { translationKey } from "Common/Types/Translator";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { getPageServerInstallKind } from "Common/UI/Utils/ServerInstallKind";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { formatHealthDateTime } from "./HealthTime";

/*
 * RAISE ONE KIND OF SERVICE'S LOG LEVEL FOR A WHILE (#12835).
 *
 * LOG_LEVEL is read when a service starts: to see one service's debug lines
 * an operator changed it for every service and restarted them all, which
 * could clear what was being debugged. Here a master admin raises the level
 * of one kind of service for 15 minutes, an hour or 4 hours, without a
 * restart, and it goes back to LOG_LEVEL by itself
 * (Common/Types/AdminDashboard/RaisedLogLevel). Every raise is recorded in
 * Instance Logs. On every edition, as are the diagnostic logs below it
 * (#12830).
 */

const ROUTE: string = "/admin/log-level";

const SERVICE_NAMES: Record<RaisedLogLevelService, string> = {
  [RaisedLogLevelService.App]: translationKey("App"),
  [RaisedLogLevelService.Worker]: translationKey("Worker"),
  [RaisedLogLevelService.TelemetryWriter]: translationKey("Telemetry writer"),
  [RaisedLogLevelService.Probe]: translationKey("Global probes"),
  [RaisedLogLevelService.Runner]: translationKey("Global Runner"),
};

const SERVICE_DESCRIPTIONS: Record<RaisedLogLevelService, string> = {
  [RaisedLogLevelService.App]: translationKey(
    "The API and the dashboards: on Docker Compose, everything but the probes and the Runner.",
  ),
  [RaisedLogLevelService.Worker]: translationKey(
    "The background jobs: the Helm chart's worker pods, or the app where it runs them.",
  ),
  [RaisedLogLevelService.TelemetryWriter]: translationKey(
    "The Helm chart's telemetry writer pods.",
  ),
  [RaisedLogLevelService.Probe]: translationKey(
    "The probes this install runs, from their next check-in, within a minute. Never a project's own probes.",
  ),
  [RaisedLogLevelService.Runner]: translationKey(
    "The Runner this install runs, from its next heartbeat. Never a project's own Runners.",
  ),
};

const DURATION_NAMES: Record<number, string> = {
  15: translationKey("15 minutes"),
  60: translationKey("1 hour"),
  240: translationKey("4 hours"),
};

/*
 * The kinds of service described as each install runs them (#13405): the
 * Helm chart's pods only on Kubernetes. On Docker Compose the worker and
 * telemetry writer tiers are the scale overlay's containers; the standalone
 * quickstart runs neither, as its app runs the background jobs and writes
 * the telemetry. An install of unknown kind reads SERVICE_DESCRIPTIONS.
 */
export const SERVICE_DESCRIPTIONS_ON: Readonly<
  Partial<Record<RaisedLogLevelService, InstallKindWords>>
> = {
  [RaisedLogLevelService.Worker]: {
    [ServerInstallKind.DockerCompose]: translationKey(
      "The background jobs: the scale overlay's worker and critical-worker containers, or the app where it runs them.",
    ),
    [ServerInstallKind.Kubernetes]:
      SERVICE_DESCRIPTIONS[RaisedLogLevelService.Worker],
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "The background jobs, which the app runs on the quickstart: the whole app logs at this level.",
    ),
  },
  [RaisedLogLevelService.TelemetryWriter]: {
    [ServerInstallKind.DockerCompose]: translationKey(
      "The scale overlay's telemetry-writer containers.",
    ),
    [ServerInstallKind.Kubernetes]:
      SERVICE_DESCRIPTIONS[RaisedLogLevelService.TelemetryWriter],
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "The quickstart runs no telemetry-writer containers: its app writes the telemetry, so raise App instead.",
    ),
  },
};

// The kinds of service to raise, each described as this install runs it.
export const getRaiseLogLevelServiceOptions: (
  installKind: ServerInstallKind | null | undefined,
) => Array<DropdownOption> = (
  installKind: ServerInstallKind | null | undefined,
): Array<DropdownOption> => {
  return RAISED_LOG_LEVEL_SERVICES.map(
    (service: RaisedLogLevelService): DropdownOption => {
      return {
        value: service,
        label: SERVICE_NAMES[service],
        description: getInstallKindWords({
          installKind: installKind,
          both: SERVICE_DESCRIPTIONS[service],
          byInstallKind: SERVICE_DESCRIPTIONS_ON[service],
        }),
      };
    },
  );
};

// LOG_LEVEL's own names, in every language.
const LEVEL_OPTIONS: Array<DropdownOption> = RAISED_LOG_LEVEL_NAMES.map(
  (level: RaisedLogLevelName): DropdownOption => {
    return { value: level, label: level, isUserContent: true };
  },
);

const DURATION_OPTIONS: Array<DropdownOption> =
  RAISED_LOG_LEVEL_DURATIONS_IN_MINUTES.map(
    (minutes: number): DropdownOption => {
      return {
        value: minutes,
        label: DURATION_NAMES[minutes] || String(minutes),
      };
    },
  );

const readRaises: (data: JSONObject) => Array<RaisedLogLevel> = (
  data: JSONObject,
): Array<RaisedLogLevel> => {
  const raises: Array<RaisedLogLevel> = [];

  for (const value of (data["raises"] || []) as JSONArray) {
    const raise: RaisedLogLevel | null = parseRaisedLogLevel(value);

    if (raise) {
      raises.push(raise);
    }
  }

  return raises;
};

const RaiseLogLevel: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const serviceOptions: Array<DropdownOption> = getRaiseLogLevelServiceOptions(
    getPageServerInstallKind(),
  );
  const [raises, setRaises] = useState<Array<RaisedLogLevel>>([]);
  const [service, setService] = useState<RaisedLogLevelService>(
    RaisedLogLevelService.App,
  );
  const [level, setLevel] = useState<RaisedLogLevelName>("DEBUG");
  const [minutes, setMinutes] = useState<number>(15);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [error, setError] = useState<string>("");

  const load: () => Promise<void> = async (): Promise<void> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(ROUTE),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      setRaises(readRaises(response.data));
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsLoading(false);
    }
  };

  useEffect(() => {
    load().catch(() => {
      // handled via setError
    });
  }, []);

  const send: (route: string, data: JSONObject) => Promise<void> = async (
    route: string,
    data: JSONObject,
  ): Promise<void> => {
    setError("");
    setIsSaving(true);

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(route),
          data: data,
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      await load();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsSaving(false);
    }
  };

  const serviceName: (raise: RaisedLogLevel) => string = (
    raise: RaisedLogLevel,
  ): string => {
    const name: string = SERVICE_NAMES[raise.service];

    return translator.translateText(name) || name;
  };

  return (
    <Card
      title="Raise log level"
      description="Log more for one kind of service for a while, without restarting it: it goes back to LOG_LEVEL by itself. DEBUG lines can hold sensitive data. Every raise is recorded in Instance Logs."
    >
      <div>
        {error ? (
          <Alert type={AlertType.DANGER} title={error} className="mb-4" />
        ) : (
          <></>
        )}

        {!isLoading && raises.length === 0 ? (
          <p className="mb-4 text-sm text-gray-500">
            {translator.translateText(
              "Every service logs at its LOG_LEVEL: none is raised.",
            )}
          </p>
        ) : (
          <></>
        )}

        {raises.map((raise: RaisedLogLevel): ReactElement => {
          return (
            <div
              key={raise.service}
              className="mb-3 flex flex-col gap-2 rounded-lg border border-yellow-200 bg-yellow-50 p-3 sm:flex-row sm:items-center sm:justify-between"
              data-testid={`raised-log-level-${raise.service}`}
            >
              <span className="text-sm text-gray-800">
                {translator.translateTemplate(
                  "{{service}} logs at {{level}} until {{time}}.",
                  {
                    service: serviceName(raise),
                    level: raise.level,
                    time: formatHealthDateTime(raise.until),
                  },
                  { setsValuesApart: true },
                )}
              </span>
              <Button
                title="Back to LOG_LEVEL now"
                buttonStyle={ButtonStyleType.NORMAL}
                buttonSize={ButtonSize.Small}
                disabled={isSaving}
                dataTestId={`end-raised-log-level-${raise.service}`}
                onClick={() => {
                  send(`${ROUTE}/end`, { service: raise.service }).catch(() => {
                    // handled via setError
                  });
                }}
              />
            </div>
          );
        })}

        <div className="mt-2 grid grid-cols-1 gap-3 sm:grid-cols-3">
          <div>
            <label
              htmlFor="raise-log-level-service"
              className="mb-1 block text-xs font-medium text-gray-500"
            >
              {translator.translateText("Services")}
            </label>
            <Dropdown
              inputId="raise-log-level-service"
              options={serviceOptions}
              value={serviceOptions.find((option: DropdownOption): boolean => {
                return option.value === service;
              })}
              isClearable={false}
              dataTestId="raise-log-level-service"
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                if (value) {
                  setService(value as RaisedLogLevelService);
                }
              }}
            />
          </div>
          <div>
            <label
              htmlFor="raise-log-level-level"
              className="mb-1 block text-xs font-medium text-gray-500"
            >
              {translator.translateText("Level")}
            </label>
            <Dropdown
              inputId="raise-log-level-level"
              options={LEVEL_OPTIONS}
              value={LEVEL_OPTIONS.find((option: DropdownOption): boolean => {
                return option.value === level;
              })}
              isClearable={false}
              dataTestId="raise-log-level-level"
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                if (value) {
                  setLevel(value as RaisedLogLevelName);
                }
              }}
            />
          </div>
          <div>
            <label
              htmlFor="raise-log-level-minutes"
              className="mb-1 block text-xs font-medium text-gray-500"
            >
              {translator.translateText("For how long")}
            </label>
            <Dropdown
              inputId="raise-log-level-minutes"
              options={DURATION_OPTIONS}
              value={DURATION_OPTIONS.find(
                (option: DropdownOption): boolean => {
                  return option.value === minutes;
                },
              )}
              isClearable={false}
              dataTestId="raise-log-level-minutes"
              onChange={(
                value: DropdownValue | Array<DropdownValue> | null,
              ) => {
                const chosen: number = Number(value);

                if (Number.isFinite(chosen) && chosen > 0) {
                  setMinutes(chosen);
                }
              }}
            />
          </div>
        </div>

        <div className="mt-4 flex justify-end">
          <Button
            title="Raise log level"
            icon={IconProp.ArrowUp}
            buttonStyle={ButtonStyleType.PRIMARY}
            isLoading={isSaving}
            dataTestId="raise-log-level-submit"
            onClick={() => {
              send(ROUTE, {
                service: service,
                level: level,
                minutes: minutes,
              }).catch(() => {
                // handled via setError
              });
            }}
          />
        </div>
      </div>
    </Card>
  );
};

export default RaiseLogLevel;
