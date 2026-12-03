import { createHash } from "crypto";
import ObjectID from "../../../../Types/ObjectID";
import { AiInvestigationRecordingSamplePercent } from "../../../EnvironmentConfig";

/*
 * WHICH INVESTIGATIONS KEEP A RECORDING (#12381).
 *
 * A completed incident or alert investigation can keep what it saw - the
 * context it started from and every tool result, up to a megabyte of
 * telemetry text (AIRunRecording) - so contributors can replay it after a
 * prompt or model change (npm run ai-eval -- --replay, Docs/ai/evals.md).
 * Nothing in the product reads it: no page, no API, no job. So no run
 * keeps one unless the server's operator asks for a share of them,
 * AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT, 0 to 100. Unset, 0 or not a
 * whole number from 0 to 100, it keeps none (EnvironmentConfig warns about
 * a value it cannot read).
 *
 * A run is in the sample or not by its id: every attempt of a run decides
 * alike, and over many runs the share kept is the percent set.
 */

// A run's id falls in one of this many equal parts: hundredths of a percent.
const SAMPLE_PARTS: number = 10000;

export default class InvestigationRecordingSample {
  // The percent of runs that keep a recording, as the operator set it.
  public static getSamplePercent(): number {
    return AiInvestigationRecordingSamplePercent;
  }

  // Whether the run is among the runs that keep a recording.
  public static isRunRecorded(
    runId: ObjectID,
    samplePercent: number = InvestigationRecordingSample.getSamplePercent(),
  ): boolean {
    if (!Number.isFinite(samplePercent) || samplePercent <= 0) {
      return false;
    }

    if (samplePercent >= 100) {
      return true;
    }

    const part: number =
      createHash("sha256")
        .update(runId.toString().toLowerCase())
        .digest()
        .readUInt32BE(0) % SAMPLE_PARTS;

    return part < (samplePercent / 100) * SAMPLE_PARTS;
  }
}
