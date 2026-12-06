import {
  ChildProcess,
  execFileSync,
  spawn,
  spawnSync,
  SpawnSyncReturns,
} from "child_process";
import fs from "fs";
import https from "https";
import { AddressInfo } from "net";
import os from "os";
import path from "path";
import TrustedCaCertificates, {
  TrustedCaCertificate,
  TrustedCaCertificatesProblem,
  TrustedCaCertificatesSummary,
} from "../../../Server/Utils/TrustedCaCertificates";

/*
 * The certificate authorities of your own OneUptime trusts, as Admin Health
 * and the support bundle list them (#12974): read from the file
 * NODE_EXTRA_CA_CERTS names, as Node.js reads it, and never shown whole.
 *
 * The certificates are made with openssl when the suite starts: a checked-in
 * certificate valid today is an expired one next year.
 */

let workDir: string;
let rootPem: string;
let secondRootPem: string;
let serverPem: string;
let serverKey: string;

const openssl: (args: Array<string>) => void = (args: Array<string>): void => {
  execFileSync("openssl", args, { cwd: workDir, stdio: "pipe" });
};

const read: (name: string) => string = (name: string): string => {
  return fs.readFileSync(path.join(workDir, name), "utf8");
};

const write: (name: string, contents: string) => string = (
  name: string,
  contents: string,
): string => {
  const file: string = path.join(workDir, name);
  fs.writeFileSync(file, contents);
  return file;
};

beforeAll(() => {
  workDir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-trusted-ca-"));

  openssl([
    "req",
    "-x509",
    "-newkey",
    "ec",
    "-pkeyopt",
    "ec_paramgen_curve:prime256v1",
    "-nodes",
    "-keyout",
    "root.key",
    "-out",
    "root.pem",
    "-days",
    "20",
    "-subj",
    "/O=Example Corp/CN=Example Corp Root CA",
    "-addext",
    "basicConstraints=critical,CA:TRUE",
  ]);
  openssl([
    "req",
    "-x509",
    "-newkey",
    "ec",
    "-pkeyopt",
    "ec_paramgen_curve:prime256v1",
    "-nodes",
    "-keyout",
    "second.key",
    "-out",
    "second.pem",
    "-days",
    "400",
    "-subj",
    "/CN=Example Proxy CA",
    "-addext",
    "basicConstraints=critical,CA:TRUE",
  ]);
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
  write(
    "server.ext",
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
    "2",
    "-extfile",
    "server.ext",
  ]);

  rootPem = read("root.pem");
  secondRootPem = read("second.pem");
  serverPem = read("server.pem");
  serverKey = read("server.key");
});

afterAll(() => {
  fs.rmSync(workDir, { recursive: true, force: true });
});

const bodyOf: (pem: string) => string = (pem: string): string => {
  return pem
    .replace(/-----(BEGIN|END) CERTIFICATE-----/g, "")
    .replace(/\s+/g, "");
};

describe("TrustedCaCertificates.read", () => {
  test("says nothing is set when NODE_EXTRA_CA_CERTS is unset or empty", () => {
    for (const env of [{}, { NODE_EXTRA_CA_CERTS: "" }]) {
      expect(TrustedCaCertificates.read({ env })).toEqual({
        isSet: false,
        file: null,
        certificates: [],
        unreadableBlocks: 0,
        problem: null,
        reason: null,
      });
    }
  });

  test("lists each certificate of the bundle in order: subject, issuer, expiry, fingerprint, never its contents", () => {
    const file: string = write(
      "bundle.pem",
      `A comment before the first block.\n${secondRootPem}\n${read("root.key")}${rootPem}`,
    );
    const now: Date = new Date();
    const summary: TrustedCaCertificatesSummary = TrustedCaCertificates.read({
      env: { NODE_EXTRA_CA_CERTS: file },
      now: now,
    });

    expect(summary.isSet).toBe(true);
    expect(summary.file).toBe(file);
    expect(summary.problem).toBeNull();
    expect(summary.unreadableBlocks).toBe(0);
    expect(
      summary.certificates.map((certificate: TrustedCaCertificate) => {
        return [
          certificate.subject,
          certificate.issuer,
          certificate.isCertificateAuthority,
        ];
      }),
    ).toEqual([
      ["CN=Example Proxy CA", "CN=Example Proxy CA", true],
      [
        "O=Example Corp, CN=Example Corp Root CA",
        "O=Example Corp, CN=Example Corp Root CA",
        true,
      ],
    ]);
    // 20 days from now, less the seconds openssl took.
    expect(summary.certificates[1]!.daysUntilExpiry).toBe(19);
    expect(summary.certificates[0]!.daysUntilExpiry).toBe(399);
    expect(summary.certificates[1]!.fingerprint).toMatch(
      /^([0-9A-F]{2}:){31}[0-9A-F]{2}$/,
    );
    expect(Date.parse(summary.certificates[1]!.expiresAt)).toBeGreaterThan(
      now.getTime(),
    );

    const shown: string = JSON.stringify(summary);
    expect(shown).not.toContain(bodyOf(rootPem).slice(0, 40));
    expect(shown).not.toContain("PRIVATE KEY");
  });

  test("counts days below zero once a certificate has expired", () => {
    const file: string = write("root-only.pem", rootPem);
    const later: Date = new Date(Date.now() + 25 * 24 * 60 * 60 * 1000);

    expect(
      TrustedCaCertificates.read({
        env: { NODE_EXTRA_CA_CERTS: file },
        now: later,
      }).certificates[0]!.daysUntilExpiry,
    ).toBeLessThan(0);
  });

  test("a file that cannot be read is said so, with the error's code", () => {
    expect(
      TrustedCaCertificates.read({
        env: { NODE_EXTRA_CA_CERTS: path.join(workDir, "missing.pem") },
      }),
    ).toEqual({
      isSet: true,
      file: path.join(workDir, "missing.pem"),
      certificates: [],
      unreadableBlocks: 0,
      problem: TrustedCaCertificatesProblem.Unreadable,
      reason: "ENOENT",
    });
    expect(
      TrustedCaCertificates.read({ env: { NODE_EXTRA_CA_CERTS: workDir } })
        .reason,
    ).toBe("EISDIR");
  });

  test("a file with no certificate in it is said so: Node.js trusts nothing more", () => {
    const file: string = write("key-only.pem", read("root.key"));

    expect(
      TrustedCaCertificates.read({ env: { NODE_EXTRA_CA_CERTS: file } }),
    ).toMatchObject({
      isSet: true,
      certificates: [],
      problem: TrustedCaCertificatesProblem.NoCertificates,
    });
  });

  test("a block marked as a certificate that is not one is counted, and the others still read", () => {
    const broken: string =
      "-----BEGIN CERTIFICATE-----\nTm90IGEgY2VydGlmaWNhdGU=\n-----END CERTIFICATE-----\n";
    const file: string = write("broken.pem", `${broken}${rootPem}`);
    const summary: TrustedCaCertificatesSummary = TrustedCaCertificates.read({
      env: { NODE_EXTRA_CA_CERTS: file },
    });

    expect(summary.unreadableBlocks).toBe(1);
    expect(summary.certificates).toHaveLength(1);
    expect(summary.problem).toBeNull();
  });
});

describe("NODE_EXTRA_CA_CERTS, which Docker Compose and the Helm chart point at the bundle", () => {
  /*
   * What OneUptime's server does for a webhook, an SMTP relay or an SSO
   * provider its own certificate authority signed: a Node.js process told
   * of the bundle in NODE_EXTRA_CA_CERTS trusts it, and one that is not
   * refuses it.
   */
  test("lets a Node.js process trust a server the CA in the bundle signed", async () => {
    const bundle: string = write(
      "node-bundle.pem",
      `${secondRootPem}${rootPem}`,
    );
    const server: https.Server = https.createServer(
      { key: serverKey, cert: serverPem },
      (_request: unknown, response: { end: (body: string) => void }) => {
        response.end("signed by your own CA");
      },
    );

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });

    const port: number = (server.address() as AddressInfo).port;
    const fetchFromChild: (env: NodeJS.ProcessEnv) => Promise<string> = (
      env: NodeJS.ProcessEnv,
    ): Promise<string> => {
      return new Promise<string>((resolve: (value: string) => void) => {
        const script: string = `require("https").get("https://127.0.0.1:${port}/", (r) => { let b = ""; r.on("data", (c) => (b += c)); r.on("end", () => console.log("ok " + b)); }).on("error", (e) => console.log("refused " + e.code));`;
        // Asynchronously, so this process's server can answer.
        const child: ChildProcess = spawn(process.execPath, ["-e", script], {
          env: { PATH: process.env["PATH"], ...env },
        });
        let output: string = "";
        child.stdout?.on("data", (chunk: Buffer) => {
          output += chunk.toString();
        });
        child.on("close", () => {
          resolve(output.trim());
        });
      });
    };

    try {
      expect(await fetchFromChild({ NODE_EXTRA_CA_CERTS: bundle })).toBe(
        "ok signed by your own CA",
      );
      // As the probe's and the Runner's images start Node.js: with the system's store.
      expect(
        await fetchFromChild({
          NODE_EXTRA_CA_CERTS: bundle,
          NODE_OPTIONS: "--use-openssl-ca",
        }),
      ).toBe("ok signed by your own CA");
      expect(await fetchFromChild({})).toBe(
        "refused UNABLE_TO_VERIFY_LEAF_SIGNATURE",
      );
    } finally {
      server.close();
    }
  });

  test("reads the same certificates Node.js does", () => {
    const bundle: string = write("same.pem", `${secondRootPem}${rootPem}`);
    const result: SpawnSyncReturns<string> = spawnSync(
      process.execPath,
      [
        "-e",
        "const tls = require('tls'); console.log(tls.getCACertificates ? tls.getCACertificates('extra').length : 'n/a');",
      ],
      {
        env: { PATH: process.env["PATH"], NODE_EXTRA_CA_CERTS: bundle },
        encoding: "utf8",
      },
    );
    const seenByNode: string = result.stdout.trim();

    if (seenByNode !== "n/a") {
      expect(Number(seenByNode)).toBe(
        TrustedCaCertificates.read({ env: { NODE_EXTRA_CA_CERTS: bundle } })
          .certificates.length,
      );
    }
  });
});
