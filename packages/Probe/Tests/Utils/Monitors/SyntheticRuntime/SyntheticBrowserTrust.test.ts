import { execFileSync } from "child_process";
import { X509Certificate } from "crypto";
import fs from "fs";
import https from "https";
import { AddressInfo } from "net";
import os from "os";
import path from "path";
import { Browser, firefox } from "playwright";
import SyntheticBrowserTrust, {
  FIREFOX_POLICIES_FILE_NAME,
  PLAYWRIGHT_FIREFOX_POLICIES_JSON,
  SyntheticBrowserTrustPaths,
  SyntheticBrowserTrustResult,
} from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticBrowserTrust";

/*
 * Your own certificate authorities, for the synthetic monitors' browsers
 * (#12974): at start the probe writes Chromium's CACertificates policy and
 * Firefox's policies.json from the file NODE_EXTRA_CA_CERTS names, and
 * removes them when it names none.
 *
 * The certificates are made with openssl when the suite starts. Chromium
 * reads its policy from /etc/opt/chrome_for_testing only, which a test
 * cannot write; Firefox reads the policies.json PLAYWRIGHT_FIREFOX_POLICIES_JSON
 * names, so the real Firefox is shown to trust what this writes.
 */

let workDir: string;
let paths: SyntheticBrowserTrustPaths;
let bundle: string;
let rootPem: string;
let secondPem: string;

const openssl: (args: Array<string>) => void = (args: Array<string>): void => {
  execFileSync("openssl", args, { cwd: workDir, stdio: "pipe" });
};

const makeCa: (name: string, subject: string) => void = (
  name: string,
  subject: string,
): void => {
  openssl([
    "req",
    "-x509",
    "-newkey",
    "ec",
    "-pkeyopt",
    "ec_paramgen_curve:prime256v1",
    "-nodes",
    "-keyout",
    `${name}.key`,
    "-out",
    `${name}.pem`,
    "-days",
    "2",
    "-subj",
    subject,
    "-addext",
    "basicConstraints=critical,CA:TRUE",
  ]);
};

beforeAll(() => {
  workDir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-browser-ca-"));

  makeCa("second", "/CN=Example Proxy CA");
  makeCa("root", "/CN=Example Corp Root CA");
  openssl([
    "req",
    "-newkey",
    "ec",
    "-pkeyopt",
    "ec_paramgen_curve:prime256v1",
    "-nodes",
    "-keyout",
    "server.key",
    "-out",
    "server.csr",
    "-subj",
    "/CN=localhost",
  ]);
  fs.writeFileSync(
    path.join(workDir, "server.ext"),
    "subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n",
  );
  openssl([
    "x509",
    "-req",
    "-in",
    "server.csr",
    "-CA",
    "root.pem",
    "-CAkey",
    "root.key",
    "-CAcreateserial",
    "-out",
    "server.pem",
    "-days",
    "1",
    "-extfile",
    "server.ext",
  ]);

  rootPem = fs.readFileSync(path.join(workDir, "root.pem"), "utf8");
  secondPem = fs.readFileSync(path.join(workDir, "second.pem"), "utf8");
  // The one that signed the server second: Firefox installs only a file's first.
  bundle = path.join(workDir, "bundle.pem");
  fs.writeFileSync(bundle, `${secondPem}${rootPem}`);
});

afterAll(() => {
  fs.rmSync(workDir, { recursive: true, force: true });
});

beforeEach(() => {
  const target: string = fs.mkdtempSync(path.join(workDir, "target-"));

  paths = {
    chromiumPolicyFile: path.join(
      target,
      "etc/opt/chrome_for_testing/policies/managed/oneuptime-trusted-ca-certificates.json",
    ),
    firefoxDirectory: path.join(target, "etc/oneuptime-probe/firefox"),
  };
});

const modeOf: (file: string) => number = (file: string): number => {
  return fs.statSync(file).mode & 0o777;
};

describe("SyntheticBrowserTrust.install", () => {
  test("gives Chromium every certificate of the bundle, in its CACertificates policy", () => {
    const result: SyntheticBrowserTrustResult = SyntheticBrowserTrust.install({
      env: { NODE_EXTRA_CA_CERTS: bundle },
      paths,
    });

    expect(result).toEqual({ file: bundle, certificates: 2, problems: [] });
    expect(
      JSON.parse(fs.readFileSync(paths.chromiumPolicyFile, "utf8")),
    ).toEqual({
      CACertificates: [
        new X509Certificate(secondPem).raw.toString("base64"),
        new X509Certificate(rootPem).raw.toString("base64"),
      ],
    });
    // Readable by the synthetic workers' users, writable by none of them.
    expect(modeOf(paths.chromiumPolicyFile)).toBe(0o644);
    expect(modeOf(path.dirname(paths.chromiumPolicyFile))).toBe(0o755);
  });

  test("gives Firefox one file a certificate, and the policies.json that installs them", () => {
    SyntheticBrowserTrust.install({
      env: { NODE_EXTRA_CA_CERTS: bundle },
      paths,
    });

    const policies: string = path.join(
      paths.firefoxDirectory,
      FIREFOX_POLICIES_FILE_NAME,
    );
    const installed: Array<string> = JSON.parse(
      fs.readFileSync(policies, "utf8"),
    ).policies.Certificates.Install;

    expect(installed).toEqual([
      path.join(paths.firefoxDirectory, "certificate-1.pem"),
      path.join(paths.firefoxDirectory, "certificate-2.pem"),
    ]);
    expect(
      new X509Certificate(fs.readFileSync(installed[1]!)).fingerprint256,
    ).toBe(new X509Certificate(rootPem).fingerprint256);
    expect(modeOf(policies)).toBe(0o644);
    expect(
      SyntheticBrowserTrust.getFirefoxPolicyEnvironment(paths.firefoxDirectory),
    ).toEqual({ [PLAYWRIGHT_FIREFOX_POLICIES_JSON]: policies });
  });

  test("removes what an earlier start wrote once NODE_EXTRA_CA_CERTS names none, and says nothing", () => {
    SyntheticBrowserTrust.install({
      env: { NODE_EXTRA_CA_CERTS: bundle },
      paths,
    });

    const result: SyntheticBrowserTrustResult = SyntheticBrowserTrust.install({
      env: {},
      paths,
    });

    expect(result).toEqual({ file: null, certificates: 0, problems: [] });
    expect(SyntheticBrowserTrust.describe(result)).toBeNull();
    expect(fs.existsSync(paths.chromiumPolicyFile)).toBe(false);
    expect(fs.existsSync(paths.firefoxDirectory)).toBe(false);
    expect(
      SyntheticBrowserTrust.getFirefoxPolicyEnvironment(paths.firefoxDirectory),
    ).toEqual({});
  });

  test("a file it cannot read, or one with no certificate, is said in the log, and nothing is trusted", () => {
    const missing: SyntheticBrowserTrustResult = SyntheticBrowserTrust.install({
      env: { NODE_EXTRA_CA_CERTS: path.join(workDir, "missing.pem") },
      paths,
    });

    expect(missing.certificates).toBe(0);
    expect(missing.problems).toEqual([
      `Could not read ${path.join(workDir, "missing.pem")}, which NODE_EXTRA_CA_CERTS names (ENOENT): synthetic monitors' browsers trust no certificate authority of your own.`,
    ]);

    const keyOnly: string = path.join(workDir, "key-only.pem");
    fs.writeFileSync(keyOnly, fs.readFileSync(path.join(workDir, "root.key")));

    expect(
      SyntheticBrowserTrust.install({
        env: { NODE_EXTRA_CA_CERTS: keyOnly },
        paths,
      }).problems,
    ).toEqual([
      `NODE_EXTRA_CA_CERTS names ${keyOnly}, which holds no certificate: synthetic monitors' browsers trust no certificate authority of your own.`,
    ]);
    expect(fs.existsSync(paths.chromiumPolicyFile)).toBe(false);
  });

  test("where a browser's file cannot be written, says which browser does not trust them, and never throws", () => {
    // A file where a directory has to be: as a read-only file system would refuse it.
    const blocked: string = path.join(workDir, "blocked");
    fs.writeFileSync(blocked, "");

    const result: SyntheticBrowserTrustResult = SyntheticBrowserTrust.install({
      env: { NODE_EXTRA_CA_CERTS: bundle },
      paths: {
        chromiumPolicyFile: path.join(blocked, "policies/oneuptime.json"),
        firefoxDirectory: paths.firefoxDirectory,
      },
    });

    expect(result.certificates).toBe(2);
    expect(result.problems).toHaveLength(1);
    expect(result.problems[0]).toContain(
      `Synthetic monitors in Chromium do not trust the certificate authorities in ${bundle}:`,
    );
    expect(result.problems[0]).toContain(
      "The probe's other monitors trust them.",
    );
    expect(SyntheticBrowserTrust.describe(result)).toBe(
      `Synthetic monitors' browsers trust 2 certificate authorities of your own, from ${bundle} (NODE_EXTRA_CA_CERTS).`,
    );
  });
});

describe("Firefox, given the policies.json the probe wrote", () => {
  let server: https.Server;
  let port: number;

  beforeAll(async () => {
    server = https.createServer(
      {
        key: fs.readFileSync(path.join(workDir, "server.key")),
        cert: fs.readFileSync(path.join(workDir, "server.pem")),
      },
      (_request: unknown, response: { end: (body: string) => void }) => {
        response.end(
          "<html><head><title>signed by your own CA</title></head></html>",
        );
      },
    );

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    port = (server.address() as AddressInfo).port;
  });

  afterAll(() => {
    server.close();
  });

  const open: (env: Record<string, string>) => Promise<string> = async (
    env: Record<string, string>,
  ): Promise<string> => {
    const browser: Browser = await firefox.launch({
      headless: true,
      env: { ...(process.env as Record<string, string>), ...env },
    });

    try {
      const page: Awaited<ReturnType<Browser["newPage"]>> =
        await browser.newPage();

      try {
        await page.goto(`https://127.0.0.1:${port}/`, { timeout: 20_000 });
        return await page.title();
      } catch (error: unknown) {
        return (error as Error).message.split("\n")[0] || "";
      }
    } finally {
      await browser.close();
    }
  };

  test("trusts a site your own certificate authority signed, and refuses it without", async () => {
    SyntheticBrowserTrust.install({
      env: { NODE_EXTRA_CA_CERTS: bundle },
      paths,
    });

    expect(
      await open(
        SyntheticBrowserTrust.getFirefoxPolicyEnvironment(
          paths.firefoxDirectory,
        ),
      ),
    ).toBe("signed by your own CA");
    expect(await open({})).toContain("SEC_ERROR_UNKNOWN_ISSUER");
  }, 90_000);
});
