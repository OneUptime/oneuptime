import ObjectID from "../../../../Types/ObjectID";
import { JSONObject } from "../../../../Types/JSON";
import SeriesLabelDisplay from "../../../../Types/Monitor/SeriesContext/SeriesLabelDisplay";
import Alert from "../../../../Models/DatabaseModels/Alert";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../../Utils/Markdown/FeedMarkdown";
import AlertService from "../../../Services/AlertService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import { quotedUntrustedLine } from "./UntrustedText";

/*
 * AI SRE - THE SERIES ONE INVESTIGATION COVERS (#12573).
 *
 * An alert storm spread over a monitor's series (a metric monitor's criteria
 * firing for 50 hosts) or over an alert episode is one investigation
 * (InvestigationCoverage): the alerts of the other series join the run of
 * the first. This is how that run and its report name them:
 *
 *   - its prompt lists every alert of another series it covers when it
 *     starts, and asks the report to say which findings hold for which
 *     series (buildOpening); an alert that joins while it works is named
 *     to the model before its next step (buildNote);
 *   - the report posted on each covered alert opens with a line of
 *     OneUptime's own that names that alert's series (buildReportLead) -
 *     and says so when the alert joined too late for the report to look at
 *     it.
 *
 * A series is named by its labels as people read them ("Host: web-7",
 * SeriesLabelDisplay). Telemetry chose those labels, so in the prompt each
 * one is quoted, on one line and held to a length (UntrustedText).
 */

// The most alerts one prompt section names; the rest are named in the next.
export const MAX_COVERED_ALERTS_NAMED_AT_ONCE: number = 50;

// The longest a series or a monitor's name is in the prompt.
const MAX_PROMPT_NAME_LENGTH: number = 200;

// An alert an investigation covers, as its prompt and its report name it.
export interface CoveredAlert {
  alertId: ObjectID;
  // As the Dashboard numbers alerts (ALT-42, #42).
  alertNumber?: string | undefined;
  monitorId?: ObjectID | undefined;
  monitorName?: string | undefined;
  // The criteria that opened it (Alert.createdCriteriaId).
  criteriaId?: string | undefined;
  // The series it is about (Alert.seriesFingerprint).
  seriesFingerprint?: string | undefined;
  // Its series as people read it ("Host: web-7"); "" when it has none.
  seriesText: string;
  isPrivate: boolean;
}

// What the prompt of a run that covers other series starts with.
export interface CoveredSeriesOpening {
  // Added to the run's starting context: the series it covers.
  contextSection: string;
  // Added to the run's instructions: what to do with them.
  instructions: string;
  // The alerts it names.
  alertIds: Array<ObjectID>;
}

// An alert's number, as the Dashboard numbers alerts (ALT-42, #42).
export function getAlertNumber(alert: Alert): string | undefined {
  if (alert.alertNumberWithPrefix) {
    return alert.alertNumberWithPrefix;
  }

  return alert.alertNumber !== undefined && alert.alertNumber !== null
    ? `#${alert.alertNumber}`
    : undefined;
}

// Two optional values of a signal are the same when both are unset, or equal.
export function isSameSignalValue(
  first: string | null | undefined,
  second: string | null | undefined,
): boolean {
  return (first || null) === (second || null);
}

export default class InvestigationCoveredSeries {
  public static fromAlert(alert: Alert): CoveredAlert | null {
    if (!alert.id) {
      return null;
    }

    return {
      alertId: alert.id,
      alertNumber: getAlertNumber(alert),
      monitorId: alert.monitorId || undefined,
      monitorName: alert.monitor?.name || undefined,
      criteriaId: alert.createdCriteriaId || undefined,
      seriesFingerprint: alert.seriesFingerprint || undefined,
      seriesText: SeriesLabelDisplay.buildInlineSummary(
        (alert.seriesLabels as JSONObject | undefined) || undefined,
      ),
      isPrivate: alert.isPrivate === true,
    };
  }

  // The alerts, by id, as their prompt and report name them.
  public static async readAlerts(data: {
    projectId: ObjectID;
    alertIds: Array<ObjectID>;
  }): Promise<Map<string, CoveredAlert>> {
    const coveredAlerts: Map<string, CoveredAlert> = new Map<
      string,
      CoveredAlert
    >();

    if (data.alertIds.length === 0) {
      return coveredAlerts;
    }

    const alerts: Array<Alert> = await AlertService.findBy({
      query: {
        projectId: data.projectId,
        _id: QueryHelper.any(data.alertIds),
      },
      select: {
        _id: true,
        isPrivate: true,
        alertNumber: true,
        alertNumberWithPrefix: true,
        monitorId: true,
        monitor: { name: true },
        createdCriteriaId: true,
        seriesFingerprint: true,
        seriesLabels: true,
      },
      limit: data.alertIds.length,
      skip: 0,
      props: { isRoot: true },
    });

    for (const alert of alerts) {
      const coveredAlert: CoveredAlert | null = this.fromAlert(alert);

      if (coveredAlert) {
        coveredAlerts.set(coveredAlert.alertId.toString(), coveredAlert);
      }
    }

    return coveredAlerts;
  }

  /*
   * Whether two alerts are one signal - the same monitor, criteria and
   * series (#12350) - so a report about one is about the other.
   */
  public static isSameSignal(
    first: CoveredAlert,
    second: CoveredAlert,
  ): boolean {
    return (
      (first.monitorId?.toString() || null) ===
        (second.monitorId?.toString() || null) &&
      isSameSignalValue(first.criteriaId, second.criteriaId) &&
      isSameSignalValue(first.seriesFingerprint, second.seriesFingerprint)
    );
  }

  // One line of the prompt for a covered alert.
  public static buildPromptLine(data: {
    ownAlert: CoveredAlert;
    coveredAlert: CoveredAlert;
  }): string {
    const { ownAlert, coveredAlert } = data;
    const parts: Array<string> = [
      coveredAlert.alertNumber ? `Alert ${coveredAlert.alertNumber}` : "Alert",
    ];

    // An alert of the episode from another monitor names its monitor.
    if (
      coveredAlert.monitorName &&
      coveredAlert.monitorId?.toString() !== ownAlert.monitorId?.toString()
    ) {
      parts.push(
        `of monitor ${quotedUntrustedLine(coveredAlert.monitorName, MAX_PROMPT_NAME_LENGTH)}`,
      );
    }

    return `- ${parts.join(" ")}: ${
      coveredAlert.seriesText
        ? `series ${quotedUntrustedLine(coveredAlert.seriesText, MAX_PROMPT_NAME_LENGTH)}`
        : "no series labels"
    }`;
  }

  // The lines for at most MAX_COVERED_ALERTS_NAMED_AT_ONCE alerts.
  private static buildPromptLines(data: {
    ownAlert: CoveredAlert;
    coveredAlerts: Array<CoveredAlert>;
  }): Array<string> {
    return data.coveredAlerts
      .slice(0, MAX_COVERED_ALERTS_NAMED_AT_ONCE)
      .map((coveredAlert: CoveredAlert): string => {
        return this.buildPromptLine({ ownAlert: data.ownAlert, coveredAlert });
      });
  }

  // What to do with several series: said once, in the opening or the first note.
  public static buildInstructions(): string {
    return `## Several series
This investigation covers more than one series: its alert's own, and the alerts of other series (or other monitors of the same alert episode) that joined it instead of starting investigations of their own. Its report is posted on each of them too. Check whether what you find holds for each series, and say in the report which findings hold for which series, naming each series by its labels, so the report each alert gets is about that alert. More alerts may join while you work; you will be told which.`;
  }

  /*
   * The opening of a run that covers alerts of other series when it starts:
   * at most MAX_COVERED_ALERTS_NAMED_AT_ONCE of them, which it names (the
   * rest are named before its first step). Null when it covers none.
   */
  public static buildOpening(data: {
    ownAlert: CoveredAlert;
    coveredAlerts: Array<CoveredAlert>;
  }): CoveredSeriesOpening | null {
    const named: Array<CoveredAlert> = data.coveredAlerts.slice(
      0,
      MAX_COVERED_ALERTS_NAMED_AT_ONCE,
    );

    if (named.length === 0) {
      return null;
    }

    const lines: Array<string> = [
      "",
      "",
      "# Other series this investigation covers",
      data.ownAlert.seriesText
        ? `This alert's own series is ${quotedUntrustedLine(data.ownAlert.seriesText, MAX_PROMPT_NAME_LENGTH)}. These alerts joined this investigation before it started:`
        : "These alerts joined this investigation before it started:",
      ...this.buildPromptLines({
        ownAlert: data.ownAlert,
        coveredAlerts: named,
      }),
    ];

    return {
      contextSection: lines.join("\n"),
      instructions: this.buildInstructions(),
      alertIds: named.map((coveredAlert: CoveredAlert): ObjectID => {
        return coveredAlert.alertId;
      }),
    };
  }

  /*
   * What the model is told before its next step when alerts of other series
   * joined while it worked: at most MAX_COVERED_ALERTS_NAMED_AT_ONCE of them
   * (the rest before the step after). With what to do with them when the
   * run started with no other series.
   */
  public static buildNote(data: {
    ownAlert: CoveredAlert;
    coveredAlerts: Array<CoveredAlert>;
    withInstructions: boolean;
  }): string {
    const lines: Array<string> = [
      "More alerts joined this investigation while you worked, instead of starting investigations of their own. Its report is posted on each of them too:",
      ...this.buildPromptLines(data),
    ];

    if (data.withInstructions) {
      lines.push("", this.buildInstructions());
    } else {
      lines.push(
        "Check whether what you found holds for these series as well, and say in the report which findings hold for which series.",
      );
    }

    return lines.join("\n");
  }

  /*
   * The first line of the report a covered alert gets: what the report is
   * about, for that alert. Null for an alert of the run's own signal with no
   * series to name - the report is about it, as before #12573.
   */
  public static buildReportLead(data: {
    ownAlert: CoveredAlert;
    coveredAlert: CoveredAlert;
    // Its series was named to the model before it wrote the report.
    isBriefed: boolean;
  }): MarkdownText | null {
    const { ownAlert, coveredAlert } = data;
    const investigation: MarkdownText = ownAlert.alertNumber
      ? mdText`the investigation of alert ${ownAlert.alertNumber}`
      : mdText`the investigation of another alert`;

    if (this.isSameSignal(ownAlert, coveredAlert)) {
      return coveredAlert.seriesText
        ? mdText`**Covered** by ${investigation}, which is about this alert's series too: ${FeedMarkdown.code(coveredAlert.seriesText)}.`
        : null;
    }

    const subject: MarkdownText = coveredAlert.seriesText
      ? mdText`this alert's series ${FeedMarkdown.code(coveredAlert.seriesText)}`
      : coveredAlert.monitorName &&
          coveredAlert.monitorId?.toString() !== ownAlert.monitorId?.toString()
        ? mdText`this alert of the monitor ${coveredAlert.monitorName}`
        : mdText`this alert`;

    if (!data.isBriefed) {
      return mdText`**Covered** by ${investigation}, which was writing its report when ${subject} joined it: the findings below are about the other series it covers. To look into this alert on its own, ask OneUptime AI.`;
    }

    return mdText`**Covered** by ${investigation}, which looked at ${subject} along with the other series it covers. The report below says which findings hold for which series.`;
  }
}
