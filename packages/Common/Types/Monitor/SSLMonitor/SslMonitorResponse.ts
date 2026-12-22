import CertificateRevocationCheckMethod from "./CertificateRevocationCheckMethod";
import CertificateRevocationStatus from "./CertificateRevocationStatus";

/*
 * Every field is optional AND explicitly undefined-able: a certificate need
 * not carry any given subject field, and under exactOptionalPropertyTypes the
 * probe cannot assign a "may be absent" value into a bare optional property.
 */
export default interface SslMonitorResponse {
  /*
   * Whether the certificate chain passed strict TLS validation (the check
   * a browser performs). This is the ONE field that answers "is this
   * certificate trustworthy", and it is recorded explicitly rather than
   * inferred.
   *
   * It exists because isSelfSigned used to be the only signal that
   * validation had failed, which forced every distinct failure - expired,
   * hostname mismatch, untrusted CA, incomplete chain - to be reported as
   * "self signed". Criteria that asked "is this certificate valid" then had
   * to reconstruct the verdict from !isSelfSigned, and a monitor watching a
   * host with a wrong-hostname certificate read as healthy.
   */
  isValidCertificate?: boolean | undefined;

  /*
   * Why strict validation failed, straight from Node's TLS stack:
   * certificateValidationErrorCode is the stable machine-readable code
   * ("CERT_HAS_EXPIRED", "ERR_TLS_CERT_ALTNAME_INVALID", ...) that criteria
   * and tests key off, and certificateValidationError is the human-readable
   * message shown to whoever gets paged. Both are empty when the
   * certificate is valid.
   */
  certificateValidationError?: string | undefined;
  certificateValidationErrorCode?: string | undefined;

  /*
   * True ONLY for a genuinely self-signed chain, i.e. Node reported
   * DEPTH_ZERO_SELF_SIGNED_CERT / SELF_SIGNED_CERT_IN_CHAIN, or the leaf's
   * issuer equals its subject. Any other validation failure leaves this
   * false and is described by certificateValidationErrorCode instead.
   */
  isSelfSigned?: boolean | undefined;

  /*
   * Whether the issuer has revoked the certificate, from an OCSP response or
   * CRL the issuer signed. A revoked certificate is also not valid:
   * isValidCertificate is false and certificateValidationErrorCode is
   * "CERT_REVOKED", so the criteria that ask whether the certificate is
   * valid catch it with no change.
   *
   * Absent when no check ran: the certificate failed validation for another
   * reason, the probe has the check turned off
   * (PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED=false), or the response
   * comes from a probe older than the check.
   */
  revocationStatus?: CertificateRevocationStatus | undefined;

  // Where the answer came from, when there was one.
  revocationCheckMethod?: CertificateRevocationCheckMethod | undefined;

  // When the issuer revoked the certificate, and why ("Key Compromise", ...).
  revokedAt?: Date | undefined;
  revocationReason?: string | undefined;

  // Why the status is Unknown: no responder named, no answer in time, ...
  revocationCheckError?: string | undefined;

  createdAt?: Date | undefined;
  expiresAt?: Date | undefined;
  commonName?: string | undefined;
  organizationalUnit?: string | undefined;
  organization?: string | undefined;
  locality?: string | undefined;
  state?: string | undefined;
  country?: string | undefined;

  // Who signed the certificate. Without it the product cannot name the CA.
  issuer?: string | undefined;

  serialNumber?: string | undefined;
  fingerprint?: string | undefined;
  fingerprint256?: string | undefined;

  /*
   * Negotiated TLS protocol version ("TLSv1.3", "TLSv1.2", ...) and cipher
   * suite standard name ("TLS_AES_256_GCM_SHA384", ...) observed on the
   * handshake.
   */
  tlsProtocol?: string | undefined;
  tlsCipher?: string | undefined;

  /*
   * Leaf certificate public key algorithm and parameter summary, e.g.
   * "ECDSA (P-256)", "RSA (2048-bit)", "Ed25519".
   */
  publicKeyAlgorithm?: string | undefined;

  /*
   * Whether the endpoint negotiated a post-quantum hybrid TLS 1.3 key-exchange
   * group (X25519MLKEM768, SecP256r1MLKEM768, or SecP384r1MLKEM1024). Absent
   * when the check could not run (the probe's TLS stack predates OpenSSL 3.5,
   * traffic went through an HTTP proxy, or the probe is older than the check).
   */
  supportsPostQuantumKeyExchange?: boolean | undefined;

  /*
   * Post-quantum hybrid key-exchange group negotiated by the endpoint
   * ("X25519MLKEM768", "SecP256r1MLKEM768", or "SecP384r1MLKEM1024"). Absent
   * when the endpoint only supports classical key exchange or the check did
   * not run.
   */
  postQuantumKeyExchangeGroup?: string | undefined;

  /*
   * How long the successful TLS handshake took. Recorded so SSL monitors
   * produce a ResponseTime metric like every other probe monitor type.
   */
  responseTimeInMs?: number | undefined;
}
