import fs from "fs";

/*
 * Declarative GitOps offline Enterprise license token injection (#13424).
 *
 * Air-gapped Kubernetes and Docker Compose deployments can supply a signed
 * Ed25519 offline token via ENTERPRISE_LICENSE_TOKEN_FILE (mounted from a
 * Kubernetes Secret via enterpriseLicense.offlineToken.existingSecret) or
 * ENTERPRISE_LICENSE_TOKEN, avoiding manual copy-paste in the Admin Dashboard.
 *
 * ENTERPRISE_LICENSE_TOKEN_FILE takes precedence over ENTERPRISE_LICENSE_TOKEN,
 * and either takes precedence over GlobalConfig.enterpriseLicenseToken in
 * PostgreSQL. Unlike startup-only secret files (SecretFiles.ts), the file is
 * re-read on every LICENSE_INPUTS_CACHE_TTL_IN_MS (60s) refresh cycle so
 * rotating the Kubernetes Secret renews the license across all HA replicas
 * with zero downtime and no pod restart.
 *
 * Error messages NEVER include the raw token or file contents.
 */

export const ENTERPRISE_LICENSE_TOKEN_ENV: string = "ENTERPRISE_LICENSE_TOKEN";
export const ENTERPRISE_LICENSE_TOKEN_FILE_ENV: string =
  "ENTERPRISE_LICENSE_TOKEN_FILE";

export type DeclarativeLicenseTokenSource = "env" | "file";

export interface DeclarativeLicenseTokenRead {
  source: DeclarativeLicenseTokenSource;
  token: string | null;
  filePath?: string | undefined;
  readError?: string | undefined;
}

export type ReadLicenseTokenFile = (filePath: string) => string;

const WHITESPACE: RegExp = /\s+/g;

const readFromDisk: ReadLicenseTokenFile = (filePath: string): string => {
  return fs.readFileSync(filePath, "utf8");
};

const normalizeToken: (value: string) => string = (value: string): string => {
  return value.replace(WHITESPACE, "");
};

const describeError: (err: unknown) => string = (err: unknown): string => {
  if (err && typeof err === "object" && "message" in err) {
    const message: unknown = (err as { message?: unknown }).message;
    if (typeof message === "string" && message.length > 0) {
      return message;
    }
  }
  return String(err);
};

export function readDeclarativeLicenseToken(
  env: NodeJS.ProcessEnv = process.env,
  readFile: ReadLicenseTokenFile = readFromDisk,
): DeclarativeLicenseTokenRead | null {
  const filePath: string = (
    env[ENTERPRISE_LICENSE_TOKEN_FILE_ENV] || ""
  ).trim();

  if (filePath) {
    let rawContents: string;

    try {
      rawContents = readFile(filePath);
    } catch (err) {
      return {
        source: "file",
        token: null,
        filePath,
        readError: `${ENTERPRISE_LICENSE_TOKEN_FILE_ENV} points to ${filePath}, but the file could not be read (${describeError(err)}).`,
      };
    }

    const token: string = normalizeToken(rawContents);

    if (!token) {
      return {
        source: "file",
        token: null,
        filePath,
        readError: `${ENTERPRISE_LICENSE_TOKEN_FILE_ENV} points to ${filePath}, but the file is empty.`,
      };
    }

    return {
      source: "file",
      token,
      filePath,
    };
  }

  const rawEnvToken: string = env[ENTERPRISE_LICENSE_TOKEN_ENV] || "";
  const trimmedEnvToken: string = normalizeToken(rawEnvToken);

  if (trimmedEnvToken) {
    return {
      source: "env",
      token: trimmedEnvToken,
    };
  }

  return null;
}

export function isDeclarativeLicenseTokenConfigured(
  env: NodeJS.ProcessEnv = process.env,
): boolean {
  return Boolean(
    (env[ENTERPRISE_LICENSE_TOKEN_FILE_ENV] || "").trim() ||
      (env[ENTERPRISE_LICENSE_TOKEN_ENV] || "").trim(),
  );
}
