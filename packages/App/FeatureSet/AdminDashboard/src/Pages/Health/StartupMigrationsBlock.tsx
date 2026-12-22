import { Green, Red } from "Common/Types/BrandColors";
import { JSONObject } from "Common/Types/JSON";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import { formatHealthDateTime as formatDateTime } from "./HealthTime";

/*
 * THE STARTUP MIGRATIONS THAT FAILED, ON THE MIGRATIONS PAGE (#12891).
 *
 * Startup migrations run each time OneUptime starts, to apply settings
 * from the environment, such as the GLOBAL_LLM_PROVIDER_* provider. One
 * that throws is skipped so the start goes on, and used to be logged alone:
 * a setting silently did not apply. Its failure is kept in MigrationFailure
 * until a later start runs it, and listed here: the latest attempt of each,
 * with its error.
 */

const StartupMigrationsBlock: FunctionComponent<{ status: unknown }> = (props: {
  status: unknown;
}): ReactElement => {
  const translator: Translator = useTranslator();

  // From a server before #12891, which does not say.
  if (!props.status || typeof props.status !== "object") {
    return <></>;
  }

  const failures: Array<JSONObject> = [];
  const seen: Set<string> = new Set();

  for (const row of ((props.status as JSONObject)["recentFailures"] ||
    []) as Array<JSONObject>) {
    const name: string = String(row?.["migrationName"] || "");

    // The latest attempt of each: they come newest first.
    if (name && !seen.has(name)) {
      seen.add(name);
      failures.push(row);
    }
  }

  const text: (words: string) => string = (words: string): string => {
    return translator.translateText(words) as string;
  };

  return (
    <div
      className="rounded-lg border border-gray-200 p-4"
      data-testid="startup-migrations"
      data-status={failures.length > 0 ? "Failed" : "Done"}
    >
      <div className="flex items-center justify-between gap-4">
        <div>
          <div className="text-sm font-semibold text-gray-900">
            {text("Startup migrations")}
          </div>
          <div className="text-xs text-gray-500 mt-0.5">
            {text(
              "Run each time OneUptime starts, to apply settings from the environment, such as the LLM provider. One that fails is skipped so OneUptime starts, and is listed here until a later start runs it.",
            )}
          </div>
        </div>
        <Statusbubble
          text={failures.length > 0 ? text("Failed") : text("No failures")}
          isUserContent={true}
          color={failures.length > 0 ? Red : Green}
          shouldAnimate={false}
        />
      </div>

      {failures.length > 0 ? (
        <ul
          className="mt-4 space-y-2"
          data-testid="startup-migrations-failures"
        >
          {failures.map((failure: JSONObject): ReactElement => {
            const host: string = String(failure["hostName"] || "");
            const version: string = String(failure["appVersion"] || "");
            const when: string = formatDateTime(failure["attemptedAt"]);

            return (
              <li
                key={String(failure["migrationName"])}
                className="rounded-md border border-red-200 bg-red-50 p-3 text-xs"
                data-testid="startup-migrations-failure"
              >
                <div className="font-mono font-semibold text-red-800 break-all">
                  {String(failure["migrationName"])}
                </div>
                <div
                  className="mt-1 text-red-700"
                  data-testid="startup-migrations-failure-when"
                >
                  {host && version
                    ? translator.translateTemplate(
                        "Failed on {{time}} on {{host}}, build {{version}}",
                        { time: when, host: host, version: version },
                        { setsValuesApart: true },
                      )
                    : translator.translateTemplate(
                        "Failed on {{time}}",
                        { time: when },
                        { setsValuesApart: true },
                      )}
                </div>
                <div
                  className="mt-2 font-mono text-red-700 whitespace-pre-wrap break-words"
                  data-testid="startup-migrations-failure-error"
                >
                  {String(failure["errorMessage"] || "")}
                </div>
              </li>
            );
          })}
        </ul>
      ) : (
        <></>
      )}
    </div>
  );
};

export default StartupMigrationsBlock;
