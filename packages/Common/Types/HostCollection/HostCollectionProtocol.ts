enum HostCollectionProtocol {
  SSH = "SSH",
  WinRM = "WinRM",
  SNMP = "SNMP",
  Redfish = "Redfish",
}

const VALID_PROTOCOLS: ReadonlySet<string> = new Set<string>(
  Object.values(HostCollectionProtocol),
);

export const DEFAULT_SSH_PORT: number = 22;
export const DEFAULT_WINRM_HTTPS_PORT: number = 5986;
export const DEFAULT_WINRM_HTTP_PORT: number = 5985;
export const DEFAULT_SNMP_PORT: number = 161;
export const DEFAULT_REDFISH_PORT: number = 443;

export class HostCollectionProtocolUtil {
  public static isValid(value: unknown): value is HostCollectionProtocol {
    return typeof value === "string" && VALID_PROTOCOLS.has(value);
  }

  public static getDefaultPort(data: {
    protocol: HostCollectionProtocol;
    useTls?: boolean | undefined;
  }): number {
    switch (data.protocol) {
      case HostCollectionProtocol.SSH:
        return DEFAULT_SSH_PORT;
      case HostCollectionProtocol.WinRM:
        return data.useTls === false
          ? DEFAULT_WINRM_HTTP_PORT
          : DEFAULT_WINRM_HTTPS_PORT;
      case HostCollectionProtocol.SNMP:
        return DEFAULT_SNMP_PORT;
      case HostCollectionProtocol.Redfish:
        return DEFAULT_REDFISH_PORT;
    }
  }

  public static getDefaultUseTls(protocol: HostCollectionProtocol): boolean {
    switch (protocol) {
      case HostCollectionProtocol.WinRM:
      case HostCollectionProtocol.Redfish:
        return true;
      case HostCollectionProtocol.SSH:
      case HostCollectionProtocol.SNMP:
        return false;
    }
  }

  public static supportsIdentityPinning(
    protocol: HostCollectionProtocol,
  ): boolean {
    return (
      protocol === HostCollectionProtocol.SSH ||
      protocol === HostCollectionProtocol.WinRM ||
      protocol === HostCollectionProtocol.Redfish
    );
  }

  public static getDisplayName(protocol: HostCollectionProtocol): string {
    switch (protocol) {
      case HostCollectionProtocol.SSH:
        return "Linux / BSD (SSH)";
      case HostCollectionProtocol.WinRM:
        return "Windows (WinRM / WMI)";
      case HostCollectionProtocol.SNMP:
        return "SNMP";
      case HostCollectionProtocol.Redfish:
        return "Bare-Metal BMC (Redfish)";
    }
  }
}

export default HostCollectionProtocol;
