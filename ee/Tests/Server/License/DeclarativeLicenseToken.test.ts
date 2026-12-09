import {
  DeclarativeLicenseTokenRead,
  ENTERPRISE_LICENSE_TOKEN_ENV,
  ENTERPRISE_LICENSE_TOKEN_FILE_ENV,
  isDeclarativeLicenseTokenConfigured,
  readDeclarativeLicenseToken,
} from "../../../Server/License/DeclarativeLicenseToken";
import LicenseClient from "../../../Server/License/LicenseClient";
import LicenseInputsUtil, {
  LicenseInputs,
} from "../../../Server/License/LicenseInputs";
import { LicenseProvider } from "../../../Server/License/LicenseProvider";
import { LICENSE_INPUTS_CACHE_TTL_IN_MS } from "../../../Server/License/LicenseSettings";
import LicenseStore from "../../../Server/License/LicenseStore";
import LicenseToken, {
  classifyLicenseToken,
  LicenseTokenClaims,
  LicenseTokenClassification,
} from "../../../Server/License/LicenseToken";
import { setTrustedLicenseKeysForTests } from "../../../Server/License/TrustedLicenseKeys";
import EnterpriseLicenseOfflineTokenAPI from "../../../Server/LicenseServer/EnterpriseLicenseOfflineTokenAPI";
import LicenseSigner, {
  LicenseTokenSubject,
} from "../../../Server/LicenseServer/LicenseSigner";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import GlobalConfigAPI from "Common/Server/API/GlobalConfigAPI";
import { EnterpriseLicenseSnapshot } from "Common/Server/Enterprise/EnterpriseLicenseSnapshot";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  DAY_IN_MS,
  generateEd25519,
  KeyPair,
  signLicense,
  trustedEntryFor,
} from "./Helpers/LicenseTestKit";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";

const SIGNING_KEY: KeyPair = generateEd25519();
const UNTRUSTED_KEY: KeyPair = generateEd25519();
const INSTANCE_ID: string = "0b6d8f7e-1c2a-4e3b-9d4f-5a6b7c8d9e0f";
const OTHER_INSTANCE_ID: string = "11111111-2222-4333-8444-555555555555";
const NOW: Date = new Date("2026-06-01T12:00:00.000Z");

const makeTempDir: () => string = (): string => {
  return fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-license-test-"));
};

const makeGlobalConfig: (overrides?: Partial<GlobalConfig>) => GlobalConfig = (
  overrides: Partial<GlobalConfig> = {},
): GlobalConfig => {
  const config: GlobalConfig = new GlobalConfig();
  config.id = ObjectID.getZeroObjectID();
  config.instanceId = new ObjectID(INSTANCE_ID);
  config.enterpriseEditionFirstSeenAt = new Date(NOW.getTime() - 3 * DAY_IN_MS);

  return Object.assign(config, overrides);
};

describe("Declarative GitOps offline Enterprise license injection", () => {
  const tempDirs: Array<string> = [];
  let savedTokenEnv: string | undefined;
  let savedTokenFileEnv: string | undefined;

  beforeEach(() => {
    savedTokenEnv = process.env[ENTERPRISE_LICENSE_TOKEN_ENV];
    savedTokenFileEnv = process.env[ENTERPRISE_LICENSE_TOKEN_FILE_ENV];
    delete process.env[ENTERPRISE_LICENSE_TOKEN_ENV];
    delete process.env[ENTERPRISE_LICENSE_TOKEN_FILE_ENV];
    setTrustedLicenseKeysForTests([trustedEntryFor(SIGNING_KEY)]);
  });

  afterEach(() => {
    setTrustedLicenseKeysForTests(null);
    jest.restoreAllMocks();

    if (savedTokenEnv === undefined) {
      delete process.env[ENTERPRISE_LICENSE_TOKEN_ENV];
    } else {
      process.env[ENTERPRISE_LICENSE_TOKEN_ENV] = savedTokenEnv;
    }

    if (savedTokenFileEnv === undefined) {
      delete process.env[ENTERPRISE_LICENSE_TOKEN_FILE_ENV];
    } else {
      process.env[ENTERPRISE_LICENSE_TOKEN_FILE_ENV] = savedTokenFileEnv;
    }

    while (tempDirs.length > 0) {
      const dir: string | undefined = tempDirs.pop();
      if (dir) {
        fs.rmSync(dir, { recursive: true, force: true });
      }
    }
  });

  describe("readDeclarativeLicenseToken & isDeclarativeLicenseTokenConfigured", () => {
    it("returns null when neither env var is configured or both are blank", () => {
      expect(readDeclarativeLicenseToken({})).toBeNull();
      expect(
        readDeclarativeLicenseToken({
          [ENTERPRISE_LICENSE_TOKEN_ENV]: "   ",
          [ENTERPRISE_LICENSE_TOKEN_FILE_ENV]: " \n ",
        }),
      ).toBeNull();
      expect(isDeclarativeLicenseTokenConfigured({})).toBe(false);
    });

    it("reads ENTERPRISE_LICENSE_TOKEN and trims whitespace/newlines", () => {
      const token: string = signLicense(SIGNING_KEY, {
        instanceId: INSTANCE_ID,
      });

      const result: DeclarativeLicenseTokenRead | null =
        readDeclarativeLicenseToken({
          [ENTERPRISE_LICENSE_TOKEN_ENV]: `  ${token}\n  `,
        });

      expect(result).toEqual({
        source: "env",
        token,
      });
      expect(
        isDeclarativeLicenseTokenConfigured({
          [ENTERPRISE_LICENSE_TOKEN_ENV]: token,
        }),
      ).toBe(true);
    });

    it("reads ENTERPRISE_LICENSE_TOKEN_FILE from disk and gives it precedence over ENTERPRISE_LICENSE_TOKEN", () => {
      const dir: string = makeTempDir();
      tempDirs.push(dir);
      const tokenFile: string = path.join(dir, "token");

      const fileToken: string = signLicense(SIGNING_KEY, {
        instanceId: INSTANCE_ID,
        companyName: "From Secret File",
      });
      const envToken: string = signLicense(SIGNING_KEY, {
        instanceId: INSTANCE_ID,
        companyName: "From Env Var",
      });

      fs.writeFileSync(tokenFile, `${fileToken}\n`, "utf8");

      const result: DeclarativeLicenseTokenRead | null =
        readDeclarativeLicenseToken({
          [ENTERPRISE_LICENSE_TOKEN_FILE_ENV]: tokenFile,
          [ENTERPRISE_LICENSE_TOKEN_ENV]: envToken,
        });

      expect(result).toEqual({
        source: "file",
        token: fileToken,
        filePath: tokenFile,
      });
    });

    it("fails closed with a safe readError when ENTERPRISE_LICENSE_TOKEN_FILE is missing or empty without leaking content", () => {
      const dir: string = makeTempDir();
      tempDirs.push(dir);
      const missingPath: string = path.join(dir, "does-not-exist");

      const missingResult: DeclarativeLicenseTokenRead | null =
        readDeclarativeLicenseToken({
          [ENTERPRISE_LICENSE_TOKEN_FILE_ENV]: missingPath,
        });

      expect(missingResult?.source).toBe("file");
      expect(missingResult?.token).toBeNull();
      expect(missingResult?.readError).toContain("ENTERPRISE_LICENSE_TOKEN_FILE");
      expect(missingResult?.readError).toContain("ENOENT");

      const emptyFile: string = path.join(dir, "empty");
      fs.writeFileSync(emptyFile, "   \n\t  ", "utf8");

      const emptyResult: DeclarativeLicenseTokenRead | null =
        readDeclarativeLicenseToken({
          [ENTERPRISE_LICENSE_TOKEN_FILE_ENV]: emptyFile,
        });

      expect(emptyResult?.source).toBe("file");
      expect(emptyResult?.token).toBeNull();
      expect(emptyResult?.readError).toContain("empty");
    });
  });

  describe("LicenseStore, LicenseInputs & zero-downtime 60s Secret rotation", () => {
    it("activates from ENTERPRISE_LICENSE_TOKEN_FILE and takes precedence over a DB license", async () => {
      const dir: string = makeTempDir();
      tempDirs.push(dir);
      const tokenFile: string = path.join(dir, "token");

      const dbToken: string = signLicense(SIGNING_KEY, {
        instanceId: INSTANCE_ID,
        companyName: "Old DB Company",
        userLimit: 10,
      });
      const secretToken: string = signLicense(SIGNING_KEY, {
        instanceId: INSTANCE_ID,
        companyName: "GitOps Sovereign Corp",
        userLimit: 250,
        exp: Math.floor((NOW.getTime() + 180 * DAY_IN_MS) / 1000),
      });

      fs.writeFileSync(tokenFile, `${secretToken}\n`, "utf8");

      jest
        .spyOn(GlobalConfigService, "findOneById")
        .mockResolvedValue(
          makeGlobalConfig({
            enterpriseLicenseKey: "DB-KEY-123",
            enterpriseLicenseToken: dbToken,
            enterpriseCompanyName: "Old DB Company",
          }),
        );

      const inputs: LicenseInputs = await LicenseStore.loadLicenseInputs(NOW, {
        env: { [ENTERPRISE_LICENSE_TOKEN_FILE_ENV]: tokenFile },
      });

      expect(inputs.tokenSource).toBe("file");
      expect(inputs.licenseKey).toBeNull();
      expect(inputs.token).toBe(secretToken);

      const classification: LicenseTokenClassification =
        LicenseInputsUtil.classify(inputs, NOW);
      const snapshot: EnterpriseLicenseSnapshot =
        LicenseInputsUtil.toSnapshot(classification);

      expect(snapshot.status).toBe("valid");
      expect(snapshot.verification).toBe("verified");
      expect(snapshot.companyName).toBe("GitOps Sovereign Corp");
      expect(snapshot.userLimit).toBe(250);
      expect(snapshot.tokenSource).toBe("file");
    });

    it("hot-reloads a rotated token file after the 60s cache TTL with zero pod restart", async () => {
      const dir: string = makeTempDir();
      tempDirs.push(dir);
      const tokenFile: string = path.join(dir, "token");

      const tokenV1: string = signLicense(SIGNING_KEY, {
        instanceId: INSTANCE_ID,
        companyName: "Sovereign Corp v1",
        userLimit: 25,
        exp: Math.floor((NOW.getTime() + 90 * DAY_IN_MS) / 1000),
      });
      const tokenV2: string = signLicense(SIGNING_KEY, {
        instanceId: INSTANCE_ID,
        companyName: "Sovereign Corp v2",
        userLimit: 100,
        exp: Math.floor((NOW.getTime() + 365 * DAY_IN_MS) / 1000),
      });

      fs.writeFileSync(tokenFile, tokenV1, "utf8");

      jest
        .spyOn(GlobalConfigService, "findOneById")
        .mockResolvedValue(makeGlobalConfig());

      let currentTime: Date = new Date(NOW.getTime());

      const provider: LicenseProvider = new LicenseProvider({
        loadInputs: (now: Date): Promise<LicenseInputs> => {
          return LicenseStore.loadLicenseInputs(now, {
            env: { [ENTERPRISE_LICENSE_TOKEN_FILE_ENV]: tokenFile },
          });
        },
        now: (): Date => {
          return currentTime;
        },
      });

      const first: EnterpriseLicenseSnapshot = await provider.getSnapshot();
      expect(first.status).toBe("valid");
      expect(first.companyName).toBe("Sovereign Corp v1");
      expect(first.userLimit).toBe(25);
      expect(first.tokenSource).toBe("file");

      // Simulate Kubernetes kubelet Secret rotation on disk.
      fs.writeFileSync(tokenFile, `${tokenV2}\n`, "utf8");

      // Within the 60s TTL, cached inputs are still used.
      currentTime = new Date(
        currentTime.getTime() + LICENSE_INPUTS_CACHE_TTL_IN_MS / 2,
      );
      const midCycle: EnterpriseLicenseSnapshot = await provider.getSnapshot();
      expect(midCycle.companyName).toBe("Sovereign Corp v1");

      // After the 60s TTL elapses, the rotated file is picked up automatically.
      currentTime = new Date(
        currentTime.getTime() + LICENSE_INPUTS_CACHE_TTL_IN_MS + 1000,
      );
      const rotated: EnterpriseLicenseSnapshot = await provider.getSnapshot();
      expect(rotated.status).toBe("valid");
      expect(rotated.companyName).toBe("Sovereign Corp v2");
      expect(rotated.userLimit).toBe(100);
      expect(rotated.tokenSource).toBe("file");
    });

    it("fails closed on wrong instanceId, missing instanceId, untrusted signature, or unreadable file without leaking the raw token", async () => {
      const dir: string = makeTempDir();
      tempDirs.push(dir);
      const tokenFile: string = path.join(dir, "token");

      jest
        .spyOn(GlobalConfigService, "findOneById")
        .mockResolvedValue(makeGlobalConfig());

      const wrongInstanceToken: string = signLicense(SIGNING_KEY, {
        instanceId: OTHER_INSTANCE_ID,
      });
      const unboundToken: string = signLicense(SIGNING_KEY, {
        instanceId: undefined,
      });
      const untrustedToken: string = signLicense(UNTRUSTED_KEY, {
        instanceId: INSTANCE_ID,
      });
      const expiredPastGraceToken: string = signLicense(SIGNING_KEY, {
        instanceId: INSTANCE_ID,
        exp: Math.floor((NOW.getTime() - 45 * DAY_IN_MS) / 1000),
      });

      for (const badToken of [
        wrongInstanceToken,
        unboundToken,
        untrustedToken,
        expiredPastGraceToken,
      ]) {
        fs.writeFileSync(tokenFile, badToken, "utf8");

        const inputs: LicenseInputs = await LicenseStore.loadLicenseInputs(
          NOW,
          {
            env: { [ENTERPRISE_LICENSE_TOKEN_FILE_ENV]: tokenFile },
          },
        );
        const snapshot: EnterpriseLicenseSnapshot =
          LicenseInputsUtil.toSnapshot(LicenseInputsUtil.classify(inputs, NOW));

        expect(["invalid", "expired"]).toContain(snapshot.status);
        expect(snapshot.tokenSource).toBe("file");
        expect(snapshot.message || "").not.toContain(badToken);

        const apiBody: JSONObject = GlobalConfigAPI.buildLicenseResponse({
          isEnterpriseEditionLoaded: true,
          config: makeGlobalConfig({ enterpriseLicenseToken: "should-redact" }),
          snapshot,
          seatUsage: null,
          audience: "master-admin",
        });
        expect(apiBody["licenseValid"]).toBe(false);
        expect(apiBody["token"]).toBeNull();
        expect(apiBody["licenseKey"]).toBeNull();
        expect(apiBody["tokenSource"]).toBe("file");
        expect(JSON.stringify(apiBody)).not.toContain(badToken);
      }

      // Unreadable file also fails closed cleanly.
      const missingInputs: LicenseInputs = await LicenseStore.loadLicenseInputs(
        NOW,
        {
          env: {
            [ENTERPRISE_LICENSE_TOKEN_FILE_ENV]: path.join(dir, "missing.jwt"),
          },
        },
      );
      const missingSnapshot: EnterpriseLicenseSnapshot =
        LicenseInputsUtil.toSnapshot(
          LicenseInputsUtil.classify(missingInputs, NOW),
        );
      expect(missingSnapshot.status).toBe("invalid");
      expect(missingSnapshot.tokenSource).toBe("file");
      expect(missingSnapshot.message).toContain("ENTERPRISE_LICENSE_TOKEN_FILE");
    });
  });

  describe("LicenseClient write guards when declaratively managed", () => {
    it("rejects online activation, refresh, and manual offline activation when ENTERPRISE_LICENSE_TOKEN_FILE or ENTERPRISE_LICENSE_TOKEN is set", async () => {
      process.env[ENTERPRISE_LICENSE_TOKEN_FILE_ENV] =
        "/etc/oneuptime/license/token";

      await expect(
        LicenseClient.validateWithLicenseServer({
          licenseKey: "KEY-1",
          mode: "activate",
        }),
      ).rejects.toThrow(BadDataException);

      await expect(LicenseClient.refreshStoredLicense()).rejects.toThrow(
        ENTERPRISE_LICENSE_TOKEN_FILE_ENV,
      );

      await expect(
        LicenseClient.activateOffline({ token: "some-token" }),
      ).rejects.toThrow(ENTERPRISE_LICENSE_TOKEN_FILE_ENV);

      delete process.env[ENTERPRISE_LICENSE_TOKEN_FILE_ENV];
      process.env[ENTERPRISE_LICENSE_TOKEN_ENV] = "some-env-token";

      await expect(
        LicenseClient.activateOffline({ token: "some-token" }),
      ).rejects.toThrow(ENTERPRISE_LICENSE_TOKEN_ENV);
    });
  });

  describe("Non-production environment claim & backwards-compatible canonical tokens", () => {
    it("embeds environment: non-production when requested and preserves byte-identical tokens when omitted", () => {
      const fixedNow: Date = new Date("2026-06-01T00:00:00.000Z");
      const expiresAt: Date = new Date("2027-06-01T00:00:00.000Z");
      const subject: LicenseTokenSubject = {
        licenseId: "4a1f0c2d-5e6b-4c7d-8e9f-a0b1c2d3e4f5",
        licenseKey: "ENT-KEY-1234",
        companyName: "Sovereign Bank",
        userLimit: 50,
        isEvaluation: false,
        expiresAt,
      };

      const omittedClaims: LicenseTokenClaims = LicenseSigner.buildClaims({
        subject,
        expiresAt,
        now: fixedNow,
        instanceId: INSTANCE_ID,
      });
      expect(
        Object.prototype.hasOwnProperty.call(omittedClaims, "environment"),
      ).toBe(false);

      const canonicalTokenA: string = LicenseToken.sign(
        omittedClaims,
        SIGNING_KEY.privateKey,
      );
      const canonicalTokenB: string = LicenseToken.sign(
        LicenseSigner.buildClaims({
          subject,
          expiresAt,
          now: fixedNow,
          instanceId: INSTANCE_ID,
          environment: undefined,
        }),
        SIGNING_KEY.privateKey,
      );
      expect(canonicalTokenA).toBe(canonicalTokenB);

      const nonProdClaims: LicenseTokenClaims = LicenseSigner.buildClaims({
        subject,
        expiresAt,
        now: fixedNow,
        instanceId: INSTANCE_ID,
        environment: "non-production",
      });
      expect(nonProdClaims.environment).toBe("non-production");

      const nonProdToken: string = LicenseToken.sign(
        nonProdClaims,
        SIGNING_KEY.privateKey,
      );

      const classification: LicenseTokenClassification = classifyLicenseToken({
        token: nonProdToken,
        storedColumns: {
          expiresAt: null,
          companyName: null,
          userLimit: null,
          isEvaluation: false,
          enterpriseEditionFirstSeenAt: fixedNow,
        },
        now: fixedNow,
        trustedKeys: [trustedEntryFor(SIGNING_KEY)],
        localInstanceId: INSTANCE_ID,
        graceDays: 30,
        trialDays: 14,
        acceptUnverified: false,
      });

      expect(classification.status).toBe("valid");
      expect(classification.environment).toBe("non-production");

      const snapshot: EnterpriseLicenseSnapshot = LicenseInputsUtil.toSnapshot(
        LicenseInputsUtil.classify(
          {
            hasConfigRow: true,
            licenseKey: null,
            token: nonProdToken,
            tokenSource: "env",
            storedColumns: {
              expiresAt: null,
              companyName: null,
              userLimit: null,
              isEvaluation: false,
              enterpriseEditionFirstSeenAt: fixedNow,
            },
            instanceId: INSTANCE_ID,
            currentUserCount: null,
            instances: [],
            marketplaceBilling: null,
          },
          fixedNow,
        ),
      );

      expect(snapshot.environment).toBe("non-production");
      expect(snapshot.tokenSource).toBe("env");

      const apiResponse: JSONObject = GlobalConfigAPI.buildLicenseResponse({
        isEnterpriseEditionLoaded: true,
        config: makeGlobalConfig(),
        snapshot,
        seatUsage: null,
        audience: "master-admin",
      });

      expect(apiResponse["licenseValid"]).toBe(true);
      expect(apiResponse["environment"]).toBe("non-production");
      expect(apiResponse["tokenSource"]).toBe("env");
      expect(apiResponse["activationMode"]).toBe("offline");
      expect(apiResponse["token"]).toBeNull();
    });

    it("validates environment parameter cleanly in EnterpriseLicenseOfflineTokenAPI.parseEnvironment", () => {
      expect(
        EnterpriseLicenseOfflineTokenAPI.parseEnvironment(undefined),
      ).toBeUndefined();
      expect(
        EnterpriseLicenseOfflineTokenAPI.parseEnvironment(""),
      ).toBeUndefined();
      expect(
        EnterpriseLicenseOfflineTokenAPI.parseEnvironment("  "),
      ).toBeUndefined();
      expect(
        EnterpriseLicenseOfflineTokenAPI.parseEnvironment("production"),
      ).toBe("production");
      expect(
        EnterpriseLicenseOfflineTokenAPI.parseEnvironment(" Non-Production "),
      ).toBe("non-production");
      expect(() => {
        EnterpriseLicenseOfflineTokenAPI.parseEnvironment("staging");
      }).toThrow(BadDataException);
    });
  });
});
