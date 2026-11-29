import StatusPageDomainService from "../../../Server/Services/StatusPageDomainService";
import DashboardDomainService from "../../../Server/Services/DashboardDomainService";
import FormDomainService from "../../../Server/Services/FormDomainService";
import AcmeCertificateService from "../../../Server/Services/AcmeCertificateService";
import LocalFile from "../../../Server/Utils/LocalFile";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import WriteCustomCertsToDiskJob from "../../../../Nginx/Jobs/WriteCustomCertsToDisk";
import AcmeWriteCertificatesJob from "../../../../Nginx/Jobs/AcmeWriteCertificates";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

type CronProps = {
  jobName: string;
  runFunction: () => Promise<void>;
};

const registeredCrons: Array<CronProps> = [];

jest.mock("../../../Server/Utils/BasicCron", () => {
  return {
    __esModule: true,
    default: (props: CronProps): void => {
      registeredCrons.push(props);
    },
  };
});

describe("Nginx certificate sync jobs skip redundant disk writes when PEM bytes are unchanged", () => {
  afterEach(() => {
    registeredCrons.length = 0;
    jest.restoreAllMocks();
  });

  test("WriteCustomCertsToDisk skips LocalFile.write when on-disk cert and key already match", async () => {
    jest
      .spyOn(QueryHelper, "notNull")
      .mockReturnValue({ notNull: true } as never);
    jest.spyOn(StatusPageDomainService, "findAllBy").mockResolvedValue([
      {
        fullDomain: "status.example.com",
        customCertificate: "CERT-PEM-1",
        customCertificateKey: "KEY-PEM-1",
      },
    ] as never);
    jest
      .spyOn(DashboardDomainService, "findAllBy")
      .mockResolvedValue([] as never);
    jest.spyOn(FormDomainService, "findAllBy").mockResolvedValue([] as never);
    jest
      .spyOn(LocalFile, "makeDirectory")
      .mockResolvedValue(undefined as never);

    const disk: Map<string, string> = new Map();
    jest
      .spyOn(LocalFile, "read")
      .mockImplementation(async (filePath: string): Promise<string> => {
        if (!disk.has(filePath)) {
          throw new Error("ENOENT");
        }
        return disk.get(filePath)!;
      });
    const writeSpy: jest.SpiedFunction<typeof LocalFile.write> = jest
      .spyOn(LocalFile, "write")
      .mockImplementation(async (filePath: string, data: string) => {
        disk.set(filePath, data);
      });

    WriteCustomCertsToDiskJob.init();
    await registeredCrons[0]!.runFunction();
    expect(writeSpy).toHaveBeenCalledTimes(2);

    // Second run with identical cert/key must skip disk writes entirely.
    await registeredCrons[0]!.runFunction();
    expect(writeSpy).toHaveBeenCalledTimes(2);
  });

  test("AcmeWriteCertificates hoists makeDirectory and skips LocalFile.write on unchanged certs", async () => {
    jest
      .spyOn(QueryHelper, "notNull")
      .mockReturnValue({ notNull: true } as never);
    jest
      .spyOn(StatusPageDomainService, "findAllBy")
      .mockResolvedValue([] as never);
    jest
      .spyOn(DashboardDomainService, "findAllBy")
      .mockResolvedValue([] as never);
    jest.spyOn(FormDomainService, "findAllBy").mockResolvedValue([] as never);
    jest.spyOn(AcmeCertificateService, "findAllBy").mockResolvedValue([
      {
        domain: "a.example.com",
        certificate: "CERT-A",
        certificateKey: "KEY-A",
      },
      {
        domain: "b.example.com",
        certificate: "CERT-B",
        certificateKey: "KEY-B",
      },
    ] as never);

    const mkdirSpy: jest.SpiedFunction<typeof LocalFile.makeDirectory> = jest
      .spyOn(LocalFile, "makeDirectory")
      .mockResolvedValue(undefined as never);

    const disk: Map<string, string> = new Map();
    jest
      .spyOn(LocalFile, "read")
      .mockImplementation(async (filePath: string): Promise<string> => {
        if (!disk.has(filePath)) {
          throw new Error("ENOENT");
        }
        return disk.get(filePath)!;
      });
    const writeSpy: jest.SpiedFunction<typeof LocalFile.write> = jest
      .spyOn(LocalFile, "write")
      .mockImplementation(async (filePath: string, data: string) => {
        disk.set(filePath, data);
      });

    AcmeWriteCertificatesJob.init();
    await registeredCrons[0]!.runFunction();
    expect(mkdirSpy).toHaveBeenCalledTimes(1);
    expect(writeSpy).toHaveBeenCalledTimes(4);

    // Second run skips all 4 identical writes.
    await registeredCrons[0]!.runFunction();
    expect(writeSpy).toHaveBeenCalledTimes(4);
  });
});
