import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import AcmeCertificate from "../../../../Models/DatabaseModels/AcmeCertificate";
import AcmeCertificateService from "../../../../Server/Services/AcmeCertificateService";
import DashboardDomainService from "../../../../Server/Services/DashboardDomainService";
import FormDomainService from "../../../../Server/Services/FormDomainService";
import StatusPageDomainService from "../../../../Server/Services/StatusPageDomainService";
import LocalFile from "../../../../Server/Utils/LocalFile";
import AcmeWriteCertificatesJob from "../../../../../Nginx/Jobs/AcmeWriteCertificates";
import WriteServerCertToDiskJob from "../../../../../Nginx/Jobs/WriteServerCertToDisk";
import AtomicCertificateWriter, {
  CERTIFICATE_FILE_MODE,
  NGINX_WORKER_USER,
  PRIVATE_KEY_FILE_MODE,
} from "../../../../../Nginx/Utils/AtomicCertificateWriter";
import NginxConfigurator from "../../../../../Nginx/Utils/NginxConfigurator";
import NginxHealthCheck from "../../../../../Nginx/Utils/NginxHealthCheck";

type CronProps = {
  jobName: string;
  runFunction: () => Promise<void>;
};

const registeredCrons: Array<CronProps> = [];

jest.mock("../../../../Server/Utils/BasicCron", () => {
  return {
    __esModule: true,
    default: (props: CronProps): void => {
      registeredCrons.push(props);
    },
  };
});

jest.mock("../../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    __esModule: true,
    ProvisionSsl: true,
    Host: "oneuptime.acme.com",
  };
});

jest.mock("../../../../../Nginx/Utils/NginxConfigurator", () => {
  return {
    __esModule: true,
    default: {
      ensurePrimarySslConfigured: jest.fn(async (): Promise<void> => {}),
    },
  };
});

describe("NginxHealthCheck.checkLocalNginxReady", () => {
  let tempDir: string;

  beforeEach(() => {
    tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "nginx-health-"));
  });

  afterEach(() => {
    fs.rmSync(tempDir, { recursive: true, force: true });
    jest.restoreAllMocks();
  });

  test("succeeds when PID file does not exist (dev / standalone sidecar)", async () => {
    await expect(
      NginxHealthCheck.checkLocalNginxReady({
        pidFilePath: path.join(tempDir, "missing.pid"),
      }),
    ).resolves.toBeUndefined();
  });

  test("succeeds when PID file holds a live process PID", async () => {
    const pidFile: string = path.join(tempDir, "nginx.pid");
    fs.writeFileSync(pidFile, `${process.pid}\n`, "utf8");

    const signals: Array<[number, number]> = [];
    await expect(
      NginxHealthCheck.checkLocalNginxReady({
        pidFilePath: pidFile,
        signalProcess: (pid: number, signal: number): void => {
          signals.push([pid, signal]);
        },
      }),
    ).resolves.toBeUndefined();

    expect(signals).toEqual([[process.pid, 0]]);
  });

  test("succeeds when signal 0 returns EPERM (process alive under another UID)", async () => {
    const pidFile: string = path.join(tempDir, "nginx.pid");
    fs.writeFileSync(pidFile, "12345\n", "utf8");

    await expect(
      NginxHealthCheck.checkLocalNginxReady({
        pidFilePath: pidFile,
        signalProcess: (): void => {
          const err: NodeJS.ErrnoException = new Error("not permitted");
          err.code = "EPERM";
          throw err;
        },
      }),
    ).resolves.toBeUndefined();
  });

  test("throws when nginx master PID is dead (ESRCH)", async () => {
    const pidFile: string = path.join(tempDir, "nginx.pid");
    fs.writeFileSync(pidFile, "999999\n", "utf8");

    await expect(
      NginxHealthCheck.checkLocalNginxReady({
        pidFilePath: pidFile,
        signalProcess: (): void => {
          const err: NodeJS.ErrnoException = new Error("no such process");
          err.code = "ESRCH";
          throw err;
        },
      }),
    ).rejects.toThrow("Nginx master process (PID 999999) is not running");
  });

  test("throws on malformed or zero PID file contents", async () => {
    const pidFile: string = path.join(tempDir, "nginx.pid");

    for (const content of ["", "not-a-pid\n", "0\n", "-5\n"]) {
      fs.writeFileSync(pidFile, content, "utf8");
      await expect(
        NginxHealthCheck.checkLocalNginxReady({ pidFilePath: pidFile }),
      ).rejects.toThrow("Invalid nginx");
    }
  });
});

describe("Atomic TLS certificate and key writes with 0600 key permissions", () => {
  let tempDir: string;

  beforeEach(() => {
    tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "nginx-certs-atomic-"));
    registeredCrons.length = 0;
  });

  afterEach(() => {
    fs.rmSync(tempDir, { recursive: true, force: true });
    jest.restoreAllMocks();
  });

  test("writes .crt with 0644 and .key with exact 0600 permissions atomically, leaving no temp files behind", async () => {
    const certPath: string = path.join(tempDir, "status.example.com.crt");
    const keyPath: string = path.join(tempDir, "status.example.com.key");

    const wroteCert: boolean = await AtomicCertificateWriter.writeFileIfChanged(
      {
        filePath: certPath,
        content:
          "-----BEGIN CERTIFICATE-----\nCERT-V1\n-----END CERTIFICATE-----",
        isPrivateKey: false,
      },
    );
    const wroteKey: boolean = await AtomicCertificateWriter.writeFileIfChanged({
      filePath: keyPath,
      content: "-----BEGIN PRIVATE KEY-----\nKEY-V1\n-----END PRIVATE KEY-----",
      isPrivateKey: true,
    });

    expect(wroteCert).toBe(true);
    expect(wroteKey).toBe(true);
    expect(fs.readFileSync(certPath, "utf8")).toContain("CERT-V1");
    expect(fs.readFileSync(keyPath, "utf8")).toContain("KEY-V1");

    const certStat: fs.Stats = fs.statSync(certPath);
    const keyStat: fs.Stats = fs.statSync(keyPath);
    expect(certStat.mode & 0o777).toBe(CERTIFICATE_FILE_MODE);
    expect(keyStat.mode & 0o777).toBe(PRIVATE_KEY_FILE_MODE);

    // No sibling .tmp files remain in the directory.
    expect(fs.readdirSync(tempDir).sort()).toEqual([
      "status.example.com.crt",
      "status.example.com.key",
    ]);

    // Rotation replaces the file atomically (new inode) and preserves 0600.
    const previousKeyIno: number = keyStat.ino;
    const rotatedKey: boolean =
      await AtomicCertificateWriter.writeFileIfChanged({
        filePath: keyPath,
        content:
          "-----BEGIN PRIVATE KEY-----\nKEY-V2\n-----END PRIVATE KEY-----",
        isPrivateKey: true,
      });

    expect(rotatedKey).toBe(true);
    expect(fs.readFileSync(keyPath, "utf8")).toContain("KEY-V2");
    const rotatedKeyStat: fs.Stats = fs.statSync(keyPath);
    expect(rotatedKeyStat.mode & 0o777).toBe(PRIVATE_KEY_FILE_MODE);
    expect(rotatedKeyStat.ino).not.toBe(previousKeyIno);
    expect(fs.readdirSync(tempDir).sort()).toEqual([
      "status.example.com.crt",
      "status.example.com.key",
    ]);
  });

  test("tightens permissions of a pre-existing 0644 key file to 0600 even when PEM bytes are unchanged", async () => {
    const keyPath: string = path.join(tempDir, "legacy.example.com.key");
    const keyContent: string =
      "-----BEGIN PRIVATE KEY-----\nEXISTING\n-----END PRIVATE KEY-----";

    fs.writeFileSync(keyPath, keyContent, { mode: 0o644 });
    fs.chmodSync(keyPath, 0o644);
    expect(fs.statSync(keyPath).mode & 0o777).toBe(0o644);

    const wrote: boolean = await AtomicCertificateWriter.writeFileIfChanged({
      filePath: keyPath,
      content: keyContent,
      isPrivateKey: true,
    });

    expect(wrote).toBe(false);
    expect(fs.statSync(keyPath).mode & 0o777).toBe(PRIVATE_KEY_FILE_MODE);
  });

  test("cleans up the temporary sibling file if atomic rename fails", async () => {
    const targetDir: string = path.join(tempDir, "not-a-file");
    fs.mkdirSync(targetDir);

    // Renaming a file over an existing directory fails with EISDIR/ENOTEMPTY.
    await expect(
      LocalFile.writeAtomically(targetDir, "data", { mode: 0o600 }),
    ).rejects.toThrow();

    expect(fs.readdirSync(tempDir)).toEqual(["not-a-file"]);
  });

  test("AcmeWriteCertificates skips internal ACME sentinel rows and writes real certs atomically with 0600 keys", async () => {
    jest
      .spyOn(StatusPageDomainService, "findAllBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(DashboardDomainService, "findAllBy")
      .mockResolvedValue([] as never);
    jest.spyOn(FormDomainService, "findAllBy").mockResolvedValue([] as never);
    jest.spyOn(AcmeCertificateService, "findAllBy").mockResolvedValue([
      {
        domain: AcmeCertificate.ACME_ACCOUNT_KEY_RECORD_DOMAIN,
        certificate: "ACME_ACCOUNT_KEY",
        certificateKey: "ACCOUNT-KEY-SECRET",
      },
      {
        domain: "status.acme.com",
        certificate: "CERT-PEM",
        certificateKey: "KEY-PEM",
      },
    ] as never);
    jest
      .spyOn(LocalFile, "makeDirectory")
      .mockResolvedValue(undefined as never);
    jest.spyOn(LocalFile, "read").mockRejectedValue(new Error("ENOENT"));

    const writeCalls: Array<{
      filePath: string;
      content: string;
      options: unknown;
    }> = [];
    jest.spyOn(LocalFile, "write").mockImplementation((async (
      filePath: string,
      content: string,
      options?: unknown,
    ): Promise<void> => {
      writeCalls.push({ filePath, content, options });
    }) as never);

    AcmeWriteCertificatesJob.init();
    await registeredCrons[0]!.runFunction();

    expect(writeCalls).toEqual([
      {
        filePath: "/etc/nginx/certs/StatusPageCerts/status.acme.com.crt",
        content: "CERT-PEM",
        options: {
          atomic: true,
          mode: CERTIFICATE_FILE_MODE,
          ownerUser: undefined,
        },
      },
      {
        filePath: "/etc/nginx/certs/StatusPageCerts/status.acme.com.key",
        content: "KEY-PEM",
        options: {
          atomic: true,
          mode: PRIVATE_KEY_FILE_MODE,
          ownerUser: NGINX_WORKER_USER,
        },
      },
    ]);
  });

  test("WriteServerCertToDisk writes primary cert and key atomically with 0600 key permissions", async () => {
    jest.spyOn(AcmeCertificateService, "findOneBy").mockResolvedValue({
      certificate: "PRIMARY-CERT",
      certificateKey: "PRIMARY-KEY",
    } as never);
    jest
      .spyOn(LocalFile, "makeDirectory")
      .mockResolvedValue(undefined as never);
    jest.spyOn(LocalFile, "doesFileExist").mockResolvedValue(false);

    const writeCalls: Array<{
      filePath: string;
      content: string;
      options: unknown;
    }> = [];
    jest.spyOn(LocalFile, "write").mockImplementation((async (
      filePath: string,
      content: string,
      options?: unknown,
    ): Promise<void> => {
      writeCalls.push({ filePath, content, options });
    }) as never);

    WriteServerCertToDiskJob.init();
    await registeredCrons[0]!.runFunction();

    expect(writeCalls).toEqual([
      {
        filePath: "/etc/nginx/certs/ServerCerts/oneuptime.acme.com.crt",
        content: "PRIMARY-CERT",
        options: {
          atomic: true,
          mode: CERTIFICATE_FILE_MODE,
          ownerUser: undefined,
        },
      },
      {
        filePath: "/etc/nginx/certs/ServerCerts/oneuptime.acme.com.key",
        content: "PRIMARY-KEY",
        options: {
          atomic: true,
          mode: PRIVATE_KEY_FILE_MODE,
          ownerUser: NGINX_WORKER_USER,
        },
      },
    ]);
    expect(NginxConfigurator.ensurePrimarySslConfigured).toHaveBeenCalledWith({
      hostname: "oneuptime.acme.com",
      forceReload: true,
    });
  });
});
