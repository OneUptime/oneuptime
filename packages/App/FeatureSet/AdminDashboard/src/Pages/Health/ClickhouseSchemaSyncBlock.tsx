import { Green, Red, Yellow } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import ClickhouseSchemaSyncUtil, {
  ClickhouseSchemaIssue,
  ClickhouseSchemaIssueKind,
  ClickhouseSchemaSyncSnapshot,
  ClickhouseSchemaSyncStatus,
} from "Common/Types/Database/ClickhouseSchemaSync";
import { translationKey } from "Common/Types/Translator";
import Statusbubble from "Common/UI/Components/StatusBubble/StatusBubble";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import { formatHealthDateTime as formatDateTime } from "./HealthTime";

/*
 * THE LATEST CLICKHOUSE SCHEMA SYNC, ON THE MIGRATIONS PAGE (#12891).
 *
 * The sync of ClickHouse's tables and views with the models, which the
 * migrate Job runs on every upgrade (and OneUptime as it starts, where no
 * Job does), only adds. What it could not do - a column whose type differs
 * from the model, a view it left out or could not create - it used to log
 * alone, mostly as warnings LOG_LEVEL=ERROR hides. The latest sync's row
 * (ClickhouseSchemaSync) lists each, with the table, the column and both
 * types, or the view and the telemetry it fills.
 */

// What one issue says, by its kind: each value set apart.
const ISSUE_WORDS: Record<ClickhouseSchemaIssueKind, string> = {
  [ClickhouseSchemaIssueKind.ColumnType]: translationKey(
    "{{table}}.{{column}} is {{actual}}, where the model has {{expected}}.",
  ),
  [ClickhouseSchemaIssueKind.ColumnNotAdded]: translationKey(
    "{{table}}.{{column}} could not be added: {{reason}}",
  ),
  [ClickhouseSchemaIssueKind.ViewLeftOut]: translationKey(
    "{{view}} is missing, so {{telemetry}} stop filling: its table's aggregate columns are of an older type, so it was not created.",
  ),
  [ClickhouseSchemaIssueKind.ViewLeftAsItIs]: translationKey(
    "{{view}} differs from the model, and was left as it is: recreating it could not be shown to be safe.",
  ),
  [ClickhouseSchemaIssueKind.ViewFailed]: translationKey(
    "{{view}} could not be created: {{reason}}",
  ),
};

const ClickhouseSchemaSyncBlock: FunctionComponent<{
  sync: unknown;
}> = (props: { sync: unknown }): ReactElement => {
  const translator: Translator = useTranslator();
  const sync: ClickhouseSchemaSyncSnapshot | null =
    ClickhouseSchemaSyncUtil.read(props.sync);

  // Before a sync was ever written, or from a server before #12891.
  if (!sync) {
    return <></>;
  }

  const text: (words: string) => string = (words: string): string => {
    return translator.translateText(words) as string;
  };
  const hasFailed: boolean = sync.status === ClickhouseSchemaSyncStatus.Failed;

  let statusText: string = text("In sync");
  let statusColor: Color = Green;

  if (hasFailed) {
    statusText = text("Failed");
    statusColor = Red;
  } else if (sync.issues.length > 0) {
    statusText = text("Differs from the model");
    statusColor = Yellow;
  }

  return (
    <div
      className="rounded-lg border border-gray-200 p-4"
      data-testid="clickhouse-schema-sync"
      data-status={sync.status}
    >
      <div className="flex items-center justify-between gap-4">
        <div>
          <div className="text-sm font-semibold text-gray-900">
            {text("ClickHouse schema sync")}
          </div>
          <div className="text-xs text-gray-500 mt-0.5">
            {text(
              "What the latest sync of ClickHouse's tables and views with the models could not do. It only adds: a column whose type differs, or a view it could not create, stays so until a data migration changes it.",
            )}
          </div>
        </div>
        <Statusbubble
          text={statusText}
          isUserContent={true}
          color={statusColor}
          shouldAnimate={false}
        />
      </div>

      <div className="mt-4 space-y-1 text-xs text-gray-600">
        <div
          className="flex justify-between gap-4"
          data-testid="clickhouse-schema-sync-release"
        >
          <span className="text-gray-500 flex-shrink-0">{text("Release")}</span>
          <span className="font-mono text-right break-all">
            {sync.appVersion}
          </span>
        </div>
        <div
          className="flex justify-between gap-4"
          data-testid="clickhouse-schema-sync-time"
        >
          <span className="text-gray-500 flex-shrink-0">{text("Synced")}</span>
          <span className="font-mono text-right break-all">
            {sync.hostName
              ? translator.translateTemplate(
                  "{{time}} on {{host}}",
                  { time: formatDateTime(sync.syncedAt), host: sync.hostName },
                  { setsValuesApart: true },
                )
              : getValueOrQuietDash(formatDateTime(sync.syncedAt))}
          </span>
        </div>
      </div>

      {hasFailed && sync.errorMessage ? (
        <div
          className="mt-4 rounded-md border border-red-200 bg-red-50 p-3 text-xs font-mono text-red-700 whitespace-pre-wrap break-words"
          data-testid="clickhouse-schema-sync-error"
        >
          {sync.errorMessage}
        </div>
      ) : (
        <></>
      )}

      {sync.issues.length > 0 ? (
        <ul
          className="mt-4 space-y-2 text-xs text-gray-700"
          data-testid="clickhouse-schema-sync-issues"
        >
          {sync.issues.map(
            (issue: ClickhouseSchemaIssue, index: number): ReactElement => {
              return (
                <li
                  key={index}
                  className="rounded-md border border-yellow-200 bg-yellow-50 px-3 py-2 break-words"
                  data-testid="clickhouse-schema-sync-issue"
                  data-kind={issue.kind}
                >
                  {translator.translateTemplate(
                    ISSUE_WORDS[issue.kind],
                    {
                      table: issue.table,
                      column: issue.column || "",
                      view: issue.view || "",
                      telemetry: issue.telemetry || issue.table,
                      expected: issue.expectedType || "",
                      actual: issue.actualType || "",
                      reason: issue.reason || "",
                    },
                    { setsValuesApart: true },
                  )}
                </li>
              );
            },
          )}
        </ul>
      ) : hasFailed ? (
        <></>
      ) : (
        <div
          className="mt-4 text-xs text-gray-500"
          data-testid="clickhouse-schema-sync-nothing"
        >
          {text("It found nothing it could not do.")}
        </div>
      )}
    </div>
  );
};

export default ClickhouseSchemaSyncBlock;
