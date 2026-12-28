enum HostCollectionErrorCode {
  AuthenticationFailed = "AuthenticationFailed",
  PermissionDenied = "PermissionDenied",
  HostKeyUntrusted = "HostKeyUntrusted",
  HostKeyChanged = "HostKeyChanged",
  CertificateUntrusted = "CertificateUntrusted",
  CertificateChanged = "CertificateChanged",
  Unreachable = "Unreachable",
  Timeout = "Timeout",
  UnsupportedOs = "UnsupportedOs",
  ProtocolError = "ProtocolError",
  PayloadTooLarge = "PayloadTooLarge",
  Unknown = "Unknown",
}

const VALID_CODES: ReadonlySet<string> = new Set<string>(
  Object.values(HostCollectionErrorCode),
);

export class HostCollectionErrorUtil {
  public static isValid(value: unknown): value is HostCollectionErrorCode {
    return typeof value === "string" && VALID_CODES.has(value);
  }

  public static normalize(value: unknown): HostCollectionErrorCode {
    if (HostCollectionErrorUtil.isValid(value)) {
      return value;
    }

    return HostCollectionErrorCode.Unknown;
  }

  public static isAuthError(
    code: HostCollectionErrorCode | null | undefined,
  ): boolean {
    return code === HostCollectionErrorCode.AuthenticationFailed;
  }

  public static isIdentityError(
    code: HostCollectionErrorCode | null | undefined,
  ): boolean {
    return (
      code === HostCollectionErrorCode.HostKeyUntrusted ||
      code === HostCollectionErrorCode.HostKeyChanged ||
      code === HostCollectionErrorCode.CertificateUntrusted ||
      code === HostCollectionErrorCode.CertificateChanged
    );
  }

  /*
   * Errors that halt scheduled collection immediately so OneUptime never
   * hammers a host with bad credentials (preventing AD lockouts / fail2ban)
   * or sends secrets to an untrusted or rotated SSH host key / TLS certificate.
   */
  public static haltsScheduling(
    code: HostCollectionErrorCode | null | undefined,
  ): boolean {
    return (
      HostCollectionErrorUtil.isAuthError(code) ||
      HostCollectionErrorUtil.isIdentityError(code)
    );
  }
}

export default HostCollectionErrorCode;
