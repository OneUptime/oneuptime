import Dictionary from "Common/Types/Dictionary";
import {
  FLEET_LOG_WINDOWS_IN_MINUTES,
  FleetLogLevelFilter,
  FleetLogSource,
} from "Common/Types/Fleet/FleetLog";
import {
  FLEET_ROLES,
  FLEET_ROLE_TITLES,
  FleetRole,
  isFleetRole,
} from "Common/Types/Fleet/FleetRole";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import { PluralTemplate, translationKey } from "Common/Types/Translator";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import Input from "Common/UI/Components/Input/Input";
import { writeReaderMoment } from "Common/UI/Utils/ReaderMoments";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * EVERY ONEUPTIME PROCESS'S WARNINGS AND ERRORS (#12827): Diagnostic Logs'
 * first tab.
 *
 * The lines of the app, the workers, ingest, the telemetry writers, the
 * status pages, the global probes and the global Runner, kept in Valkey for
 * a day (Common/Server/Utils/Fleet/FleetLogStream), newest first. Each says
 * which process and which replica (its pod or container) wrote it, and the
 * reference of the request it was written in; an error's stack folds under
 * it. Filtered by level, process, replica and time, and searched by an
 * error reference - what an error message shows, and what "Open the
 * matching log lines" opens this with - or by words.
 *
 * When Valkey cannot be read, the server answers with the lines of the app
 * process that answered, and the tab says so.
 */

export interface FleetLogFilters {
  level: FleetLogLevelFilter;
  // Every process when null.
  role: FleetRole | null;
  // Every replica when null.
  replica: string | null;
  minutes: number;
  // An error reference, or words: empty for none.
  search: string;
}

export const DEFAULT_FLEET_LOG_FILTERS: FleetLogFilters = {
  level: FleetLogLevelFilter.WarningsAndErrors,
  role: null,
  replica: null,
  minutes: 1440,
  search: "",
};

/*
 * The filters as the logs route reads them (readFleetLogQuery), each value
 * encoded: URL writes a query's values as they are given.
 */
export const fleetLogFiltersToQuery: (
  filters: FleetLogFilters,
) => Dictionary<string> = (filters: FleetLogFilters): Dictionary<string> => {
  const query: Dictionary<string> = {
    level: filters.level,
    minutes: String(filters.minutes),
  };

  if (filters.role) {
    query["role"] = filters.role;
  }

  if (filters.replica) {
    query["replica"] = filters.replica;
  }

  if (filters.search.trim()) {
    query["search"] = filters.search.trim();
  }

  for (const key of Object.keys(query)) {
    query[key] = encodeURIComponent(query[key] || "");
  }

  return query;
};

const LEVEL_OPTIONS: Array<DropdownOption> = [
  {
    value: FleetLogLevelFilter.WarningsAndErrors,
    label: translationKey("Warnings and errors"),
  },
  { value: FleetLogLevelFilter.Errors, label: translationKey("Errors") },
  {
    value: FleetLogLevelFilter.Everything,
    label: translationKey("All kept lines"),
    description: translationKey(
      "With the INFO and DEBUG lines kept while a service's log level is raised.",
    ),
  },
];

const WINDOW_NAMES: Record<number, string> = {
  15: translationKey("Last 15 minutes"),
  60: translationKey("Last hour"),
  360: translationKey("Last 6 hours"),
  1440: translationKey("Last 24 hours"),
};

const WINDOW_OPTIONS: Array<DropdownOption> = FLEET_LOG_WINDOWS_IN_MINUTES.map(
  (minutes: number): DropdownOption => {
    return {
      value: minutes,
      label: WINDOW_NAMES[minutes] || String(minutes),
    };
  },
);

const ROLE_OPTIONS: Array<DropdownOption> = FLEET_ROLES.map(
  (role: FleetRole): DropdownOption => {
    return { value: role, label: FLEET_ROLE_TITLES[role] };
  },
);

const LINES_SHOWN: PluralTemplate = {
  one: translationKey("{{count}} line, newest first."),
  other: translationKey("{{count}} lines, newest first."),
};

const MORE_LINES_MATCH: PluralTemplate = {
  one: translationKey(
    "The newest {{count}} line that matches is shown: narrow the filters to see older ones.",
  ),
  other: translationKey(
    "The newest {{count}} lines that match are shown: narrow the filters to see older ones.",
  ),
};

// Tailwind text colour for a level, on the panel's dark ground.
const levelClass: (level: string) => string = (level: string): string => {
  if (level === "ERROR" || level === "FATAL") {
    return "text-red-400";
  }

  if (level === "WARN") {
    return "text-amber-400";
  }

  return "text-sky-300";
};

interface ReplicaOfRole {
  role: FleetRole;
  replica: string;
}

const readReplicas: (section: JSONObject) => Array<ReplicaOfRole> = (
  section: JSONObject,
): Array<ReplicaOfRole> => {
  const replicas: Array<ReplicaOfRole> = [];

  for (const value of (section["replicas"] || []) as JSONArray) {
    const item: JSONObject = (value || {}) as JSONObject;

    if (isFleetRole(item["role"]) && typeof item["replica"] === "string") {
      replicas.push({ role: item["role"], replica: item["replica"] });
    }
  }

  return replicas;
};

export interface ComponentProps {
  // The logs route's `application` answer.
  section: JSONObject;
  filters: FleetLogFilters;
  isLoading: boolean;
  onFiltersChange: (filters: FleetLogFilters) => void;
}

const FleetLogLines: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [searchText, setSearchText] = useState<string>(props.filters.search);

  // A search set from elsewhere (an error's "Open the matching log lines").
  useEffect(() => {
    setSearchText(props.filters.search);
  }, [props.filters.search]);

  const change: (patch: Partial<FleetLogFilters>) => void = (
    patch: Partial<FleetLogFilters>,
  ): void => {
    props.onFiltersChange({ ...props.filters, ...patch });
  };

  const say: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const roleTitle: (role: unknown) => string = (role: unknown): string => {
    return isFleetRole(role) ? say(FLEET_ROLE_TITLES[role]) : String(role);
  };

  const replicaOptions: Array<DropdownOption> = readReplicas(props.section)
    .filter((replica: ReplicaOfRole): boolean => {
      return !props.filters.role || replica.role === props.filters.role;
    })
    .map((replica: ReplicaOfRole): DropdownOption => {
      return {
        value: replica.replica,
        label: replica.replica,
        description: roleTitle(replica.role),
        isUserContent: true,
      };
    });

  const entries: JSONArray = (props.section["entries"] || []) as JSONArray;
  const isThisProcessOnly: boolean =
    props.section["source"] === FleetLogSource.ThisProcess;
  const answeredBy: JSONObject = (props.section["answeredBy"] ||
    {}) as JSONObject;

  return (
    <div data-testid="fleet-log-lines">
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
        <div>
          <label
            htmlFor="fleet-log-level"
            className="mb-1 block text-xs font-medium text-gray-500"
          >
            {say("Level")}
          </label>
          <Dropdown
            inputId="fleet-log-level"
            options={LEVEL_OPTIONS}
            value={LEVEL_OPTIONS.find((option: DropdownOption): boolean => {
              return option.value === props.filters.level;
            })}
            isClearable={false}
            dataTestId="fleet-log-level"
            onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
              if (value) {
                change({ level: value as FleetLogLevelFilter });
              }
            }}
          />
        </div>
        <div>
          <label
            htmlFor="fleet-log-role"
            className="mb-1 block text-xs font-medium text-gray-500"
          >
            {say("Process")}
          </label>
          <Dropdown
            inputId="fleet-log-role"
            options={ROLE_OPTIONS}
            placeholder={translationKey("Every process")}
            value={ROLE_OPTIONS.find((option: DropdownOption): boolean => {
              return option.value === props.filters.role;
            })}
            isClearable={true}
            dataTestId="fleet-log-role"
            onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
              change({
                role: isFleetRole(value) ? value : null,
                replica: null,
              });
            }}
          />
        </div>
        <div>
          <label
            htmlFor="fleet-log-replica"
            className="mb-1 block text-xs font-medium text-gray-500"
          >
            {say("Replica")}
          </label>
          <Dropdown
            inputId="fleet-log-replica"
            options={replicaOptions}
            placeholder={translationKey("Every replica")}
            value={replicaOptions.find((option: DropdownOption): boolean => {
              return option.value === props.filters.replica;
            })}
            isClearable={true}
            dataTestId="fleet-log-replica"
            onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
              change({ replica: typeof value === "string" ? value : null });
            }}
          />
        </div>
        <div>
          <label
            htmlFor="fleet-log-window"
            className="mb-1 block text-xs font-medium text-gray-500"
          >
            {say("Time")}
          </label>
          <Dropdown
            inputId="fleet-log-window"
            options={WINDOW_OPTIONS}
            value={WINDOW_OPTIONS.find((option: DropdownOption): boolean => {
              return option.value === props.filters.minutes;
            })}
            isClearable={false}
            dataTestId="fleet-log-window"
            onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
              const minutes: number = Number(value);

              if (FLEET_LOG_WINDOWS_IN_MINUTES.includes(minutes)) {
                change({ minutes: minutes });
              }
            }}
          />
        </div>
      </div>

      <div className="mt-3 flex flex-col gap-2 sm:flex-row sm:items-end">
        <div className="flex-1">
          <label
            htmlFor="fleet-log-search"
            className="mb-1 block text-xs font-medium text-gray-500"
          >
            {say("Search")}
          </label>
          <Input
            id="fleet-log-search"
            value={searchText}
            placeholder={translationKey(
              "An error reference, such as 1a2b3c4d, or words in a line",
            )}
            dataTestId="fleet-log-search"
            disableSpellCheck={true}
            isSearchOrFilter={true}
            onChange={(value: string) => {
              setSearchText(value);
            }}
            onEnterPress={() => {
              change({ search: searchText.trim() });
            }}
          />
        </div>
        <Button
          title="Search"
          buttonStyle={ButtonStyleType.NORMAL}
          buttonSize={ButtonSize.Normal}
          isLoading={props.isLoading}
          dataTestId="fleet-log-search-button"
          onClick={() => {
            change({ search: searchText.trim() });
          }}
        />
      </div>

      {isThisProcessOnly && !props.section["unavailableReason"] ? (
        <p
          className="mt-4 text-sm text-gray-500"
          data-testid="fleet-log-without-valkey"
        >
          {translator.translateTemplate(
            "This OneUptime runs without Valkey, so these are the warnings and errors {{replica}} logged since it started, and those its global probes sent it.",
            { replica: String(answeredBy["replica"] || "") },
            { setsValuesApart: true },
          )}
        </p>
      ) : isThisProcessOnly ? (
        <Alert
          type={AlertType.WARNING}
          className="mt-4"
          title={translator.translateTemplate(
            "Valkey could not be read, so these are only the recent lines of the app process that answered, {{replica}}. Every process's lines are back once Valkey is.",
            { replica: String(answeredBy["replica"] || "") },
            { setsValuesApart: true },
          )}
          dataTestId="fleet-log-this-process-only"
        />
      ) : (
        <p className="mt-4 text-sm text-gray-500">
          {say(
            "Every OneUptime process's warnings and errors of the last day: the app, the workers, ingest, the telemetry writers, the status pages, the global probes and the global Runner.",
          )}
        </p>
      )}

      {entries.length === 0 ? (
        <div
          className="mt-3 text-sm italic text-gray-500"
          data-testid="fleet-log-no-lines"
        >
          {say("No lines match these filters.")}
        </div>
      ) : (
        <div>
          <p className="mt-2 text-xs text-gray-500">
            {props.section["isTruncated"]
              ? translator.translatePlural(MORE_LINES_MATCH, entries.length)
              : translator.translatePlural(LINES_SHOWN, entries.length)}
          </p>
          <div className="mt-2 max-h-[36rem] overflow-auto rounded-md bg-gray-900 p-3 font-mono text-xs leading-relaxed text-gray-100">
            <div className="max-md:hidden border-b border-gray-700 pb-1 text-gray-500 md:grid md:grid-cols-[11rem_3.5rem_8rem_12rem_minmax(0,1fr)] md:gap-x-3">
              <span>{say("Time")}</span>
              <span>{say("Level")}</span>
              <span>{say("Process")}</span>
              <span>{say("Replica")}</span>
              <span>{say("Message")}</span>
            </div>
            {entries.map((value: unknown, index: number): ReactElement => {
              const entry: JSONObject = (value || {}) as JSONObject;
              const level: string = String(entry["level"] || "");
              const time: Date = new Date(String(entry["time"] || ""));
              const reference: string = String(entry["reference"] || "");
              const stack: string = String(entry["stack"] || "");

              return (
                <div
                  key={String(entry["id"] || index)}
                  className="border-b border-gray-800 py-1.5 md:grid md:grid-cols-[11rem_3.5rem_8rem_12rem_minmax(0,1fr)] md:gap-x-3"
                  data-testid="fleet-log-line"
                >
                  <span className="block text-gray-500">
                    {isNaN(time.getTime())
                      ? String(entry["time"] || "")
                      : writeReaderMoment(time, { includeSeconds: true })}
                  </span>
                  <span className={`block font-semibold ${levelClass(level)}`}>
                    {level}
                  </span>
                  <span
                    className="block text-sky-300"
                    data-testid="fleet-log-line-role"
                  >
                    {roleTitle(entry["role"])}
                  </span>
                  <span
                    className="block break-all text-gray-100"
                    data-testid="fleet-log-line-replica"
                  >
                    {String(entry["replica"] || "")}
                  </span>
                  <div className="min-w-0">
                    <div className="whitespace-pre-wrap break-words">
                      {String(entry["message"] || "")}
                    </div>
                    {reference ? (
                      <div className="text-gray-500">
                        {translator.translateTemplate(
                          "Reference {{reference}}",
                          { reference: reference },
                          { setsValuesApart: true },
                        )}
                      </div>
                    ) : (
                      <></>
                    )}
                    {stack ? (
                      <details className="mt-1">
                        <summary className="cursor-pointer text-gray-500">
                          {say("Stack trace")}
                        </summary>
                        <pre
                          className="mt-1 whitespace-pre-wrap break-words text-gray-100"
                          data-testid="fleet-log-line-stack"
                        >
                          {stack}
                        </pre>
                      </details>
                    ) : (
                      <></>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
};

export default FleetLogLines;
