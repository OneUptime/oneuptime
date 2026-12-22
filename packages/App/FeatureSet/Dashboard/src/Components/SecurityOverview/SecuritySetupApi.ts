import { postSecurityRoute } from "../SecurityCase/SecurityCaseApi";
import {
  SecuritySetupStatus,
  SecuritySetupTestResult,
  TurnOnRecommendedResult,
  parseSecuritySetupStatus,
  parseSetupTestResult,
  parseTurnOnRecommendedResult,
} from "./SecuritySetupModel";

/*
 * How Security is set up, as the Security Overview asks the server: the
 * pipeline and Get started, the one click, and the simulated attack. A
 * refusal is SecurityCaseApi's SecurityApiError, as on any other route of
 * Security's.
 *
 * Its own module, beside the setup model it reads the answers with, and not
 * in SecurityCaseApi: the model looks the recommended rules up in the
 * detection rule library, and every page that reads a case, a record's
 * findings or its events imports SecurityCaseApi - a host's, a cluster's, a
 * service's Security Events tab and its Security card among them. Held
 * there, these calls brought the model and the library with every page of
 * those records before it could draw, though only the Overview makes them
 * (#12636).
 */
export default class SecuritySetupApi {
  // How Security is set up: the Overview's pipeline and Get started.
  public static async getSetupStatus(): Promise<SecuritySetupStatus> {
    return parseSecuritySetupStatus(
      await postSecurityRoute("/security-case/setup/status", {}),
    );
  }

  /*
   * The one click: your logs as a source, the recommended rules and the
   * Enrich New Cases playbook - or only the parts asked for.
   */
  public static async turnOnRecommended(
    options: { logs?: boolean; detections?: boolean; playbook?: boolean } = {},
  ): Promise<TurnOnRecommendedResult> {
    return parseTurnOnRecommendedResult(
      await postSecurityRoute("/security-case/setup/turn-on-recommended", {
        logs: options.logs !== false,
        detections: options.detections !== false,
        playbook: options.playbook !== false,
      }),
    );
  }

  // A harmless simulated attack through the real pipeline.
  public static async runSetupTest(): Promise<SecuritySetupTestResult> {
    return parseSetupTestResult(
      await postSecurityRoute("/security-case/setup/test", {}),
    );
  }
}
