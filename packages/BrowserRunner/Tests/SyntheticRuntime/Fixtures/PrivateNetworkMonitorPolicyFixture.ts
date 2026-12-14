/*
 * Standalone test copy of PrivateNetworkMonitorPolicy's decision table for
 * SyntheticRuntime egress tests.
 */

export const PRIVATE_NETWORK_MONITORS_ENV_VAR: string =
  "PROBE_ALLOW_PRIVATE_NETWORK_MONITORS";

export const PRIVATE_NETWORK_MONITORS_HELM_VALUE: string =
  "probes.<name>.allowPrivateNetworkMonitors";

export enum PrivateNetworkMonitorPolicyReason {
  NotRequested = "NotRequested",
  Allowed = "Allowed",
  UnrecognizedValue = "UnrecognizedValue",
  RefusedOnHostedGlobalProbe = "RefusedOnHostedGlobalProbe",
}

export interface PrivateNetworkMonitorPolicyInput {
  configuredValue: string | undefined;
  isAutoRegisteredGlobalProbe: boolean;
  isBillingEnabled: boolean;
}

export interface ResolvedPrivateNetworkMonitorPolicy {
  allowed: boolean;
  reason: PrivateNetworkMonitorPolicyReason;
  configuredValue: string | null;
  isAutoRegisteredGlobalProbe: boolean;
  isBillingEnabled: boolean;
  refusalHint: string;
}

export default class PrivateNetworkMonitorPolicy {
  public static resolve(
    input: PrivateNetworkMonitorPolicyInput,
  ): ResolvedPrivateNetworkMonitorPolicy {
    const configuredValue: string | null =
      input.configuredValue === undefined ? null : input.configuredValue;

    const base: Omit<
      ResolvedPrivateNetworkMonitorPolicy,
      "allowed" | "reason"
    > = {
      configuredValue: configuredValue,
      isAutoRegisteredGlobalProbe: input.isAutoRegisteredGlobalProbe,
      isBillingEnabled: input.isBillingEnabled,
      refusalHint: this.getRefusalHint(input),
    };

    if (
      configuredValue === null ||
      configuredValue === "" ||
      configuredValue === "false"
    ) {
      return {
        ...base,
        allowed: false,
        reason: PrivateNetworkMonitorPolicyReason.NotRequested,
      };
    }

    if (configuredValue !== "true") {
      return {
        ...base,
        allowed: false,
        reason: PrivateNetworkMonitorPolicyReason.UnrecognizedValue,
      };
    }

    if (input.isAutoRegisteredGlobalProbe && input.isBillingEnabled) {
      return {
        ...base,
        allowed: false,
        reason: PrivateNetworkMonitorPolicyReason.RefusedOnHostedGlobalProbe,
      };
    }

    return {
      ...base,
      allowed: true,
      reason: PrivateNetworkMonitorPolicyReason.Allowed,
    };
  }

  public static getRefusalHint(
    input: Omit<PrivateNetworkMonitorPolicyInput, "configuredValue">,
  ): string {
    if (input.isAutoRegisteredGlobalProbe && input.isBillingEnabled) {
      return " Global probes cannot monitor private network addresses. Deploy and select a private probe for this target.";
    }

    if (input.isAutoRegisteredGlobalProbe) {
      return ` Set ${PRIVATE_NETWORK_MONITORS_ENV_VAR}=true on the probe running this monitor to allow it (${PRIVATE_NETWORK_MONITORS_HELM_VALUE} in the Helm chart). This is a global probe, so that allows it for every project on this instance; otherwise, select a private probe deployed on that network.`;
    }

    return ` Set ${PRIVATE_NETWORK_MONITORS_ENV_VAR}=true on the probe running this monitor to allow it.`;
  }
}
