import HostCollectionProtocol from "../../../Types/HostCollection/HostCollectionProtocol";
import HostCredentialAuthMethod from "../../../Types/HostCollection/HostCredentialAuthMethod";
import SnmpAuthProtocol from "../../../Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol from "../../../Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import SnmpSecurityLevel from "../../../Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import HostCollectionSettings from "../../../Utils/HostCollection/HostCollectionSettings";
import { describe, expect, test } from "@jest/globals";

describe("HostCollectionSettings", () => {
  test("validates collection interval bounds", () => {
    expect(HostCollectionSettings.getIntervalRefusal(1)).toBeNull();
    expect(HostCollectionSettings.getIntervalRefusal(60)).toBeNull();
    expect(HostCollectionSettings.getIntervalRefusal(0)).not.toBeNull();
    expect(HostCollectionSettings.getIntervalRefusal(61)).not.toBeNull();
    expect(HostCollectionSettings.getIntervalRefusal(1.5)).not.toBeNull();
  });

  test("refuses shared global probes on OneUptime Cloud but allows them on self-hosted", () => {
    expect(
      HostCollectionSettings.getProbeRefusal({
        probe: { isGlobalProbe: true, projectId: null },
        projectId: "proj-1",
        isBillingEnabled: true,
      }),
    ).toContain("custom probe");

    expect(
      HostCollectionSettings.getProbeRefusal({
        probe: { isGlobalProbe: true, projectId: null },
        projectId: "proj-1",
        isBillingEnabled: false,
      }),
    ).toBeNull();

    expect(
      HostCollectionSettings.getProbeRefusal({
        probe: { isGlobalProbe: false, projectId: "proj-1" },
        projectId: "proj-1",
        isBillingEnabled: true,
      }),
    ).toBeNull();

    expect(
      HostCollectionSettings.getProbeRefusal({
        probe: { isGlobalProbe: false, projectId: "proj-2" },
        projectId: "proj-1",
        isBillingEnabled: true,
      }),
    ).toContain("another project");
  });

  test("validates credential profiles per protocol and auth method", () => {
    expect(
      HostCollectionSettings.validateCredentialProfile({
        protocol: HostCollectionProtocol.SSH,
        authMethod: HostCredentialAuthMethod.SshKey,
        username: "oneuptime",
        hasPassword: false,
        hasSshPrivateKey: true,
        hasSnmpCommunity: false,
        hasSnmpV3AuthKey: false,
        hasSnmpV3PrivKey: false,
      }),
    ).toBeNull();

    expect(
      HostCollectionSettings.validateCredentialProfile({
        protocol: HostCollectionProtocol.SSH,
        authMethod: HostCredentialAuthMethod.WinRmNtlm,
        username: "oneuptime",
        hasPassword: true,
        hasSshPrivateKey: false,
        hasSnmpCommunity: false,
        hasSnmpV3AuthKey: false,
        hasSnmpV3PrivKey: false,
      }),
    ).toContain("not supported");

    expect(
      HostCollectionSettings.validateCredentialProfile({
        protocol: HostCollectionProtocol.WinRM,
        authMethod: HostCredentialAuthMethod.WinRmNtlm,
        username: "svc_oneuptime",
        winRmDomain: "CORP",
        hasPassword: false,
        hasSshPrivateKey: false,
        hasSnmpCommunity: false,
        hasSnmpV3AuthKey: false,
        hasSnmpV3PrivKey: false,
      }),
    ).toContain("Password is required");

    expect(
      HostCollectionSettings.validateCredentialProfile({
        protocol: HostCollectionProtocol.SNMP,
        authMethod: HostCredentialAuthMethod.SnmpV3,
        username: "snmpuser",
        hasPassword: false,
        hasSshPrivateKey: false,
        hasSnmpCommunity: false,
        snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
        snmpV3AuthProtocol: SnmpAuthProtocol.SHA256,
        hasSnmpV3AuthKey: true,
        snmpV3PrivProtocol: SnmpPrivProtocol.AES,
        hasSnmpV3PrivKey: false,
      }),
    ).toContain("privacy key");

    expect(
      HostCollectionSettings.validateCredentialProfile({
        protocol: HostCollectionProtocol.Redfish,
        authMethod: HostCredentialAuthMethod.RedfishBasic,
        username: "readonly",
        hasPassword: true,
        hasSshPrivateKey: false,
        hasSnmpCommunity: false,
        hasSnmpV3AuthKey: false,
        hasSnmpV3PrivKey: false,
      }),
    ).toBeNull();
  });

  test("normalizes collection options and bounds maxProcesses", () => {
    expect(
      HostCollectionSettings.normalizeOptions({
        collectProcesses: true,
        maxProcesses: 999,
        collectServices: false,
        excludeMountpoints: [" /boot ", "", "/snap"],
      }),
    ).toEqual({
      collectProcesses: true,
      maxProcesses: 100,
      collectServices: false,
      excludeMountpoints: ["/boot", "/snap"],
    });
  });
});
