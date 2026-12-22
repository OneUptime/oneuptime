import { compactDurationOf } from "./MigrationRunBlock";
import { InstallationHealthLevel } from "Common/Types/InstallationHealth/InstallationHealth";
import {
  readUpgradeReport,
  UpgradeReport,
  UpgradeReportDirection,
  UpgradeReportFinding,
} from "Common/Types/InstallationHealth/UpgradeReport";
import { translationKey } from "Common/Types/Translator";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { formatCompactDuration } from "Common/Utils/Milliseconds";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * AN UPGRADE'S REPORT, IN ONEUPTIME HEALTH'S LOG (#12894): the release it
 * came from and the one it went to, how long it took, the schema migrations
 * it applied, and the findings that came and went with it, in the reader's
 * language. The entry's message says the same in English, as the email to
 * master admins did (Workers' RecordUpgradeReports).
 */

export const UPGRADE_REPORT_COPY: {
  from: string;
  to: string;
  wentBackTo: string;
  took: string;
  notKnown: string;
  migrations: string;
  appeared: string;
  cleared: string;
  unchanged: string;
  nothingFound: string;
  more: { one: string; other: string };
} = {
  from: translationKey("From"),
  to: translationKey("To"),
  wentBackTo: translationKey("Went back to"),
  took: translationKey("Took"),
  notKnown: translationKey("Not known"),
  migrations: translationKey("Schema migrations applied"),
  appeared: translationKey("New since the upgrade"),
  cleared: translationKey("Cleared since the upgrade"),
  unchanged: translationKey(
    "No finding of OneUptime Health came or went with the upgrade.",
  ),
  nothingFound: translationKey(
    "Nothing needed attention in OneUptime Health before the upgrade or after it.",
  ),
  more: { one: "{{count}} more", other: "{{count}} more" },
};

export interface ComponentProps {
  // The Upgrade entry's metadata: the report.
  metadata: unknown;
}

// A value that is not known (null) is the quiet dash.
const Metric: FunctionComponent<{
  label: string;
  value: string | null;
}> = (props: { label: string; value: string | null }): ReactElement => {
  return (
    <div className="rounded-md border border-gray-200 px-3 py-2">
      <div className="text-xs text-gray-500">{props.label}</div>
      <div className="text-sm font-medium text-gray-900 mt-0.5 tabular-nums">
        {getValueOrQuietDash(props.value)}
      </div>
    </div>
  );
};

const FindingList: FunctionComponent<{
  title: string;
  findings: Array<UpgradeReportFinding>;
  count: number;
  translator: Translator;
}> = (props: {
  title: string;
  findings: Array<UpgradeReportFinding>;
  count: number;
  translator: Translator;
}): ReactElement => {
  if (props.count === 0) {
    return <></>;
  }

  const more: number = props.count - props.findings.length;

  return (
    <div>
      <div className="text-xs font-medium text-gray-600">{props.title}</div>
      <ul className="mt-1 space-y-1">
        {props.findings.map((finding: UpgradeReportFinding): ReactElement => {
          return (
            <li
              key={finding.key}
              className="flex items-start gap-2 text-sm text-gray-700"
            >
              <span
                aria-hidden="true"
                className={`mt-1.5 h-2 w-2 flex-none rounded-full ${
                  finding.level === InstallationHealthLevel.Fix
                    ? "bg-red-500"
                    : "bg-yellow-500"
                }`}
              />
              <span>{props.translator.translateTemplate(finding.title)}</span>
            </li>
          );
        })}
      </ul>
      {more > 0 ? (
        <div className="text-xs text-gray-500 mt-1">
          {props.translator.translatePlural(UPGRADE_REPORT_COPY.more, more)}
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

const UpgradeReportBlock: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const report: UpgradeReport | null = readUpgradeReport(props.metadata);

  if (!report) {
    return <></>;
  }

  const text: (words: string) => string = (words: string): string => {
    return translator.translateText(words) as string;
  };

  return (
    <div className="mt-3 space-y-3" data-testid="upgrade-report">
      <div className="grid grid-cols-2 md:grid-cols-4 gap-2">
        <Metric
          label={text(UPGRADE_REPORT_COPY.from)}
          value={report.fromVersion}
        />
        <Metric
          label={text(
            report.direction === UpgradeReportDirection.Down
              ? UPGRADE_REPORT_COPY.wentBackTo
              : UPGRADE_REPORT_COPY.to,
          )}
          value={report.toVersion}
        />
        <Metric
          label={text(UPGRADE_REPORT_COPY.took)}
          value={
            report.durationMs === null
              ? text(UPGRADE_REPORT_COPY.notKnown)
              : formatCompactDuration(
                  translator,
                  compactDurationOf(report.durationMs),
                  { padsAfterTheFirst: true },
                )
          }
        />
        <Metric
          label={text(UPGRADE_REPORT_COPY.migrations)}
          value={String(report.migrationCount)}
        />
      </div>

      {report.findingsAppearedCount === 0 &&
      report.findingsClearedCount === 0 ? (
        <div className="text-sm text-gray-500">
          {text(
            report.findingsAfterCount === 0
              ? UPGRADE_REPORT_COPY.nothingFound
              : UPGRADE_REPORT_COPY.unchanged,
          )}
        </div>
      ) : (
        <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
          <FindingList
            title={text(UPGRADE_REPORT_COPY.appeared)}
            findings={report.findingsAppeared}
            count={report.findingsAppearedCount}
            translator={translator}
          />
          <FindingList
            title={text(UPGRADE_REPORT_COPY.cleared)}
            findings={report.findingsCleared}
            count={report.findingsClearedCount}
            translator={translator}
          />
        </div>
      )}
    </div>
  );
};

export default UpgradeReportBlock;
