import { AppVersion } from "Common/Server/EnvironmentConfig";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import ProbeCapability from "Common/Types/Probe/ProbeCapability";
import ProbeImage from "Common/Types/Probe/ProbeImage";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import {
  ProbeFailureCause,
  writeProbeFailureCause,
} from "Common/Utils/Monitor/ProbeFailureCauses";
import ProbeStepGate, {
  ItemForProbe,
  ItemForProbeKind,
  ProbeStepNeed,
} from "./ProbeStepGate";

export { ItemForProbeKind };
export type { ItemForProbe };

/*
 * A STEP THAT NEEDS A ONE-TIME CODE GOES ONLY TO A PROBE THAT MAKES ONE
 * (OneUptime issue #9759).
 *
 * The server never fills a one-time code (TOTP) secret into a monitor: it
 * hands the probe the code's parameters beside the step
 * (MonitorStep.totpSecrets, MonitorUtil.attachTotpSecrets), and the probe
 * makes the code when the check uses it. A probe older than
 * FIRST_PROBE_VERSION_WITH_TOTP_CODES drops those parameters and sends
 * {{monitorSecrets.NAME}} as written, so the site refuses the sign-in, and
 * the check failed with a login error that said nothing of why.
 *
 * None from before FIRST_PROBE_VERSION_WITH_TOTP_CODES (17.1.0) declares
 * ProbeCapability.TotpCodes, so such a probe is not handed a step that
 * carries code parameters: its result is written for it, a failed check
 * whose error says the probe is too old to make one-time codes and to
 * update it to the release this OneUptime runs
 * (ProbeFailureCause.ProbeTooOldForOneTimeCodesNamingServerRelease, #13061).
 * How a step is kept and its result written is ProbeStepGate's, shared
 * with the request bodies only a newer probe sends (RequestBodyProbeGate,
 * #10737).
 */

/*
 * The error a step kept from a probe too old to make one-time codes says on
 * a OneUptime that runs `serverVersion`: to update the probe to that
 * release, which every way to start or update a probe starts (#12960) and
 * which makes them. A OneUptime that runs no release, a development build,
 * says the latest release (ProbeImage.isRelease).
 */
export function getOneTimeCodeStepNotRunMessage(
  serverVersion: unknown,
): string {
  if (!ProbeImage.isRelease(serverVersion)) {
    return writeProbeFailureCause(ProbeFailureCause.ProbeTooOldForOneTimeCodes);
  }

  return writeProbeFailureCause(
    ProbeFailureCause.ProbeTooOldForOneTimeCodesNamingServerRelease,
    { version: ProbeImage.getTag(serverVersion) },
  );
}

// The error a step kept from a probe too old to make one-time codes says.
export const ONE_TIME_CODE_STEP_NOT_RUN_MESSAGE: string =
  getOneTimeCodeStepNotRunMessage(AppVersion);

/*
 * A step needs a probe that makes one-time codes when the server handed it
 * code parameters while it filled in the item's secrets.
 */
export const ONE_TIME_CODE_NEED: ProbeStepNeed = {
  capability: ProbeCapability.TotpCodes,
  isNeededBy: (data: { step: MonitorStep }): boolean => {
    return Object.keys(data.step?.data?.totpSecrets || {}).length > 0;
  },
  message: ONE_TIME_CODE_STEP_NOT_RUN_MESSAGE,
  cannot: "make one-time codes",
};

export default class TotpProbeGate {
  /*
   * The steps of an item that need a one-time code: those the server
   * handed code parameters to while it filled in the item's secrets.
   */
  public static getStepsNeedingCodes(item: ItemForProbe): Array<MonitorStep> {
    return ProbeStepGate.getStepsNeeding(item, ONE_TIME_CODE_NEED);
  }

  // Whether the probe's request declares that it makes one-time codes.
  public static isDeclaredByRequest(requestBody: unknown): boolean {
    return ProbeStepGate.isDeclaredByRequest(
      requestBody,
      ProbeCapability.TotpCodes,
    );
  }

  /*
   * The items to hand the probe that sent `requestBody`: all of them, when
   * it makes one-time codes or none of them needs a code; otherwise each
   * without its steps that need a code - whose results are written for the
   * probe - and none that has no step left. Applies to global probes as
   * well as custom probes (#13123). Called after the items' secrets are
   * filled in, so the steps carry their code parameters.
   */
  public static async keepStepsFromProbesTooOld<T extends ItemForProbe>(data: {
    items: Array<T>;
    probeId: ObjectID;
    requestBody: unknown;
    kind: ItemForProbeKind;
  }): Promise<Array<T>> {
    return await ProbeStepGate.keepStepsFromProbesTooOld({
      ...data,
      needs: [ONE_TIME_CODE_NEED],
    });
  }

  /*
   * The result of a step kept from a probe too old to make one-time codes,
   * as the probe would report a check that failed (ProbeStepGate).
   */
  public static buildStepNotRun(data: {
    monitorType: MonitorType | undefined;
    step: MonitorStep;
    // The monitor's id, or a monitor test's, as the probe names it.
    monitorId: ObjectID;
    projectId: ObjectID;
    probeId: ObjectID;
    at: Date;
  }): ProbeMonitorResponse {
    return ProbeStepGate.buildStepNotRun({
      ...data,
      message: ONE_TIME_CODE_STEP_NOT_RUN_MESSAGE,
    });
  }
}
