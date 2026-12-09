import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "./InstallationHealth";
import AddressCheckUtil, {
  ADDRESS_CHECK_FIX_BODY_BYTES,
  ADDRESS_CHECK_INGRESS_OWN_NAMES,
  AddressCheckOutcome,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
  AddressCheckStepResult,
} from "./AddressCheck";
import { ProxyFixKind, getProxyFix } from "./ProxyFixes";
import { REALTIME_PATH } from "../Realtime/RealtimeConnectionErrors";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { translationKey } from "../Translator";

/*
 * WHAT THE ADDRESS CHECK FOUND, AS FINDINGS (#12976).
 *
 * Each step that failed (AddressCheck) is a finding of OneUptime Health's
 * catalogue - its title, its guide - in words for what the check saw, with
 * the fix of the proxy its answers named (ProxyFixes), in the standalone
 * quickstart's own words on it (#13059). The server builds
 * them, and everyone says them as built: `npm run doctor` and diagnose.sh
 * print them under the ids they carry, and Admin > Health > Network &
 * domains shows each under its step. OTLP over gRPC that does not get
 * through is said, never as something to fix: only whoever sends it there
 * needs it.
 */

// The words a step says when what it saw is not what its catalogue entry says.
export const ADDRESS_CHECK_FINDING_WORDS: Readonly<{
  hostOfTheIngress: string;
  webSocketAnsweredByProxy: string;
  grpcWithoutHttp2: string;
}> = {
  // The request reached OneUptime as localhost or ingress: the dashboard still opens.
  hostOfTheIngress: translationKey(
    "A proxy in front of OneUptime changes the host name: a request to {{address}} reached OneUptime as {{seen}}. The dashboard still opens, but status pages and dashboards on their own domains cannot be served through this proxy.",
  ),
  // The proxy answered the WebSocket request itself, rather than pass it on without its Upgrade header.
  webSocketAnsweredByProxy: translationKey(
    "A proxy in front of OneUptime does not pass WebSocket connections on: it answered a WebSocket request for {{path}} at {{address}} with HTTP {{status}}. Live updates fall back to long-polling, which is slower and needs each page's requests to reach the same App server.",
  ),
  grpcWithoutHttp2: translationKey(
    "{{address}} does not speak HTTP/2, so OpenTelemetry exporters cannot send OTLP over gRPC there. OTLP over HTTP at /otlp works.",
  ),
};

// The finding each step that failed is.
export const ADDRESS_CHECK_STEP_FINDINGS: Readonly<
  Partial<Record<AddressCheckStep, InstallationHealthFindingId>>
> = {
  [AddressCheckStep.Host]: InstallationHealthFindingId.ProxyRewritesHost,
  [AddressCheckStep.ForwardedProto]:
    InstallationHealthFindingId.ProxyDropsForwardedProto,
  [AddressCheckStep.WebSocket]:
    InstallationHealthFindingId.ProxyBlocksWebSocket,
  [AddressCheckStep.RequestSize]:
    InstallationHealthFindingId.ProxyLimitsRequestSize,
  [AddressCheckStep.Grpc]: InstallationHealthFindingId.ProxyBlocksGrpc,
};

const STEP_FIXES: Readonly<Partial<Record<AddressCheckStep, ProxyFixKind>>> = {
  [AddressCheckStep.Host]: ProxyFixKind.Host,
  [AddressCheckStep.ForwardedProto]: ProxyFixKind.ForwardedProto,
  [AddressCheckStep.WebSocket]: ProxyFixKind.WebSocket,
  [AddressCheckStep.RequestSize]: ProxyFixKind.RequestSize,
  [AddressCheckStep.Grpc]: ProxyFixKind.Grpc,
};

// A size as the finding says it, kept on one line as InstallationHealth's are: "5 MB", "50 MB".
export const describeAddressCheckBytes: (bytes: number | null) => string = (
  bytes: number | null,
): string => {
  const megabytes: number = Math.max(0, bytes || 0) / (1000 * 1000);

  return `${Number(megabytes.toFixed(1))}\u00A0MB`;
};

export default class AddressCheckFindings {
  // Every step that failed, or is worth knowing of, as a finding.
  public static getFindings(
    result: AddressCheckResult | null | undefined,
    installKind?: ServerInstallKind | null | undefined,
  ): Array<InstallationHealthFinding> {
    if (!result) {
      return [];
    }

    return result.steps
      .map((step: AddressCheckStepResult): InstallationHealthFinding | null => {
        return AddressCheckFindings.getStepFinding(result, step, installKind);
      })
      .filter(
        (
          finding: InstallationHealthFinding | null,
        ): finding is InstallationHealthFinding => {
          return finding !== null;
        },
      );
  }

  /*
   * One step's finding: null for a step that passed, was not checked, or
   * has no finding of its own (the name, reaching OneUptime, HSTS: the
   * doctor and the certificate check say those).
   */
  public static getStepFinding(
    result: AddressCheckResult,
    step: AddressCheckStepResult,
    installKind?: ServerInstallKind | null | undefined,
  ): InstallationHealthFinding | null {
    const id: InstallationHealthFindingId | undefined =
      ADDRESS_CHECK_STEP_FINDINGS[step.step];
    const fixKind: ProxyFixKind | undefined = STEP_FIXES[step.step];

    if (
      !id ||
      !fixKind ||
      (step.outcome !== AddressCheckOutcome.Failed &&
        !(
          step.step === AddressCheckStep.Grpc &&
          step.outcome === AddressCheckOutcome.Info
        ))
    ) {
      return null;
    }

    const catalogue: { title: string; words: string; fix: string } =
      INSTALLATION_HEALTH_WORDS[id];
    let level: InstallationHealthLevel = InstallationHealthLevel.Warn;
    let words: string = catalogue.words;
    const values: Record<string, string> = {
      address: result.address,
      path: REALTIME_PATH,
    };

    if (step.step === AddressCheckStep.Host) {
      const seen: string = step.value || "-";
      const isTheIngress: boolean =
        ADDRESS_CHECK_INGRESS_OWN_NAMES.includes(seen);

      values["seen"] = seen;
      level = isTheIngress
        ? InstallationHealthLevel.Warn
        : InstallationHealthLevel.Fix;
      words = isTheIngress
        ? ADDRESS_CHECK_FINDING_WORDS.hostOfTheIngress
        : catalogue.words;
    }

    if (
      step.step === AddressCheckStep.WebSocket &&
      step.reason !== AddressCheckReason.UpgradeDropped
    ) {
      words = ADDRESS_CHECK_FINDING_WORDS.webSocketAnsweredByProxy;
      values["status"] = String(step.status || "");
    }

    if (step.step === AddressCheckStep.RequestSize) {
      values["size"] = describeAddressCheckBytes(step.bytes);
      values["answer"] =
        step.status !== null ? `HTTP ${step.status}` : step.error || "-";
      level =
        (step.bytes || 0) <= ADDRESS_CHECK_FIX_BODY_BYTES
          ? InstallationHealthLevel.Fix
          : InstallationHealthLevel.Warn;
    }

    if (step.step === AddressCheckStep.Grpc) {
      level = InstallationHealthLevel.Info;
      values["status"] = String(step.status || "");
      words =
        step.reason === AddressCheckReason.NoHttp2
          ? ADDRESS_CHECK_FINDING_WORDS.grpcWithoutHttp2
          : catalogue.words;
    }

    return InstallationHealthUtil.finding({
      id: id,
      level: level,
      title: catalogue.title,
      words: words,
      fix: getProxyFix(fixKind, result.proxy, installKind),
      values: values,
      guidePath: InstallationHealthUtil.getGuide(id, installKind),
    });
  }

  // The finding of a step the check made, by its step: for a page that shows each.
  public static getFindingOf(
    result: AddressCheckResult | null | undefined,
    step: AddressCheckStep,
    installKind?: ServerInstallKind | null | undefined,
  ): InstallationHealthFinding | null {
    const made: AddressCheckStepResult | null = AddressCheckUtil.getStep(
      result,
      step,
    );

    return result && made
      ? AddressCheckFindings.getStepFinding(result, made, installKind)
      : null;
  }
}
