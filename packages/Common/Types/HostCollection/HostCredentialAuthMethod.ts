import HostCollectionProtocol from "./HostCollectionProtocol";

enum HostCredentialAuthMethod {
  SshKey = "SshKey",
  SshPassword = "SshPassword",
  WinRmNtlm = "WinRmNtlm",
  WinRmBasic = "WinRmBasic",
  SnmpV2c = "SnmpV2c",
  SnmpV3 = "SnmpV3",
  RedfishBasic = "RedfishBasic",
}

const VALID_AUTH_METHODS: ReadonlySet<string> = new Set<string>(
  Object.values(HostCredentialAuthMethod),
);

const AUTH_METHODS_BY_PROTOCOL: Readonly<
  Record<HostCollectionProtocol, ReadonlyArray<HostCredentialAuthMethod>>
> = {
  [HostCollectionProtocol.SSH]: [
    HostCredentialAuthMethod.SshKey,
    HostCredentialAuthMethod.SshPassword,
  ],
  [HostCollectionProtocol.WinRM]: [
    HostCredentialAuthMethod.WinRmNtlm,
    HostCredentialAuthMethod.WinRmBasic,
  ],
  [HostCollectionProtocol.SNMP]: [
    HostCredentialAuthMethod.SnmpV3,
    HostCredentialAuthMethod.SnmpV2c,
  ],
  [HostCollectionProtocol.Redfish]: [HostCredentialAuthMethod.RedfishBasic],
};

export class HostCredentialAuthMethodUtil {
  public static isValid(value: unknown): value is HostCredentialAuthMethod {
    return typeof value === "string" && VALID_AUTH_METHODS.has(value);
  }

  public static getAllowedForProtocol(
    protocol: HostCollectionProtocol,
  ): ReadonlyArray<HostCredentialAuthMethod> {
    return AUTH_METHODS_BY_PROTOCOL[protocol];
  }

  public static isAllowedForProtocol(
    protocol: HostCollectionProtocol,
    authMethod: HostCredentialAuthMethod,
  ): boolean {
    return AUTH_METHODS_BY_PROTOCOL[protocol].includes(authMethod);
  }

  public static getDefaultForProtocol(
    protocol: HostCollectionProtocol,
  ): HostCredentialAuthMethod {
    return AUTH_METHODS_BY_PROTOCOL[protocol][0]!;
  }
}

export default HostCredentialAuthMethod;
