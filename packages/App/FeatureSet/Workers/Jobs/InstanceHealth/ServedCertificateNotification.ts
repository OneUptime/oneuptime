import { InstanceHealthCheckResult } from "./InstanceHealthNotification";
import {
  ServedCertificateFact,
  ServedCertificateState,
} from "Common/Types/InstallationHealth/ServedCertificate";

/*
 * THE CERTIFICATE PEOPLE GET AT HOST, AS AN INSTANCE HEALTH NOTIFICATION
 * (#12970).
 *
 * One InstanceHealthLog stream, moved by the shared state machine
 * (InstanceHealthNotification): one email to the master admins when
 * browsers refuse the certificate people get at https://HOST, or it
 * expires within two weeks; nothing more while it stays so; a Resolved row
 * once it is fine. A check that could not open HOST (hairpin NAT, split
 * DNS) holds where it is: nothing is known, so nothing is said. Nor is
 * the ingress's temporary certificate while OneUptime is still ordering
 * HOST's first one: only once an order has failed, or when nothing orders
 * one (PROVISION_SSL off).
 *
 * Nothing here schedules anything: the job is EvaluateServedCertificate.
 */

// Where the email's button opens: OneUptime Health.
export const SERVED_CERTIFICATE_HEALTH_ROUTE: string = "/health";
export const SERVED_CERTIFICATE_HEALTH_PAGE_BUTTON_TEXT: string =
  "View OneUptime Health";

const WHAT_IT_IS: Record<ServedCertificateState, string> = {
  [ServedCertificateState.Placeholder]:
    "a temporary certificate: Let's Encrypt has not issued one yet",
  [ServedCertificateState.Untrusted]: "a certificate browsers do not trust",
  [ServedCertificateState.WrongName]: "a certificate for another name",
  [ServedCertificateState.Expired]: "a certificate that has expired",
  [ServedCertificateState.ExpiringSoon]:
    "a certificate that expires within two weeks",
  [ServedCertificateState.Ok]: "a valid certificate",
  [ServedCertificateState.Unreachable]: "nothing OneUptime could read",
};

const WHAT_TO_DO: Record<ServedCertificateState, string> = {
  [ServedCertificateState.Placeholder]:
    "OneUptime Health gives the reason Let's Encrypt's last order failed and what to do about it; the CoreSSL lines in the app logs say it too.",
  [ServedCertificateState.Untrusted]:
    "Serve a certificate from an authority browsers trust, with its whole chain, where TLS ends: OneUptime's ingress, your proxy, load balancer or cert-manager.",
  [ServedCertificateState.WrongName]:
    "Serve a certificate whose names include this address where TLS ends: OneUptime's ingress, your proxy, load balancer or cert-manager.",
  [ServedCertificateState.Expired]:
    "Renew it where it is issued: OneUptime renews its own (PROVISION_SSL=true) and the CoreSSL lines in the app logs say why it did not; your proxy, load balancer or cert-manager renews theirs.",
  [ServedCertificateState.ExpiringSoon]:
    "Renew it where it is issued: OneUptime renews its own (PROVISION_SSL=true) and the CoreSSL lines in the app logs say why it did not; your proxy, load balancer or cert-manager renews theirs.",
  [ServedCertificateState.Ok]: "",
  [ServedCertificateState.Unreachable]: "",
};

/*
 * The same, when the ingress serves your own certificate for HOST
 * (SSL_CERTIFICATE_FILE, #12971): its temporary one means yours cannot be
 * served, and a renewed one goes where its files or Secret are.
 */
const OWN_CERTIFICATE_RENEWAL: string =
  "Put the renewed certificate and its key in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name (Docker Compose), or in the Secret ssl.certificate.existingSecret names (Kubernetes): the ingress serves them within a minute or two, with no restart.";

const OWN_CERTIFICATE_WHAT_IT_IS: Partial<
  Record<ServedCertificateState, string>
> = {
  [ServedCertificateState.Placeholder]:
    "a temporary certificate: the ingress cannot serve your own certificate",
};

const OWN_CERTIFICATE_WHAT_TO_DO: Partial<
  Record<ServedCertificateState, string>
> = {
  [ServedCertificateState.Placeholder]:
    "The ingress's log says why, as npm run doctor (Docker Compose) and diagnose.sh (Kubernetes) do: a key that is not the certificate's, a certificate that does not cover HOST or has expired, or a file it cannot read.",
  [ServedCertificateState.Untrusted]:
    "Put your certificate, followed by its whole chain, in the file SSL_CERTIFICATE_FILE names (Docker Compose) or the Secret ssl.certificate.existingSecret names (Kubernetes). If your own certificate authority issued it, have OneUptime trust that authority too: TRUSTED_CA_CERTIFICATES_FILE, or ssl.trustedCaBundle.",
  [ServedCertificateState.Expired]: OWN_CERTIFICATE_RENEWAL,
  [ServedCertificateState.ExpiringSoon]: OWN_CERTIFICATE_RENEWAL,
};

/*
 * The state machine's input for what was read: breaching, clear, or null
 * when nothing can be said now (not read, could not be opened, or the
 * first certificate is still being ordered).
 */
export function toServedCertificateCheckResult(data: {
  fact: ServedCertificateFact | null;
  // OneUptime orders HOST's certificate (PROVISION_SSL=true).
  isProvisioningSsl: boolean;
  // Why HOST's last order failed, while no order since has succeeded.
  hostOrderError: string | null;
}): InstanceHealthCheckResult | null {
  const fact: ServedCertificateFact | null = data.fact;

  if (!fact || fact.state === ServedCertificateState.Unreachable) {
    return null;
  }

  if (
    fact.state === ServedCertificateState.Placeholder &&
    data.isProvisioningSsl &&
    !data.hostOrderError
  ) {
    return null;
  }

  const isBreaching: boolean = fact.state !== ServedCertificateState.Ok;
  const url: string = `https://${fact.address}`;
  const whatItIs: string =
    (fact.isOwnCertificate && OWN_CERTIFICATE_WHAT_IT_IS[fact.state]) ||
    WHAT_IT_IS[fact.state];
  const whatToDo: string =
    (fact.isOwnCertificate && OWN_CERTIFICATE_WHAT_TO_DO[fact.state]) ||
    WHAT_TO_DO[fact.state];

  const details: Array<{ title: string; text: string }> = [
    { title: "Address: ", text: url },
    { title: "Served: ", text: whatItIs },
  ];

  if (fact.issuer) {
    details.push({ title: "Issued by: ", text: fact.issuer });
  }

  if (fact.expiresAt) {
    details.push({
      title: "Expires: ",
      text: `${fact.expiresAt.slice(0, 16).replace("T", " ")} UTC`,
    });
  }

  if (fact.reason) {
    details.push({ title: "Browsers' reason: ", text: fact.reason });
  }

  if (
    fact.state === ServedCertificateState.Placeholder &&
    data.hostOrderError
  ) {
    details.push({ title: "Last order: ", text: data.hostOrderError });
  }

  return {
    isBreaching: isBreaching,
    isCritical: fact.state !== ServedCertificateState.ExpiringSoon,
    subject: `People who open ${url} get ${whatItIs}`,
    badgeText:
      fact.state === ServedCertificateState.ExpiringSoon
        ? "Certificate expiring"
        : "Certificate refused",
    details: details,
    remediation: whatToDo,
    breachMessage: `The certificate people get at ${url} needs attention: ${whatItIs}.`,
    resolvedMessage: `The certificate people get at ${url} is valid again.`,
    metadata: {
      state: fact.state,
      address: fact.address,
      ...(fact.issuer ? { issuer: fact.issuer } : {}),
      ...(fact.expiresAt ? { expiresAt: fact.expiresAt } : {}),
    },
  };
}
