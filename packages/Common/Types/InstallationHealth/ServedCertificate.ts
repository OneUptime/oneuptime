/*
 * THE CERTIFICATE PEOPLE GET AT HOST (#12970).
 *
 * What a browser that opens https://HOST is served, read from the server
 * itself (Server/Utils/InstanceHealth/ServedCertificate): whatever ends TLS
 * - OneUptime's own ingress, the operator's proxy, a load balancer or an
 * Ingress with cert-manager. Admin Health's TLS finding, the email to the
 * master admins and the setup checklist's HTTPS step go by it. React-free
 * and server-safe.
 */

export enum ServedCertificateState {
  /*
   * The ingress's temporary self-signed certificate (O=OneUptime,
   * OU=Ingress): Let's Encrypt has not issued HOST's yet.
   */
  Placeholder = "placeholder",
  // A certificate browsers do not trust: self-signed, an unknown CA, a broken chain.
  Untrusted = "untrusted",
  // Trusted, but for another name.
  WrongName = "wrong-name",
  // Fine today, but it expires within SERVED_CERTIFICATE_WARNING_DAYS.
  ExpiringSoon = "expiring-soon",
  Expired = "expired",
  Ok = "ok",
  /*
   * The server could not open HOST from inside its own network - hairpin
   * NAT, split DNS, a firewall: nothing is known about the certificate,
   * which is never a failure.
   */
  Unreachable = "unreachable",
}

// How long before the certificate people get expires Admin Health says so.
export const SERVED_CERTIFICATE_WARNING_DAYS: number = 14;

export interface ServedCertificateFact {
  state: ServedCertificateState;
  // What was opened: HOST's name, and its port when it is not 443.
  address: string;
  // Who issued it, as its issuer names itself: "Let's Encrypt", "Acme CA".
  issuer?: string | undefined;
  // When it expires, as an ISO date.
  expiresAt?: string | undefined;
  daysUntilExpiry?: number | undefined;
  /*
   * Why it is not trusted (Node's reason, such as
   * DEPTH_ZERO_SELF_SIGNED_CERT), or why it could not be opened.
   */
  reason?: string | undefined;
  // When it was read, as an ISO date.
  checkedAt: string;
  /*
   * The ingress serves your own certificate for HOST (SSL_CERTIFICATE_FILE,
   * #12971): it is renewed where its files or Secret are, and the ingress's
   * temporary one means it cannot be served.
   */
  isOwnCertificate?: boolean | undefined;
}

// The states that mean browsers refuse it, or are about to.
export const SERVED_CERTIFICATE_FAILING_STATES: ReadonlyArray<ServedCertificateState> =
  [
    ServedCertificateState.Placeholder,
    ServedCertificateState.Untrusted,
    ServedCertificateState.WrongName,
    ServedCertificateState.Expired,
  ];
