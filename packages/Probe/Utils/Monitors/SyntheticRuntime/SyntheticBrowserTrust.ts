import { X509Certificate } from "crypto";
import fs from "fs";
import path from "path";
import TrustedCaCertificates, {
  NODE_EXTRA_CA_CERTS,
} from "Common/Server/Utils/TrustedCaCertificates";

/*
 * YOUR OWN CERTIFICATE AUTHORITIES, FOR THE SYNTHETIC MONITORS' BROWSERS
 * (#12974).
 *
 * Everything else a probe sends is Node.js's - API, website and SSL
 * monitors, and a synthetic monitor script's axios - and trusts the
 * certificate authorities in the file NODE_EXTRA_CA_CERTS names: Docker
 * Compose points it at TRUSTED_CA_CERTIFICATES_FILE, the Helm chart at
 * ssl.trustedCaBundle. The browsers read neither NODE_EXTRA_CA_CERTS nor the
 * system's certificate store, so a synthetic monitor of a site your own
 * certificate authority signed failed with ERR_CERT_AUTHORITY_INVALID, or
 * needed a probe image built with the certificate in it. Each reads a file
 * of its own instead:
 *
 *   - Chrome for Testing, the Chromium the probe launches, trusts the
 *     certificates its CACertificates policy lists (Chrome 131 and later),
 *     from a JSON file under /etc/opt/chrome_for_testing/policies/managed;
 *   - Playwright's Firefox installs the certificates a policies.json lists
 *     under Certificates.Install, one certificate a file, when
 *     PLAYWRIGHT_FIREFOX_POLICIES_JSON names it (SyntheticBrowser).
 *
 * The probe writes both from NODE_EXTRA_CA_CERTS when it starts, before any
 * check runs, and removes what an earlier start wrote when it names none,
 * so a container started again with the setting removed trusts nothing it
 * was given before. The files belong to the probe's user: the synthetic
 * workers' own users can read them, and write nothing there. Where they
 * cannot be written - a probe that does not run as root,
 * or a read-only root file system - it says so in its log, and its other
 * monitors still trust the certificates.
 */

export const CHROMIUM_TRUSTED_CA_POLICY_FILE: string =
  "/etc/opt/chrome_for_testing/policies/managed/oneuptime-trusted-ca-certificates.json";

export const FIREFOX_TRUSTED_CA_DIRECTORY: string =
  "/etc/oneuptime-probe/firefox-trusted-ca-certificates";

export const FIREFOX_POLICIES_FILE_NAME: string = "policies.json";

// The variable Playwright's Firefox reads its policies.json's path from.
export const PLAYWRIGHT_FIREFOX_POLICIES_JSON: string =
  "PLAYWRIGHT_FIREFOX_POLICIES_JSON";

const DIRECTORY_MODE: number = 0o755;
const FILE_MODE: number = 0o644;

export interface SyntheticBrowserTrustPaths {
  chromiumPolicyFile: string;
  firefoxDirectory: string;
}

export const SYNTHETIC_BROWSER_TRUST_PATHS: SyntheticBrowserTrustPaths = {
  chromiumPolicyFile: CHROMIUM_TRUSTED_CA_POLICY_FILE,
  firefoxDirectory: FIREFOX_TRUSTED_CA_DIRECTORY,
};

export interface SyntheticBrowserTrustResult {
  // The file NODE_EXTRA_CA_CERTS names, or null.
  file: string | null;
  // How many certificates the browsers were given.
  certificates: number;
  // What could not be done, each in words for the log.
  problems: Array<string>;
}

export default class SyntheticBrowserTrust {
  /**
   * Gives both browsers the certificates in the file NODE_EXTRA_CA_CERTS
   * names, or takes away what an earlier start gave them. Never throws.
   */
  public static install(data?: {
    env?: NodeJS.ProcessEnv | undefined;
    paths?: SyntheticBrowserTrustPaths | undefined;
  }): SyntheticBrowserTrustResult {
    const env: NodeJS.ProcessEnv = data?.env || process.env;
    const paths: SyntheticBrowserTrustPaths =
      data?.paths || SYNTHETIC_BROWSER_TRUST_PATHS;
    const file: string = (env[NODE_EXTRA_CA_CERTS] || "").trim();
    const problems: Array<string> = [];
    let certificates: Array<X509Certificate> = [];

    if (file) {
      try {
        certificates = TrustedCaCertificates.parse(
          fs.readFileSync(file, "utf8"),
        ).certificates;

        if (certificates.length === 0) {
          problems.push(
            `${NODE_EXTRA_CA_CERTS} names ${file}, which holds no certificate: synthetic monitors' browsers trust no certificate authority of your own.`,
          );
        }
      } catch (error: unknown) {
        problems.push(
          `Could not read ${file}, which ${NODE_EXTRA_CA_CERTS} names (${SyntheticBrowserTrust.codeOf(error)}): synthetic monitors' browsers trust no certificate authority of your own.`,
        );
      }
    }

    const chromium: string | null = SyntheticBrowserTrust.writeChromiumPolicy(
      paths.chromiumPolicyFile,
      certificates,
    );
    const firefox: string | null = SyntheticBrowserTrust.writeFirefoxPolicies(
      paths.firefoxDirectory,
      certificates,
    );

    for (const [browser, problem] of [
      ["Chromium", chromium],
      ["Firefox", firefox],
    ] as Array<[string, string | null]>) {
      if (problem && certificates.length > 0) {
        problems.push(
          `Synthetic monitors in ${browser} do not trust the certificate authorities in ${file}: ${problem}. The probe's other monitors trust them.`,
        );
      }
    }

    return {
      file: file || null,
      certificates: certificates.length,
      problems,
    };
  }

  /**
   * What SyntheticBrowser adds to Firefox's environment: the policies.json
   * the probe wrote at start, when it did.
   */
  public static getFirefoxPolicyEnvironment(
    firefoxDirectory: string = FIREFOX_TRUSTED_CA_DIRECTORY,
  ): Record<string, string> {
    const policies: string = path.join(
      firefoxDirectory,
      FIREFOX_POLICIES_FILE_NAME,
    );

    return fs.existsSync(policies)
      ? { [PLAYWRIGHT_FIREFOX_POLICIES_JSON]: policies }
      : {};
  }

  // What the probe logs at start: null when there is nothing to say.
  public static describe(result: SyntheticBrowserTrustResult): string | null {
    if (result.certificates === 0) {
      return null;
    }

    return `Synthetic monitors' browsers trust ${result.certificates} certificate authorit${result.certificates === 1 ? "y" : "ies"} of your own, from ${result.file} (${NODE_EXTRA_CA_CERTS}).`;
  }

  // The policy, or no file at all. A problem in words, or null.
  private static writeChromiumPolicy(
    policyFile: string,
    certificates: Array<X509Certificate>,
  ): string | null {
    try {
      if (certificates.length === 0) {
        fs.rmSync(policyFile, { force: true });
        return null;
      }

      fs.mkdirSync(path.dirname(policyFile), {
        recursive: true,
        mode: DIRECTORY_MODE,
      });
      SyntheticBrowserTrust.writeFile(
        policyFile,
        JSON.stringify({
          CACertificates: certificates.map(
            (certificate: X509Certificate): string => {
              return certificate.raw.toString("base64");
            },
          ),
        }),
      );

      return null;
    } catch (error: unknown) {
      return SyntheticBrowserTrust.problemOf(error, policyFile);
    }
  }

  /*
   * One PEM file a certificate - Firefox installs only the first of a
   * bundle - and the policies.json that lists them, in a directory of their
   * own, made afresh at every start.
   */
  private static writeFirefoxPolicies(
    directory: string,
    certificates: Array<X509Certificate>,
  ): string | null {
    try {
      fs.rmSync(directory, { recursive: true, force: true });

      if (certificates.length === 0) {
        return null;
      }

      fs.mkdirSync(directory, { recursive: true, mode: DIRECTORY_MODE });

      const files: Array<string> = certificates.map(
        (certificate: X509Certificate, index: number): string => {
          const certificateFile: string = path.join(
            directory,
            `certificate-${index + 1}.pem`,
          );

          SyntheticBrowserTrust.writeFile(
            certificateFile,
            certificate.toString(),
          );

          return certificateFile;
        },
      );

      SyntheticBrowserTrust.writeFile(
        path.join(directory, FIREFOX_POLICIES_FILE_NAME),
        JSON.stringify({ policies: { Certificates: { Install: files } } }),
      );

      return null;
    } catch (error: unknown) {
      return SyntheticBrowserTrust.problemOf(error, directory);
    }
  }

  // Written whole, then moved into place, so a browser never reads half of it.
  private static writeFile(file: string, contents: string): void {
    const partial: string = `${file}.${process.pid}.partial`;

    fs.writeFileSync(partial, contents, { mode: FILE_MODE });
    fs.chmodSync(partial, FILE_MODE);
    fs.renameSync(partial, file);
  }

  private static problemOf(error: unknown, where: string): string {
    const code: string = SyntheticBrowserTrust.codeOf(error);

    if (code === "EROFS") {
      return `${where} is on a read-only file system`;
    }

    if (code === "EACCES" || code === "EPERM") {
      return `the probe may not write ${where}: run it as root, as its image does`;
    }

    return `${where} could not be written (${code})`;
  }

  private static codeOf(error: unknown): string {
    const code: unknown = (error as { code?: unknown } | null)?.code;

    return typeof code === "string" && code
      ? code
      : error instanceof Error
        ? error.message
        : String(error);
  }
}
