/*
 * Types of HostCertificate.js, your own certificate for HOST (#12971). It is
 * JavaScript because CertificateFetch.js, run.sh and npm start's checks
 * (Scripts/Install/OwnCertificate.js) run it as it is, without Common.
 */

export type HostCertificateLevel = "stop" | "warn" | "ok";

export interface HostCertificateFinding {
  id: string;
  level: HostCertificateLevel;
  message: string;
}

export interface HostCertificateRead {
  // HOST without its port, in lower case: the name of the files nginx serves.
  hostname: string;
  // The files, where the ingress reads them.
  certificateFile: string;
  keyFile: string;
  findings: Array<HostCertificateFinding>;
  // Only when nothing stops the pair from being served.
  certificatePem: string | null;
  keyPem: string | null;
  expiresAt: Date | null;
}

export interface HostCertificateWhere {
  files: string;
}

export const CERTIFICATE_SETTING: string;
export const KEY_SETTING: string;
export const CERTS_FOLDER: string;
export const CONFIG_FOLDER: string;
export const HELM_SECRET_FOLDER: string;
export const SERVER_CERTS_FOLDER: string;
export const EXPIRY_WARN_DAYS: number;
export const MAXIMUM_FILE_BYTES: number;

export function settingsOf(
  env: Record<string, string | undefined>,
): { certificateFile: string; keyFile: string } | null;

export function hostnameOf(host: string | undefined): string;

export function pathInIngress(value: string): string;

export function readInIngress(given: {
  env?: Record<string, string | undefined>;
  now?: Date;
}): HostCertificateRead | null;

export function fixOf(id: string, where: HostCertificateWhere): string;

export function whereOf(
  env: Record<string, string | undefined>,
): HostCertificateWhere;
