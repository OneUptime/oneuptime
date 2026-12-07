import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import AcmeCertificateService from "../../../../Server/Services/AcmeCertificateService";
import DashboardDomainService from "../../../../Server/Services/DashboardDomainService";
import FormDomainService from "../../../../Server/Services/FormDomainService";
import StatusPageDomainService from "../../../../Server/Services/StatusPageDomainService";
import LocalFile from "../../../../Server/Utils/LocalFile";
import ServiceUnavailableException from "../../../../Types/Exception/ServiceUnavailableException";
import AcmeWriteCertificatesJob from "../../../../../Nginx/Jobs/AcmeWriteCertificates";
import WriteCustomCertsToDiskJob from "../../../../../Nginx/Jobs/WriteCustomCertsToDisk";
import WriteServerCertToDiskJob from "../../../../../Nginx/Jobs/WriteServerCertToDisk";
import AtomicCertificateWriter from "../../../../../Nginx/Utils/AtomicCertificateWriter";
import CertificateSync, {
  CertificateJob,
} from "../../../../../Nginx/Utils/CertificateSync";
import NginxConfigurator from "../../../../../Nginx/Utils/NginxConfigurator";
import logger from "../../../../Server/Utils/Logger";
import {
  CertificatePair,
  makeCertificatePair,
} from "../../TestingUtils/UploadedCertificates";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * nginx's readiness waits for its TLS certificates' first copy from Postgres
 * to disk, and for nothing after it (CertificateSync). A new pod starts with
 * empty certificate directories and fails every custom domain's TLS
 * handshake until the copy; a pod that has its certificates keeps serving
 * them while Postgres is down or refuses a rotated password, which used to
 * take the whole ingress, and every request to OneUptime, out of its Service.
 */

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

const ALL_JOBS: Array<CertificateJob> = Object.values(CertificateJob);

/*
 * Moves fake time on in steps, letting the promises each step settles run
 * before the next (Jest 28 has no advanceTimersByTimeAsync).
 */
async function advanceTimers(ms: number, stepMs: number = 1000): Promise<void> {
  for (let elapsed: number = 0; elapsed < ms; elapsed += stepMs) {
    jest.advanceTimersByTime(Math.min(stepMs, ms - elapsed));

    for (let tick: number = 0; tick < 10; tick++) {
      await Promise.resolve();
    }
  }
}

async function copyEveryJob(): Promise<void> {
  for (const job of ALL_JOBS) {
    await CertificateSync.run({
      job,
      copy: async (): Promise<boolean> => {
        return true;
      },
    });
  }
}

function readinessError(): unknown {
  try {
    CertificateSync.assertFirstCopyDone();
    return null;
  } catch (err) {
    return err;
  }
}

describe("CertificateSync: nginx's readiness", () => {
  beforeEach(() => {
    jest.useFakeTimers();
    CertificateSync.reset();
  });

  afterEach(() => {
    CertificateSync.reset();
    jest.clearAllTimers();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("is not ready before any certificate job has run", () => {
    expect(readinessError()).toBeInstanceOf(ServiceUnavailableException);
  });

  test("is not ready until every job has copied once, and names what it waits for", async () => {
    await CertificateSync.run({
      job: CertificateJob.PrimaryHost,
      copy: async (): Promise<boolean> => {
        return true;
      },
    });
    await CertificateSync.run({
      job: CertificateJob.LetsEncrypt,
      copy: async (): Promise<boolean> => {
        return true;
      },
    });

    expect(() => {
      return CertificateSync.assertFirstCopyDone();
    }).toThrow(
      "Not ready: copying the custom domains' uploaded certificates from the database to disk.",
    );

    await CertificateSync.run({
      job: CertificateJob.Uploaded,
      copy: async (): Promise<boolean> => {
        return true;
      },
    });

    expect(readinessError()).toBeNull();
  });

  test("stays ready when Postgres refuses every copy after the first, and leaves the retries to the jobs' own ticks", async () => {
    await copyEveryJob();

    for (const job of ALL_JOBS) {
      await expect(
        CertificateSync.run({
          job,
          copy: async (): Promise<boolean> => {
            throw new Error(
              'password authentication failed for user "postgres"',
            );
          },
        }),
      ).rejects.toThrow("password authentication failed");
    }

    expect(readinessError()).toBeNull();
    expect(jest.getTimerCount()).toBe(0);
  });

  test("tries a failed first copy again after FIRST_COPY_RETRY_MS instead of at the job's next tick", async () => {
    const copy: Mock<() => Promise<boolean>> = jest
      .fn<() => Promise<boolean>>()
      .mockRejectedValueOnce(new Error("connection terminated"))
      .mockResolvedValueOnce(false)
      .mockResolvedValue(true);

    // The error still reaches the cron that ran the copy, which logs it.
    await expect(
      CertificateSync.run({ job: CertificateJob.LetsEncrypt, copy }),
    ).rejects.toThrow("connection terminated");
    expect(CertificateSync.hasCopied(CertificateJob.LetsEncrypt)).toBe(false);

    await advanceTimers(CertificateSync.FIRST_COPY_RETRY_MS - 1000);
    expect(copy).toHaveBeenCalledTimes(1);

    // A copy that read nothing (resolved false) is tried again too.
    await advanceTimers(1000);
    expect(copy).toHaveBeenCalledTimes(2);
    expect(CertificateSync.hasCopied(CertificateJob.LetsEncrypt)).toBe(false);

    await advanceTimers(CertificateSync.FIRST_COPY_RETRY_MS);
    expect(copy).toHaveBeenCalledTimes(3);
    expect(CertificateSync.hasCopied(CertificateJob.LetsEncrypt)).toBe(true);

    // Copied: no more retries of its own.
    await advanceTimers(CertificateSync.FIRST_COPY_RETRY_MS * 4);
    expect(copy).toHaveBeenCalledTimes(3);
    expect(jest.getTimerCount()).toBe(0);
  });

  test("stops waiting FIRST_COPY_GRACE_MS after the first copy began, so the ingress always comes up", async () => {
    await CertificateSync.run({
      job: CertificateJob.PrimaryHost,
      copy: async (): Promise<boolean> => {
        return true;
      },
    });
    await CertificateSync.run({
      job: CertificateJob.LetsEncrypt,
      copy: async (): Promise<boolean> => {
        return true;
      },
    });

    const neverCopies: Mock<() => Promise<boolean>> = jest
      .fn<() => Promise<boolean>>()
      .mockResolvedValue(false);

    await CertificateSync.run({
      job: CertificateJob.Uploaded,
      copy: neverCopies,
    });

    await advanceTimers(CertificateSync.FIRST_COPY_GRACE_MS - 1000);
    expect(readinessError()).toBeInstanceOf(ServiceUnavailableException);

    await advanceTimers(1000);
    expect(readinessError()).toBeNull();

    // The job kept trying all along, and keeps trying.
    const copiesSoFar: number = neverCopies.mock.calls.length;
    expect(copiesSoFar).toBeGreaterThanOrEqual(
      CertificateSync.FIRST_COPY_GRACE_MS / CertificateSync.FIRST_COPY_RETRY_MS,
    );
    await advanceTimers(CertificateSync.FIRST_COPY_RETRY_MS);
    expect(neverCopies.mock.calls.length).toBe(copiesSoFar + 1);
  });

  test("does not start the grace period before any job has run, as while the sidecar waits for migrations", async () => {
    await advanceTimers(CertificateSync.FIRST_COPY_GRACE_MS * 2, 60 * 1000);

    expect(readinessError()).toBeInstanceOf(ServiceUnavailableException);
  });

  test("leaves a copy that is still running to finish when another copy of the same job begins", async () => {
    let finishCopy: (copied: boolean) => void = (): void => {};
    const copy: Mock<() => Promise<boolean>> = jest
      .fn<() => Promise<boolean>>()
      .mockImplementation(() => {
        return new Promise<boolean>((resolve: (copied: boolean) => void) => {
          finishCopy = resolve;
        });
      });

    const firstCopy: Promise<void> = CertificateSync.run({
      job: CertificateJob.Uploaded,
      copy,
    });
    await CertificateSync.run({ job: CertificateJob.Uploaded, copy });

    expect(copy).toHaveBeenCalledTimes(1);

    finishCopy(true);
    await firstCopy;

    expect(CertificateSync.hasCopied(CertificateJob.Uploaded)).toBe(true);
  });
});

describe("the certificate jobs report their first copy", () => {
  beforeEach(() => {
    jest.useFakeTimers();
    CertificateSync.reset();
    registeredCrons.length = 0;
  });

  afterEach(() => {
    CertificateSync.reset();
    jest.clearAllTimers();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("WriteCustomCertsToDisk counts only a copy that read every kind of custom domain", async () => {
    jest
      .spyOn(StatusPageDomainService, "findAllBy")
      .mockResolvedValue([] as never);
    const readDashboardDomains: SpyInstance<
      typeof DashboardDomainService.findAllBy
    > = jest
      .spyOn(DashboardDomainService, "findAllBy")
      .mockRejectedValueOnce(new Error("password authentication failed"))
      .mockResolvedValue([] as never);
    jest.spyOn(FormDomainService, "findAllBy").mockResolvedValue([] as never);

    WriteCustomCertsToDiskJob.init();
    await registeredCrons[0]!.runFunction();

    expect(CertificateSync.hasCopied(CertificateJob.Uploaded)).toBe(false);

    await advanceTimers(CertificateSync.FIRST_COPY_RETRY_MS);

    expect(readDashboardDomains).toHaveBeenCalledTimes(2);
    expect(CertificateSync.hasCopied(CertificateJob.Uploaded)).toBe(true);
  });

  test("AcmeWriteCertificates writes the other domains when one cannot be written, and counts the copy", async () => {
    jest
      .spyOn(StatusPageDomainService, "findAllBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(DashboardDomainService, "findAllBy")
      .mockResolvedValue([] as never);
    jest.spyOn(FormDomainService, "findAllBy").mockResolvedValue([] as never);
    jest.spyOn(AcmeCertificateService, "findBy").mockResolvedValue([
      {
        domain: "broken.acme.com",
        certificate: "BROKEN-CERT",
        certificateKey: "BROKEN-KEY",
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

    const written: Array<string> = [];
    jest
      .spyOn(AtomicCertificateWriter, "writeFileIfChanged")
      .mockImplementation(async (data: { filePath: string }) => {
        if (data.filePath.includes("broken.acme.com")) {
          throw new Error("ENOSPC: no space left on device");
        }

        written.push(data.filePath);
        return true;
      });

    AcmeWriteCertificatesJob.init();
    await registeredCrons[0]!.runFunction();

    expect(written).toEqual([
      "/etc/nginx/certs/StatusPageCerts/status.acme.com.crt",
      "/etc/nginx/certs/StatusPageCerts/status.acme.com.key",
    ]);
    expect(CertificateSync.hasCopied(CertificateJob.LetsEncrypt)).toBe(true);
  });

  test("AcmeWriteCertificates does not count a copy that could not read the certificates", async () => {
    jest
      .spyOn(StatusPageDomainService, "findAllBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(DashboardDomainService, "findAllBy")
      .mockResolvedValue([] as never);
    jest.spyOn(FormDomainService, "findAllBy").mockResolvedValue([] as never);
    jest
      .spyOn(AcmeCertificateService, "findBy")
      .mockRejectedValue(new Error("password authentication failed"));

    AcmeWriteCertificatesJob.init();
    await expect(registeredCrons[0]!.runFunction()).rejects.toThrow(
      "password authentication failed",
    );

    expect(CertificateSync.hasCopied(CertificateJob.LetsEncrypt)).toBe(false);
  });

  test("WriteServerCertToDisk counts a copy when the primary host's certificate is not issued yet", async () => {
    jest.spyOn(AcmeCertificateService, "findOneBy").mockResolvedValue(null);

    WriteServerCertToDiskJob.init();
    await registeredCrons[0]!.runFunction();

    expect(CertificateSync.hasCopied(CertificateJob.PrimaryHost)).toBe(true);
  });
});

/*
 * Your own certificate for HOST (#12971): with SSL_CERTIFICATE_FILE and
 * SSL_CERTIFICATE_KEY_FILE set, the database sidecar copies HOST's
 * certificate from those files, as CertificateFetch.js does, and never
 * reads the one Let's Encrypt issued from PostgreSQL.
 */
describe("WriteServerCertToDisk with your own certificate for HOST", () => {
  const SETTINGS: Array<string> = [
    "SSL_CERTIFICATE_FILE",
    "SSL_CERTIFICATE_KEY_FILE",
    "HOST",
  ];
  const saved: Record<string, string | undefined> = {};
  let directory: string = "";
  let good: CertificatePair;
  let other: CertificatePair;

  beforeEach(async () => {
    CertificateSync.reset();
    registeredCrons.length = 0;
    for (const name of SETTINGS) {
      saved[name] = process.env[name];
    }
    good = await makeCertificatePair("oneuptime.acme.com");
    other = await makeCertificatePair("other.acme.com");
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "own-certificate-"));
    fs.writeFileSync(path.join(directory, "host.crt"), good.certificate);
    fs.writeFileSync(path.join(directory, "host.key"), good.privateKey);
    process.env["SSL_CERTIFICATE_FILE"] = path.join(directory, "host.crt");
    process.env["SSL_CERTIFICATE_KEY_FILE"] = path.join(directory, "host.key");
    process.env["HOST"] = "oneuptime.acme.com";
    jest
      .spyOn(LocalFile, "makeDirectory")
      .mockResolvedValue(undefined as never);
  });

  afterEach(() => {
    for (const name of SETTINGS) {
      if (saved[name] === undefined) {
        delete process.env[name];
      } else {
        process.env[name] = saved[name];
      }
    }
    fs.rmSync(directory, { recursive: true, force: true });
    CertificateSync.reset();
    jest.restoreAllMocks();
    (
      NginxConfigurator.ensurePrimarySslConfigured as unknown as Mock<
        () => Promise<void>
      >
    ).mockClear();
  });

  test("copies the pair from its files where nginx serves HOST, and reloads nginx, never reading PostgreSQL", async () => {
    const readPostgres: SpyInstance<typeof AcmeCertificateService.findOneBy> =
      jest.spyOn(AcmeCertificateService, "findOneBy").mockResolvedValue(null);
    const written: Array<{ filePath: string; content: string }> = [];
    jest
      .spyOn(AtomicCertificateWriter, "writeFileIfChanged")
      .mockImplementation(
        async (data: { filePath: string; content: string }) => {
          written.push({ filePath: data.filePath, content: data.content });
          return true;
        },
      );

    WriteServerCertToDiskJob.init();
    await registeredCrons[0]!.runFunction();

    expect(readPostgres).not.toHaveBeenCalled();
    expect(written).toEqual([
      {
        filePath: "/etc/nginx/certs/ServerCerts/oneuptime.acme.com.crt",
        content: good.certificate,
      },
      {
        filePath: "/etc/nginx/certs/ServerCerts/oneuptime.acme.com.key",
        content: good.privateKey,
      },
    ]);
    expect(NginxConfigurator.ensurePrimarySslConfigured).toHaveBeenCalledWith({
      hostname: "oneuptime.acme.com",
      forceReload: true,
    });
    expect(CertificateSync.hasCopied(CertificateJob.PrimaryHost)).toBe(true);
  });

  test("a pair that cannot be served is not copied, and is said once, while nginx keeps what it has", async () => {
    fs.writeFileSync(path.join(directory, "host.key"), other.privateKey);
    const written: SpyInstance<
      typeof AtomicCertificateWriter.writeFileIfChanged
    > = jest
      .spyOn(AtomicCertificateWriter, "writeFileIfChanged")
      .mockResolvedValue(true);
    const errors: SpyInstance<typeof logger.error> = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {}) as never);

    await WriteServerCertToDiskJob.writePrimaryHostCertificate();
    await WriteServerCertToDiskJob.writePrimaryHostCertificate();

    expect(written).not.toHaveBeenCalled();
    expect(NginxConfigurator.ensurePrimarySslConfigured).not.toHaveBeenCalled();
    expect(errors).toHaveBeenCalledTimes(1);
    expect(String(errors.mock.calls[0]![0])).toContain(
      "Not serving your own certificate for HOST: The private key in",
    );
  });
});
