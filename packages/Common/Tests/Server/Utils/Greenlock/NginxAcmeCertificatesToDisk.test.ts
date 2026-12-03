/**
 * nginx's AcmeWriteCertificates job writes every Let's Encrypt certificate
 * to the directory nginx serves custom domains from, one file per name.
 *
 * WriteCustomCertsToDisk writes the certificates customers upload into the
 * same files. A domain that switched from Let's Encrypt to an uploaded
 * certificate still has its old Let's Encrypt row, and if both jobs write
 * that name they overwrite each other every 15 minutes: the domain serves
 * whichever ran last. These pin that the uploaded certificate wins - the
 * Let's Encrypt writer leaves those names alone - for status page, dashboard
 * and form domains alike.
 *
 * The job module from packages/Nginx runs for real; the cron, the file
 * system and the tables are replaced.
 */

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AcmeCertificateService from "../../../../Server/Services/AcmeCertificateService";
import StatusPageDomainService from "../../../../Server/Services/StatusPageDomainService";
import DashboardDomainService from "../../../../Server/Services/DashboardDomainService";
import FormDomainService from "../../../../Server/Services/FormDomainService";
import LocalFile from "../../../../Server/Utils/LocalFile";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import AcmeWriteCertificatesJob, {
  ACME_CERTIFICATES_PER_BATCH,
} from "../../../../../Nginx/Jobs/AcmeWriteCertificates";
import { FindOperator } from "typeorm";

type CronProps = {
  jobName: string;
  options: { schedule: string; runOnStartup: boolean };
  runFunction: () => Promise<void>;
};

const mockRegisteredCrons: Array<CronProps> = [];

// Hoisted above the imports; the job reads the cron only when init() runs.
jest.mock("../../../../Server/Utils/BasicCron", () => {
  return {
    __esModule: true,
    default: (props: CronProps): void => {
      mockRegisteredCrons.push(props);
    },
  };
});

const CERTS_DIRECTORY: string = "/etc/nginx/certs/StatusPageCerts";

const NOT_NULL: { notNull: true } = { notNull: true };

type FindAllByCall = {
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  props: Record<string, unknown>;
};

type CertificateRead = FindAllByCall & {
  sort: Record<string, unknown>;
  skip: number;
  limit: number;
};

type Harness = {
  files: Map<string, string>;
  uploadQueries: Array<FindAllByCall>;
  certificateReads: Array<CertificateRead>;
};

// The n-th certificate's id: the ids sort as the certificates are numbered.
function idOf(index: number): string {
  return `00000000-0000-4000-8000-${index.toString().padStart(12, "0")}`;
}

// The id a keyset read starts past: the value of its condition on `_id`.
function pastIdOf(read: CertificateRead): string | undefined {
  const condition: FindOperator<unknown> | undefined = read.query["_id"] as
    | FindOperator<unknown>
    | undefined;

  if (!condition) {
    return undefined;
  }

  const parameters: Array<unknown> = Object.values(
    condition.objectLiteralParameters || {},
  );

  expect(parameters).toHaveLength(1);

  return String(parameters[0]);
}

function letsEncrypt(domain: string): {
  domain: string;
  certificate: string;
  certificateKey: string;
} {
  return {
    domain: domain,
    certificate: `lets-encrypt certificate for ${domain}`,
    certificateKey: `lets-encrypt key for ${domain}`,
  };
}

function setUp(data: {
  acmeDomains: Array<string>;
  statusPageUploads: Array<string> | Error;
  dashboardUploads: Array<string> | Error;
  // A form's own domains (FormDomain); none unless a test names some.
  formUploads?: Array<string> | Error | undefined;
}): Harness {
  const harness: Harness = {
    files: new Map<string, string>(),
    uploadQueries: [],
    certificateReads: [],
  };

  jest.spyOn(QueryHelper, "notNull").mockReturnValue(NOT_NULL as never);

  // The table: read past the id a read names, in the order of the ids.
  const certificates: Array<{ _id: string; domain: string }> =
    data.acmeDomains.map((domain: string, index: number) => {
      return { _id: idOf(index), ...letsEncrypt(domain) };
    });

  jest.spyOn(AcmeCertificateService, "findBy").mockImplementation((async (
    read: CertificateRead,
  ): Promise<Array<{ _id: string; domain: string }>> => {
    harness.certificateReads.push(read);

    const pastId: string | undefined = pastIdOf(read);

    return certificates
      .filter((certificate: { _id: string }) => {
        return pastId === undefined || certificate._id > pastId;
      })
      .slice(read.skip, read.skip + read.limit);
  }) as never);

  const answer: (
    uploads: Array<string> | Error,
  ) => (call: FindAllByCall) => Promise<Array<{ fullDomain: string }>> = (
    uploads: Array<string> | Error,
  ) => {
    return async (
      call: FindAllByCall,
    ): Promise<Array<{ fullDomain: string }>> => {
      harness.uploadQueries.push(call);

      if (uploads instanceof Error) {
        throw uploads;
      }

      return uploads.map((fullDomain: string) => {
        return { fullDomain: fullDomain };
      });
    };
  };

  jest
    .spyOn(StatusPageDomainService, "findAllBy")
    .mockImplementation(answer(data.statusPageUploads) as never);

  jest
    .spyOn(DashboardDomainService, "findAllBy")
    .mockImplementation(answer(data.dashboardUploads) as never);

  jest
    .spyOn(FormDomainService, "findAllBy")
    .mockImplementation(answer(data.formUploads || []) as never);

  jest.spyOn(LocalFile, "makeDirectory").mockResolvedValue(undefined as never);

  jest.spyOn(LocalFile, "write").mockImplementation((async (
    filePath: string,
    content: string,
  ): Promise<void> => {
    harness.files.set(filePath, content);
  }) as never);

  return harness;
}

async function runJob(): Promise<void> {
  mockRegisteredCrons.length = 0;
  AcmeWriteCertificatesJob.init();

  expect(mockRegisteredCrons).toHaveLength(1);
  await mockRegisteredCrons[0]!.runFunction();
}

function writtenDomains(harness: Harness): Array<string> {
  return [
    ...new Set(
      [...harness.files.keys()].map((filePath: string) => {
        return filePath
          .slice(CERTS_DIRECTORY.length + 1)
          .replace(/\.(crt|key)$/, "");
      }),
    ),
  ].sort();
}

describe("nginx AcmeWriteCertificates", () => {
  beforeEach(() => {
    mockRegisteredCrons.length = 0;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("writes every Let's Encrypt certificate when no domain has uploaded one", async () => {
    const harness: Harness = setUp({
      acmeDomains: ["status.acme.com", "dash.acme.com"],
      statusPageUploads: [],
      dashboardUploads: [],
    });

    await runJob();

    expect(writtenDomains(harness)).toEqual([
      "dash.acme.com",
      "status.acme.com",
    ]);
    expect(harness.files.get(`${CERTS_DIRECTORY}/dash.acme.com.crt`)).toBe(
      letsEncrypt("dash.acme.com").certificate,
    );
  });

  test("leaves alone a name whose status page or dashboard domain serves an uploaded certificate", async () => {
    const harness: Harness = setUp({
      acmeDomains: [
        "status.acme.com",
        "uploaded-status.acme.com",
        "dash.acme.com",
        "uploaded-dash.acme.com",
      ],
      statusPageUploads: ["uploaded-status.acme.com"],
      dashboardUploads: ["Uploaded-Dash.Acme.com "],
    });

    await runJob();

    expect(writtenDomains(harness)).toEqual([
      "dash.acme.com",
      "status.acme.com",
    ]);
  });

  test("leaves alone a name whose form domain serves an uploaded certificate", async () => {
    const harness: Harness = setUp({
      acmeDomains: ["report.acme.com", "uploaded-report.acme.com"],
      statusPageUploads: [],
      dashboardUploads: [],
      formUploads: [" Uploaded-Report.acme.com"],
    });

    await runJob();

    expect(writtenDomains(harness)).toEqual(["report.acme.com"]);
  });

  test("asks the three tables only for domains with an uploaded certificate and key, as root", async () => {
    const harness: Harness = setUp({
      acmeDomains: [],
      statusPageUploads: [],
      dashboardUploads: [],
    });

    await runJob();

    expect(harness.uploadQueries).toHaveLength(3);

    for (const query of harness.uploadQueries) {
      expect(query.query).toEqual({
        isCustomCertificate: true,
        customCertificate: NOT_NULL,
        customCertificateKey: NOT_NULL,
      });
      expect(query.select).toEqual({ fullDomain: true });
      expect(query.props).toEqual({ isRoot: true });
    }
  });

  /*
   * Each row is a certificate chain and its key: the job holds one batch of
   * them at a time, read past the last id of the batch before (#12192).
   */
  test("reads the certificates a batch at a time, past the last id, and writes every one", async () => {
    const domains: Array<string> = Array.from(
      { length: ACME_CERTIFICATES_PER_BATCH * 2 + 7 },
      (_value: unknown, index: number) => {
        return `domain-${index}.acme.com`;
      },
    );

    const harness: Harness = setUp({
      acmeDomains: domains,
      statusPageUploads: ["domain-3.acme.com"],
      dashboardUploads: [],
    });

    await runJob();

    expect(writtenDomains(harness)).toEqual(
      domains
        .filter((domain: string) => {
          return domain !== "domain-3.acme.com";
        })
        .sort(),
    );

    expect(
      harness.certificateReads.map((read: CertificateRead) => {
        return pastIdOf(read);
      }),
    ).toEqual([
      undefined,
      idOf(ACME_CERTIFICATES_PER_BATCH - 1),
      idOf(ACME_CERTIFICATES_PER_BATCH * 2 - 1),
    ]);

    for (const read of harness.certificateReads) {
      expect(read.limit).toBe(ACME_CERTIFICATES_PER_BATCH);
      expect(read.skip).toBe(0);
      expect(read.sort).toEqual({ _id: SortOrder.Ascending });
      expect(read.select).toEqual({
        domain: true,
        certificate: true,
        certificateKey: true,
        _id: true,
      });
      expect(read.props).toEqual({ isRoot: true });
    }
  });

  test("reads no further than the last batch when the certificates fill whole batches", async () => {
    const domains: Array<string> = Array.from(
      { length: ACME_CERTIFICATES_PER_BATCH },
      (_value: unknown, index: number) => {
        return `domain-${index}.acme.com`;
      },
    );

    const harness: Harness = setUp({
      acmeDomains: domains,
      statusPageUploads: [],
      dashboardUploads: [],
    });

    await runJob();

    expect(writtenDomains(harness)).toHaveLength(ACME_CERTIFICATES_PER_BATCH);

    // The second read finds nothing past the last id, and the job stops.
    expect(
      harness.certificateReads.map((read: CertificateRead) => {
        return pastIdOf(read);
      }),
    ).toEqual([undefined, idOf(ACME_CERTIFICATES_PER_BATCH - 1)]);
  });

  /*
   * Not knowing which names are uploaded must not leave every custom domain
   * without a certificate: the job writes everything, as it did before.
   */
  test("when the uploaded-certificate domains cannot be read, every Let's Encrypt certificate is still written", async () => {
    const harness: Harness = setUp({
      acmeDomains: ["status.acme.com", "dash.acme.com"],
      statusPageUploads: ["status.acme.com"],
      dashboardUploads: new Error("dashboard table unavailable"),
    });

    await expect(runJob()).resolves.toBeUndefined();

    expect(writtenDomains(harness)).toEqual([
      "dash.acme.com",
      "status.acme.com",
    ]);
  });
});
