import { formatReaderFigure } from "Common/Types/DateLanguage";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { InstallationHealthComponent } from "Common/Types/InstallationHealth/InstallationHealthComponents";
import { JSONObject } from "Common/Types/JSON";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import HealthTiles from "@oneuptime/admin-dashboard/Components/HealthTiles/HealthTiles";
import HealthLicenseRequired, {
  HealthRequestError,
  toHealthRequestError,
} from "./HealthLicenseRequired";
import {
  getInstallationHealthCheck,
  InstallationHealthFindingsState,
  useInstallationHealthFindings,
} from "@oneuptime/admin-dashboard/Utils/InstallationHealthFindings";
import { formatInline, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

const toNumberOrNull: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (value === null || value === undefined) {
    return null;
  }

  const parsed: number = Number(value);
  return isNaN(parsed) ? null : parsed;
};

const bytesToReadable: (value: unknown) => string = (
  value: unknown,
): string => {
  const bytes: number | null = toNumberOrNull(value);

  if (bytes === null) {
    return EMPTY_VALUE_MARK;
  }
  if (bytes === 0) {
    return `${formatReaderFigure(0, { decimals: 0 })}\u00A0B`;
  }

  const units: Array<string> = ["B", "KB", "MB", "GB", "TB", "PB"];
  const exponent: number = Math.min(
    Math.floor(Math.log(bytes) / Math.log(1024)),
    units.length - 1,
  );
  const scaled: number = bytes / Math.pow(1024, exponent);
  const decimals: number = scaled >= 10 || exponent === 0 ? 0 : 1;

  // The figure held to its unit by a no-break space (#8720).
  return `${formatReaderFigure(scaled, { decimals: decimals })}\u00A0${units[exponent]}`;
};

const asObject: (value: unknown) => JSONObject = (
  value: unknown,
): JSONObject => {
  return (value || {}) as JSONObject;
};

// The parts a live figure is read for, shown loading until it comes.
const PARTS_WITH_FIGURES: ReadonlyArray<InstallationHealthComponent> = [
  InstallationHealthComponent.Postgres,
  InstallationHealthComponent.Valkey,
  InstallationHealthComponent.BackgroundQueues,
];

/*
 * The Enterprise part of the Health landing page (#13561): the tiles every
 * edition draws, each part coloured by the findings about it, with the
 * live figures only this edition reads - the database's size, Valkey's
 * memory, how many queues are healthy - and Unreachable for a datastore
 * that does not answer, whatever is found. The core page renders it under
 * What needs attention, inside the Health layout, and it reads again when
 * a Re-check of What needs attention answers.
 *
 * Without a license (402), the tiles stay, without figures, and the
 * license-required notice says what else is locked.
 */
const HealthOverview: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const findingsState: InstallationHealthFindingsState | null =
    useInstallationHealthFindings();
  // Read once, and again with each Re-check's answer: not as it is waited for.
  const check: number = getInstallationHealthCheck(findingsState);
  const [data, setData] = useState<JSONObject | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<HealthRequestError | null>(null);

  useEffect(() => {
    let isCurrent: boolean = true;

    const loadOverview: () => Promise<void> = async (): Promise<void> => {
      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.get<JSONObject>({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/admin/health/overview",
            ),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        if (isCurrent) {
          setError(null);
          setData(response.data);
        }
      } catch (err) {
        if (isCurrent) {
          setError(toHealthRequestError(err));
        }
      } finally {
        if (isCurrent) {
          setIsLoading(false);
        }
      }
    };

    loadOverview().catch(() => {
      // handled via setError
    });

    return (): void => {
      isCurrent = false;
    };
  }, [check]);

  const summary: JSONObject = asObject(data?.["summary"]);
  const postgres: JSONObject = asObject(summary["postgres"]);
  const clickhouse: JSONObject = asObject(summary["clickhouse"]);
  const redis: JSONObject = asObject(summary["redis"]);
  const queueRedis: JSONObject | null = redis["queueRedis"]
    ? asObject(redis["queueRedis"])
    : null;
  const queues: JSONObject = asObject(summary["queues"]);

  const totalQueues: number = toNumberOrNull(queues["totalQueues"]) || 0;
  const healthyQueues: number = toNumberOrNull(queues["healthyQueues"]) || 0;
  const unavailableQueues: number =
    toNumberOrNull(queues["unavailableQueues"]) || 0;
  const workersUnknownQueues: number =
    toNumberOrNull(queues["workersUnknownQueues"]) || 0;
  const failedJobs: number = toNumberOrNull(queues["failedJobs"]) || 0;
  /*
   * Only surface delayedJobs when the API also reports `scheduledJobs`,
   * proving recurring cron schedules have already been split out of
   * `delayedJobs` (safe across rolling upgrades).
   */
  const hasSplitDelayedCounts: boolean =
    toNumberOrNull(queues["scheduledJobs"]) !== null;
  const delayedJobs: number = hasSplitDelayedCounts
    ? toNumberOrNull(queues["delayedJobs"]) || 0
    : 0;

  const figures: Partial<Record<InstallationHealthComponent, string | null>> =
    {};
  const unreachable: Array<InstallationHealthComponent> = [];

  if (isLoading && !data) {
    for (const part of PARTS_WITH_FIGURES) {
      figures[part] = null;
    }
  }

  if (data) {
    if (postgres["connected"]) {
      figures[InstallationHealthComponent.Postgres] =
        translator.translateTemplate("Database {{size}}", {
          size: bytesToReadable(postgres["databaseSizeInBytes"]),
        });
    } else {
      unreachable.push(InstallationHealthComponent.Postgres);
    }

    if (!clickhouse["connected"]) {
      unreachable.push(InstallationHealthComponent.Clickhouse);
    }

    // The Valkey the queues run on, where it is another one, as well.
    if (redis["connected"] && (!queueRedis || queueRedis["connected"])) {
      const redisMax: number | null = toNumberOrNull(redis["maxMemoryInBytes"]);

      figures[InstallationHealthComponent.Valkey] =
        translator.translateTemplate("Memory {{size}}", {
          size: redisMax
            ? `${bytesToReadable(redis["usedMemoryInBytes"])} / ${bytesToReadable(redisMax)}`
            : bytesToReadable(redis["usedMemoryInBytes"]),
        });
    } else if (redis["configured"] !== false) {
      // On a server that runs without Valkey there is none to reach.
      unreachable.push(InstallationHealthComponent.Valkey);
    }

    // A queue whose state could not be read.
    if (unavailableQueues > 0) {
      unreachable.push(InstallationHealthComponent.BackgroundQueues);
    }

    if (totalQueues > 0) {
      figures[InstallationHealthComponent.BackgroundQueues] = formatInline(
        [
          translator.translatePlural(
            {
              one: "{{healthy}}/{{count}} queue healthy",
              other: "{{healthy}}/{{count}} queues healthy",
            },
            totalQueues,
            { healthy: translator.formatNumber(healthyQueues) },
          ),
          ...(failedJobs > 0
            ? [
                translator.translatePlural(
                  {
                    one: "{{count}} failed job",
                    other: "{{count}} failed jobs",
                  },
                  failedJobs,
                ),
              ]
            : []),
          // Where Valkey would not say who works the queues (#12927).
          ...(workersUnknownQueues > 0
            ? [translator.translateText("Workers unknown") as string]
            : []),
          ...(delayedJobs > 0
            ? [
                translator.translatePlural(
                  {
                    one: "{{count}} delayed job",
                    other: "{{count}} delayed jobs",
                  },
                  delayedJobs,
                ),
              ]
            : []),
        ],
        translator,
      );
    }
  }

  return (
    <div>
      <HealthTiles figures={figures} unreachable={unreachable} />
      {/* A 402 means the license, not the datastore: say so instead. */}
      {error?.isLicenseRequired ? (
        <HealthLicenseRequired className="mt-4" />
      ) : error ? (
        <Alert type={AlertType.DANGER} title={error.message} className="mt-4" />
      ) : (
        <></>
      )}
    </div>
  );
};

export default HealthOverview;
