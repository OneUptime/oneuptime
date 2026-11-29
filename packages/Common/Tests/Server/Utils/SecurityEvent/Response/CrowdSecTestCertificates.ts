import { execFileSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * THE CERTIFICATES OF A CROWDSEC LOCAL API BEHIND AN ORGANIZATION'S OWN CA,
 * AND OF ITS MACHINES (#11517), made with openssl when a suite starts, as
 * SelfSignedHttpsFixture makes its own: a checked-in certificate valid today
 * is an expired one next year.
 *
 *   ca             the organization's CA: it signs the Local API's
 *                  certificate (api.server.tls.cert_file) and its machines'
 *                  (api.server.tls.ca_cert_path);
 *   server         the Local API's, for `host` and 127.0.0.1;
 *   otherHost      one the CA signed for another name;
 *   agent          a machine's client certificate, OU agent-ou (LAPI's
 *                  agents_allowed_ou), CN oneuptime;
 *   bouncerOu      one of OU bouncer-ou, which LAPI keeps for bouncers;
 *   otherCa        another organization's CA, and otherAgent, a machine's
 *                  certificate it signed;
 *   encryptedKey   the agent's key behind a passphrase;
 *   strangerKey    a key that is no certificate's here.
 */

export interface TestPair {
  certificate: string;
  key: string;
}

export interface CrowdSecTestCertificates {
  host: string;
  ca: string;
  server: TestPair;
  otherHost: TestPair;
  agent: TestPair;
  bouncerOu: TestPair;
  otherCa: string;
  otherAgent: TestPair;
  encryptedKey: string;
  strangerKey: string;
  workDir: string;
}

const NEW_KEY: Array<string> = [
  "-newkey",
  "ec",
  "-pkeyopt",
  "ec_paramgen_curve:prime256v1",
  "-nodes",
];

function openssl(args: Array<string>, cwd: string): void {
  execFileSync("openssl", args, { cwd, stdio: "pipe" });
}

function read(workDir: string, name: string): string {
  return fs.readFileSync(path.join(workDir, name), "utf8");
}

function makeCa(workDir: string, name: string, subject: string): void {
  openssl(
    [
      "req",
      "-x509",
      ...NEW_KEY,
      "-keyout",
      `${name}.key`,
      "-out",
      `${name}.crt`,
      "-days",
      "2",
      "-subj",
      subject,
    ],
    workDir,
  );
}

function makeSigned(data: {
  workDir: string;
  name: string;
  ca: string;
  subject: string;
  extensions: string;
}): TestPair {
  openssl(
    [
      "req",
      ...NEW_KEY,
      "-keyout",
      `${data.name}.key`,
      "-out",
      `${data.name}.csr`,
      "-subj",
      data.subject,
    ],
    data.workDir,
  );
  fs.writeFileSync(
    path.join(data.workDir, `${data.name}.ext`),
    data.extensions,
  );
  openssl(
    [
      "x509",
      "-req",
      "-in",
      `${data.name}.csr`,
      "-CA",
      `${data.ca}.crt`,
      "-CAkey",
      `${data.ca}.key`,
      "-CAcreateserial",
      "-out",
      `${data.name}.crt`,
      "-days",
      "2",
      "-extfile",
      `${data.name}.ext`,
    ],
    data.workDir,
  );

  return {
    certificate: read(data.workDir, `${data.name}.crt`),
    key: read(data.workDir, `${data.name}.key`),
  };
}

const CLIENT_EXTENSIONS: string =
  "basicConstraints=CA:FALSE\nextendedKeyUsage=clientAuth\n";

export function generateCrowdSecTestCertificates(
  host: string,
): CrowdSecTestCertificates {
  const workDir: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-crowdsec-tls-"),
  );

  makeCa(workDir, "ca", "/CN=OneUptime CrowdSec Test CA");
  makeCa(workDir, "other-ca", "/CN=Another Organization CA");

  const server: TestPair = makeSigned({
    workDir,
    name: "server",
    ca: "ca",
    subject: `/CN=${host}`,
    extensions: `subjectAltName=DNS:${host},IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n`,
  });
  const otherHost: TestPair = makeSigned({
    workDir,
    name: "other-host",
    ca: "ca",
    subject: "/CN=somewhere-else.example.test",
    extensions:
      "subjectAltName=DNS:somewhere-else.example.test\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n",
  });
  const agent: TestPair = makeSigned({
    workDir,
    name: "agent",
    ca: "ca",
    subject: "/OU=agent-ou/CN=oneuptime",
    extensions: CLIENT_EXTENSIONS,
  });
  const bouncerOu: TestPair = makeSigned({
    workDir,
    name: "bouncer-ou",
    ca: "ca",
    subject: "/OU=bouncer-ou/CN=oneuptime",
    extensions: CLIENT_EXTENSIONS,
  });
  const otherAgent: TestPair = makeSigned({
    workDir,
    name: "other-agent",
    ca: "other-ca",
    subject: "/OU=agent-ou/CN=oneuptime",
    extensions: CLIENT_EXTENSIONS,
  });

  // The agent's key behind a passphrase, as `openssl pkey -aes256` writes it.
  openssl(
    [
      "pkey",
      "-in",
      "agent.key",
      "-aes256",
      "-passout",
      "pass:a-passphrase",
      "-out",
      "agent-encrypted.key",
    ],
    workDir,
  );
  openssl(
    [
      "genpkey",
      "-algorithm",
      "EC",
      "-pkeyopt",
      "ec_paramgen_curve:prime256v1",
      "-out",
      "stranger.key",
    ],
    workDir,
  );

  return {
    host,
    ca: read(workDir, "ca.crt"),
    server,
    otherHost,
    agent,
    bouncerOu,
    otherCa: read(workDir, "other-ca.crt"),
    otherAgent,
    encryptedKey: read(workDir, "agent-encrypted.key"),
    strangerKey: read(workDir, "stranger.key"),
    workDir,
  };
}

export function removeCrowdSecTestCertificates(
  certificates: CrowdSecTestCertificates | undefined,
): void {
  if (certificates) {
    fs.rmSync(certificates.workDir, { recursive: true, force: true });
  }
}
