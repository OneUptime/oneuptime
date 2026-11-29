import { KeyObject, X509Certificate, createPrivateKey } from "crypto";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import {
  CaCertificatePemProblem,
  CaCertificateProblem,
  getCaCertificateBlocks,
  getCaCertificatePemShapeProblem,
} from "../../../../../Types/Runbook/HttpStepCertificates";
import {
  CROWDSEC_CA_CERTIFICATE_KEY,
  CROWDSEC_CLIENT_CERTIFICATE_KEY,
  CROWDSEC_CLIENT_KEY_KEY,
} from "../../../../../Types/SecurityEvent/CrowdSec/CrowdSecConnectionSettings";

/*
 * THE CERTIFICATES A CROWDSEC CONNECTION REACHES ITS LOCAL API WITH (#11517).
 *
 *   - CA certificate: the organization's own CA that signed the Local
 *     API's certificate (api.server.tls.cert_file), in PEM. Its certificate
 *     is then checked against that CA alone - its dates and its host name
 *     still - and never not checked;
 *   - client certificate and client key: a machine that signs in with a TLS
 *     certificate (CrowdSec's mTLS), signed by the CA the Local API trusts
 *     for machines (api.server.tls.ca_cert_path), in place of a password.
 *
 * Each is kept as the connection's secrets are, encrypted and never sent
 * back, and checked here before it is saved, as a form error rather than a
 * pass that fails at every try: a certificate that does not parse, a key
 * behind a passphrase (OneUptime has none to give it), a key that is not
 * the certificate's. Over http none of it would be used, so none is taken.
 */

// The most a certificate or a key may hold: a bundle of a few certificates is a few kilobytes.
export const CROWDSEC_PEM_MAX_LENGTH: number = 64 * 1024;

// The keys of the connection's secrets that hold them.
export {
  CROWDSEC_CA_CERTIFICATE_KEY,
  CROWDSEC_CLIENT_CERTIFICATE_KEY,
  CROWDSEC_CLIENT_KEY_KEY,
};

const PEM_PRIVATE_KEY_BLOCK: RegExp =
  /-----BEGIN (?:RSA |EC |DSA )?PRIVATE KEY-----[\s\S]*?-----END (?:RSA |EC |DSA )?PRIVATE KEY-----/;

const PEM_ENCRYPTED_KEY: RegExp =
  /-----BEGIN ENCRYPTED PRIVATE KEY-----|Proc-Type:\s*4,ENCRYPTED/;

const PEM_CERTIFICATE_LINE: RegExp = /-----BEGIN CERTIFICATE-----/;

export interface CrowdSecCertificates {
  caCertificate?: string | undefined;
  clientCertificate?: string | undefined;
  clientKey?: string | undefined;
}

// The titles the form shows the three by, for messages that name them.
export interface CrowdSecCertificateTitles {
  caCertificate: string;
  clientCertificate: string;
  clientKey: string;
}

// What is wrong with a certificate's PEM, in a sentence that names its field.
function certificateProblemMessage(data: {
  title: string;
  problem: CaCertificatePemProblem;
  whose: string;
}): string {
  switch (data.problem) {
    case CaCertificateProblem.PrivateKey:
      return `${data.title} holds a private key. Paste only ${data.whose} certificate, and keep the key where it is.`;
    case CaCertificateProblem.TooLong:
      return `${data.title} is longer than 64 KB. Paste only ${data.whose} certificate.`;
    default:
      return `${data.title} is not a certificate in PEM. Paste ${data.whose} certificate, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----.`;
  }
}

// Each certificate of a PEM text, parsed; throws, naming the field, for one that does not parse.
function readCertificates(data: {
  pem: string;
  title: string;
  whose: string;
}): Array<X509Certificate> {
  const problem: CaCertificatePemProblem | null =
    getCaCertificatePemShapeProblem(data.pem);

  if (problem) {
    throw new BadDataException(
      certificateProblemMessage({
        title: data.title,
        problem,
        whose: data.whose,
      }),
    );
  }

  return getCaCertificateBlocks(data.pem).map(
    (block: string): X509Certificate => {
      try {
        return new X509Certificate(block);
      } catch {
        throw new BadDataException(
          certificateProblemMessage({
            title: data.title,
            problem: CaCertificateProblem.NotACertificate,
            whose: data.whose,
          }),
        );
      }
    },
  );
}

// The client key, parsed; throws, naming the field, for one OneUptime cannot use.
function readClientKey(data: { pem: string; title: string }): KeyObject {
  if (data.pem.length > CROWDSEC_PEM_MAX_LENGTH) {
    throw new BadDataException(
      `${data.title} is longer than 64 KB. Paste only the machine's private key.`,
    );
  }

  if (PEM_ENCRYPTED_KEY.test(data.pem)) {
    throw new BadDataException(
      `${data.title} is protected with a passphrase, which OneUptime cannot give it. Save it without one, with openssl pkey -in oneuptime.key -out oneuptime-plain.key, and paste that.`,
    );
  }

  if (PEM_CERTIFICATE_LINE.test(data.pem)) {
    throw new BadDataException(
      `${data.title} holds a certificate as well as a key. Paste the certificate in its own field, and only the key here.`,
    );
  }

  const block: RegExpMatchArray | null = data.pem.match(PEM_PRIVATE_KEY_BLOCK);

  if (!block) {
    throw new BadDataException(
      `${data.title} is not a private key in PEM. Paste the machine's key, from -----BEGIN PRIVATE KEY----- to -----END PRIVATE KEY-----.`,
    );
  }

  try {
    return createPrivateKey(block[0]);
  } catch {
    throw new BadDataException(
      `${data.title} is not a private key OneUptime can read. Paste the machine's key, from -----BEGIN PRIVATE KEY----- to -----END PRIVATE KEY-----, without a passphrase.`,
    );
  }
}

/*
 * The certificates as a connection holds them, checked: each one given is
 * one OneUptime can use. Only over https; a client certificate goes with
 * its key, which must be the certificate's. Throws, naming the field, for
 * the first that is not; an empty one is not given.
 */
export function readCrowdSecCertificates(data: {
  certificates: CrowdSecCertificates;
  isHttps: boolean;
  titles: CrowdSecCertificateTitles;
}): CrowdSecCertificates {
  const caCertificate: string = (data.certificates.caCertificate || "").trim();
  const clientCertificate: string = (
    data.certificates.clientCertificate || ""
  ).trim();
  const clientKey: string = (data.certificates.clientKey || "").trim();

  if (!caCertificate && !clientCertificate && !clientKey) {
    return {};
  }

  if (!data.isHttps) {
    throw new BadDataException(
      `${caCertificate ? data.titles.caCertificate : data.titles.clientCertificate} is used only over https, and the Local API URL is http. Reach the Local API over https, or leave the certificates empty.`,
    );
  }

  if (caCertificate) {
    readCertificates({
      pem: caCertificate,
      title: data.titles.caCertificate,
      whose: "your CA's",
    });
  }

  if (Boolean(clientCertificate) !== Boolean(clientKey)) {
    throw new BadDataException(
      `A machine signs in with a ${data.titles.clientCertificate} and its ${data.titles.clientKey} together. Give both, or neither.`,
    );
  }

  if (clientCertificate) {
    const certificates: Array<X509Certificate> = readCertificates({
      pem: clientCertificate,
      title: data.titles.clientCertificate,
      whose: "the machine's",
    });
    const key: KeyObject = readClientKey({
      pem: clientKey,
      title: data.titles.clientKey,
    });

    // The first certificate is the machine's own; any after it, its chain.
    if (!certificates[0] || !certificates[0].checkPrivateKey(key)) {
      throw new BadDataException(
        `${data.titles.clientKey} is not the key of the ${data.titles.clientCertificate}. Paste the key the certificate was made with.`,
      );
    }
  }

  return {
    ...(caCertificate ? { caCertificate } : {}),
    ...(clientCertificate ? { clientCertificate, clientKey } : {}),
  };
}
