import { X509Certificate } from "crypto";

export const NODE_EXTRA_CA_CERTS: string = "NODE_EXTRA_CA_CERTS";

// Each certificate of a PEM file, as OpenSSL finds them: other blocks are skipped.
const PEM_CERTIFICATE: RegExp =
  /-----BEGIN CERTIFICATE-----[A-Za-z0-9+/=\s]+?-----END CERTIFICATE-----/g;

export default class TrustedCaCertificates {
  public static parse(pem: string): {
    certificates: Array<X509Certificate>;
    unreadableBlocks: number;
  } {
    const certificates: Array<X509Certificate> = [];
    let unreadableBlocks: number = 0;

    for (const block of String(pem).match(PEM_CERTIFICATE) || []) {
      try {
        certificates.push(new X509Certificate(block));
      } catch {
        unreadableBlocks++;
      }
    }

    return { certificates, unreadableBlocks };
  }
}
