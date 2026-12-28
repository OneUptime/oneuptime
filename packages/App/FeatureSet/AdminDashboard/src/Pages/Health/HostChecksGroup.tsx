import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import HostChecksUtil, {
  HOST_CHECKS_LINES,
  HOST_CHECKS_TITLES,
  HostChecksSource,
  InstallationHealthHostChecksLine,
} from "Common/Types/InstallationHealth/HostChecks";
import { InstallationHealthFinding } from "Common/Types/InstallationHealth/InstallationHealth";
import { composedValue, TemplateValues } from "Common/Types/Translator";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * SEEN FROM THE HOST, AND FROM THE CLUSTER, ON ONEUPTIME HEALTH (#12820).
 *
 * What the scheduled doctor last reported: `npm run doctor -- --report` on
 * the Docker Compose server, and the Helm chart's doctor CronJob in the
 * cluster. Under each view's heading: when its last report came and how
 * often its check runs, the checks it could not run, and what it found,
 * worst first, in the rows OneUptime Health lists its own findings in - or
 * that it found nothing. That its reports stopped is one of those findings.
 * The card's verdict counts them with the server's own.
 */

export interface HostChecksFindings {
  // The findings OneUptime Health makes itself, and this browser's: listed as before.
  own: Array<InstallationHealthFinding>;
  // The scheduled doctor's, by the view they are from.
  bySource: Partial<Record<HostChecksSource, Array<InstallationHealthFinding>>>;
}

/*
 * The scheduled doctor's findings set apart, by view: those of a view the
 * answer has a line of. Any other finding stays where it was.
 */
export const splitHostChecksFindings: (data: {
  findings: Array<InstallationHealthFinding>;
  lines: Array<InstallationHealthHostChecksLine>;
}) => HostChecksFindings = (data: {
  findings: Array<InstallationHealthFinding>;
  lines: Array<InstallationHealthHostChecksLine>;
}): HostChecksFindings => {
  const sources: Array<HostChecksSource> = data.lines.map(
    (line: InstallationHealthHostChecksLine): HostChecksSource => {
      return line.source;
    },
  );
  const split: HostChecksFindings = { own: [], bySource: {} };

  for (const finding of data.findings) {
    const source: HostChecksSource | null = HostChecksUtil.sourceOfFindingId(
      finding.id,
    );

    if (source && sources.includes(source)) {
      split.bySource[source] = [...(split.bySource[source] || []), finding];
    } else {
      split.own.push(finding);
    }
  }

  return split;
};

/*
 * When the last report came, in the reader's zone and on their clock, and
 * how often the check runs, in their language's plural - or that it was
 * run by hand.
 */
export const HostChecksLastReport: FunctionComponent<{
  line: InstallationHealthHostChecksLine;
}> = (props: { line: InstallationHealthHostChecksLine }): ReactElement => {
  const translator: Translator = useTranslator();
  const everyMinutes: number | null = props.line.everyMinutes;
  const values: TemplateValues = {
    time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
      OneUptimeDate.fromString(props.line.receivedAt),
    ),
  };

  if (everyMinutes !== null) {
    const every: { one: string; other: string; count: number } =
      HostChecksUtil.getEvery(everyMinutes);

    values["every"] = composedValue((sentence: Translator): string => {
      return sentence.translatePlural(
        { one: every.one, other: every.other },
        every.count,
      );
    });
  }

  return (
    <p
      className={`text-xs ${props.line.isOverdue ? "text-amber-700" : "text-gray-500"}`}
      data-testid="installation-health-host-checks-last-report"
    >
      {translator.translateTemplate(
        everyMinutes !== null
          ? HOST_CHECKS_LINES.scheduled
          : HOST_CHECKS_LINES.byHand,
        values,
      )}
    </p>
  );
};

export const HostChecksGroups: FunctionComponent<{
  lines: Array<InstallationHealthHostChecksLine>;
  bySource: HostChecksFindings["bySource"];
  // A view's findings, in the rows of the card's own list.
  renderFindings: (findings: Array<InstallationHealthFinding>) => ReactElement;
}> = (props: {
  lines: Array<InstallationHealthHostChecksLine>;
  bySource: HostChecksFindings["bySource"];
  renderFindings: (findings: Array<InstallationHealthFinding>) => ReactElement;
}): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <>
      {props.lines.map(
        (line: InstallationHealthHostChecksLine): ReactElement => {
          const findings: Array<InstallationHealthFinding> =
            props.bySource[line.source] || [];

          return (
            <div
              key={line.source}
              className="mt-4 space-y-2 border-t border-gray-100 pt-4"
              data-testid={`installation-health-host-checks-${line.source}`}
            >
              <h3 className="text-sm font-semibold text-gray-900">
                {translator.translateTemplate(HOST_CHECKS_TITLES[line.source])}
              </h3>
              <HostChecksLastReport line={line} />
              {line.skipped.length > 0 ? (
                <p
                  className="break-words text-xs text-gray-500"
                  data-testid="installation-health-host-checks-skipped"
                >
                  {translator.translateTemplate(HOST_CHECKS_LINES.skipped, {
                    checks: HostChecksUtil.getSkippedNames(line),
                  })}
                </p>
              ) : (
                <></>
              )}
              {findings.length > 0 ? (
                props.renderFindings(findings)
              ) : (
                <div
                  className="flex items-center gap-2 text-sm text-gray-700"
                  data-testid="installation-health-host-checks-nothing-found"
                >
                  <Icon
                    icon={IconProp.CheckCircle}
                    size={SizeProp.Regular}
                    className="h-5 w-5 flex-shrink-0 text-green-500"
                  />
                  {translator.translateTemplate(HOST_CHECKS_LINES.nothingFound)}
                </div>
              )}
            </div>
          );
        },
      )}
    </>
  );
};
