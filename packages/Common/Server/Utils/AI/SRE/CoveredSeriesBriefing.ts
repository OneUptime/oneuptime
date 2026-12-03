import ObjectID from "../../../../Types/ObjectID";
import InvestigationCoverage, { RunCoverage } from "./InvestigationCoverage";
import InvestigationCoveredSeries, {
  CoveredAlert,
  CoveredSeriesOpening,
  MAX_COVERED_ALERTS_NAMED_AT_ONCE,
} from "./InvestigationCoveredSeries";
import logger from "../../Logger";

/*
 * What one attempt of an alert investigation has told its model about the
 * alerts of other series it covers (#12573): those it covered when it
 * started, in its prompt (readOpening), and those that joined while it
 * worked, before its next step (readNote). The report each covered alert
 * gets says whether its series was named before the report was written
 * (getBriefedAlertIds).
 *
 * An alert of the run's own signal is never named: the report is about its
 * series already (#12350). Nor is an alert made private since it joined:
 * its readers are not the run's, and it gets no report. Never throws: what
 * it cannot read now, it reads again before the next step.
 */
export default class CoveredSeriesBriefing {
  private readonly projectId: ObjectID;
  private readonly runId: ObjectID;
  // The run's own alert, read with the first alert it covers.
  private ownAlert: CoveredAlert | null = null;
  // The alerts of other series named to the model.
  private readonly briefedAlertIds: Set<string> = new Set<string>();
  // The covered alerts never to name: of the run's own signal, private, gone.
  private readonly unnamedAlertIds: Set<string> = new Set<string>();
  // Whether the model was told what to do with several series.
  private hasGivenInstructions: boolean = false;

  public constructor(data: { projectId: ObjectID; runId: ObjectID }) {
    this.projectId = data.projectId;
    this.runId = data.runId;
  }

  /*
   * The opening of the run's prompt: the alerts of other series it covers
   * as it starts. Null when it covers none (its prompt is then the one it
   * always was), or when they cannot be read.
   */
  public async readOpening(): Promise<CoveredSeriesOpening | null> {
    try {
      const coveredAlerts: Array<CoveredAlert> =
        await this.readAlertsNotNamed();

      if (!this.ownAlert || coveredAlerts.length === 0) {
        return null;
      }

      const opening: CoveredSeriesOpening | null =
        InvestigationCoveredSeries.buildOpening({
          ownAlert: this.ownAlert,
          coveredAlerts,
        });

      if (opening) {
        for (const alertId of opening.alertIds) {
          this.briefedAlertIds.add(alertId.toString());
        }

        this.hasGivenInstructions = true;
      }

      return opening;
    } catch (error) {
      logger.error(
        `AI: could not read the alerts of other series run ${this.runId.toString()} covers; it starts without naming them: ${error}`,
      );
      return null;
    }
  }

  /*
   * What to tell the model before its next step: the alerts of other series
   * that joined since it was last told. Null when none did.
   */
  public async readNote(): Promise<string | null> {
    try {
      const coveredAlerts: Array<CoveredAlert> = (
        await this.readAlertsNotNamed()
      ).slice(0, MAX_COVERED_ALERTS_NAMED_AT_ONCE);

      if (!this.ownAlert || coveredAlerts.length === 0) {
        return null;
      }

      const note: string = InvestigationCoveredSeries.buildNote({
        ownAlert: this.ownAlert,
        coveredAlerts,
        withInstructions: !this.hasGivenInstructions,
      });

      for (const coveredAlert of coveredAlerts) {
        this.briefedAlertIds.add(coveredAlert.alertId.toString());
      }

      this.hasGivenInstructions = true;

      return note;
    } catch (error) {
      logger.error(
        `AI: could not read the alerts that joined run ${this.runId.toString()}; they are named before its next step: ${error}`,
      );
      return null;
    }
  }

  // The covered alerts of other series named to the model so far.
  public getBriefedAlertIds(): ReadonlySet<string> {
    return this.briefedAlertIds;
  }

  // The covered alerts of other series not named yet, in the order they joined.
  private async readAlertsNotNamed(): Promise<Array<CoveredAlert>> {
    const coverage: RunCoverage = await InvestigationCoverage.getCoverage({
      projectId: this.projectId,
      runId: this.runId,
    });

    if (!coverage.coveringAlertId) {
      return [];
    }

    const alertIdsNotNamed: Array<ObjectID> = coverage.coveredAlertIds.filter(
      (alertId: ObjectID): boolean => {
        return (
          !this.briefedAlertIds.has(alertId.toString()) &&
          !this.unnamedAlertIds.has(alertId.toString())
        );
      },
    );

    if (alertIdsNotNamed.length === 0) {
      return [];
    }

    const alerts: Map<string, CoveredAlert> =
      await InvestigationCoveredSeries.readAlerts({
        projectId: this.projectId,
        alertIds: this.ownAlert
          ? alertIdsNotNamed
          : [coverage.coveringAlertId, ...alertIdsNotNamed],
      });

    if (!this.ownAlert) {
      this.ownAlert = alerts.get(coverage.coveringAlertId.toString()) || null;

      if (!this.ownAlert) {
        return [];
      }
    }

    const coveredAlerts: Array<CoveredAlert> = [];

    for (const alertId of alertIdsNotNamed) {
      const coveredAlert: CoveredAlert | undefined = alerts.get(
        alertId.toString(),
      );

      if (
        !coveredAlert ||
        coveredAlert.isPrivate ||
        InvestigationCoveredSeries.isSameSignal(this.ownAlert, coveredAlert)
      ) {
        this.unnamedAlertIds.add(alertId.toString());
        continue;
      }

      coveredAlerts.push(coveredAlert);
    }

    return coveredAlerts;
  }
}
