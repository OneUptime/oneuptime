import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import {
  DEFAULT_INSTALLATION_HEALTH_READERS,
  getInstallationHealthFacts,
  InstallationHealthReaders,
} from "../../API/AdminHealth";
import {
  answerAddressCheck,
  getAddressCheckAnswer,
} from "../../API/AdminHealthAddress";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import AddressCheck from "Common/Server/Utils/Network/AddressCheck";
import AddressCheckStore from "Common/Server/Utils/Network/AddressCheckStore";
import RealtimeTransports from "Common/Server/Utils/Realtime/RealtimeTransports";
import Response from "Common/Server/Utils/Response";
import AddressCheckUtil, {
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
} from "Common/Types/InstallationHealth/AddressCheck";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import { ProbeWorkRefusals } from "Common/Types/Probe/ProbeWorkRefusals";
import { ServerProductsAnswer } from "Common/Types/Product/ServerProductsAnswer";
import {
  REALTIME_TRANSPORTS_WINDOW_HOURS,
  RealtimeTransportCounts,
} from "Common/Types/Realtime/RealtimeTransports";
import { ServerSetupChecklistAnswer } from "Common/Types/ServerSetup/ServerSetupChecklist";

/*
 * THE ADDRESS CHECK, ASKED FOR, AND WHAT OPENS LIVE UPDATES (#12976).
 *
 * POST /admin/health/address-check, with the cluster key, runs the check
 * now - `npm run doctor` and diagnose.sh ask for it - keeps it for a day,
 * and answers what it found with its findings, worded and with the fix of
 * the proxy it named, as Admin Health says them. The doctor reads the
 * transports live updates opened on over the last day, every App server's,
 * and the last check, to name the proxy whose WebSocket fix it says.
 */

const NGINX_DROPS_UPGRADE: AddressCheckResult = {
  checkedAt: new Date().toISOString(),
  address: "https://oneuptime.example.com",
  proxy: AddressCheckProxy.Nginx,
  server: "nginx/1.24.0",
  proxyHeaders: [],
  forwardedForCount: 2,
  steps: [
    AddressCheckUtil.stepOf({
      step: AddressCheckStep.WebSocket,
      outcome: AddressCheckOutcome.Failed,
      reason: AddressCheckReason.UpgradeDropped,
      status: 400,
    }),
    AddressCheckUtil.stepOf({
      step: AddressCheckStep.RequestSize,
      outcome: AddressCheckOutcome.Ok,
      bytes: 50000000,
    }),
  ],
};

const A_DAY_OF_LONG_POLLING: RealtimeTransportCounts = {
  windowHours: REALTIME_TRANSPORTS_WINDOW_HOURS,
  websocket: 0,
  polling: 80,
  upgraded: 0,
  countingSince: "2026-12-05T06:00:00.000Z",
  countedHours: 28,
};

const NGINX_WEBSOCKET_FIX: string =
  'In Nginx, add proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection "upgrade"; with proxy_http_version 1.1; where it passes requests on to OneUptime, then reload Nginx.';

const readers: (
  overrides?: Partial<InstallationHealthReaders>,
) => InstallationHealthReaders = (
  overrides: Partial<InstallationHealthReaders> = {},
): InstallationHealthReaders => {
  return {
    isPostgresConnected: async (): Promise<boolean> => {
      return false;
    },
    isClickhouseConnected: async (): Promise<boolean> => {
      return false;
    },
    isValkeyConnected: async (): Promise<boolean> => {
      return true;
    },
    migrations: async (): Promise<JSONObject> => {
      return {};
    },
    clickhouseDisks: async (): Promise<
      InstallationHealthFacts["clickhouseDisks"]
    > => {
      return [];
    },
    queues: async (): Promise<JSONArray> => {
      return [];
    },
    latestVersion: async (): Promise<string | null> => {
      return null;
    },
    serverSetup: async (): Promise<ServerSetupChecklistAnswer> => {
      throw new Error("not read while PostgreSQL is down");
    },
    serverProducts: async (): Promise<ServerProductsAnswer> => {
      throw new Error("not read while PostgreSQL is down");
    },
    globalProbesBehind: async () => {
      return [];
    },
    probeWorkRefusals: async (): Promise<ProbeWorkRefusals | null> => {
      return { replicas: [], replicasReporting: 1 };
    },
    realtimeTransports: async (): Promise<RealtimeTransportCounts | null> => {
      return A_DAY_OF_LONG_POLLING;
    },
    addressCheck: async (): Promise<AddressCheckResult | null> => {
      return NGINX_DROPS_UPGRADE;
    },
    ...overrides,
  };
};

const longPollingFindings: (
  facts: InstallationHealthFacts,
) => Array<InstallationHealthFinding> = (
  facts: InstallationHealthFacts,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.evaluate(facts).filter(
    (finding: InstallationHealthFinding): boolean => {
      return (
        finding.id === InstallationHealthFindingId.LiveUpdatesLongPollingOnly
      );
    },
  );
};

describe("which way live updates connected, as the doctor reads it", () => {
  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a day of long-polling only is a warning, with the fix of the proxy the last address check named", async () => {
    const facts: InstallationHealthFacts =
      await getInstallationHealthFacts(readers());

    expect(facts.realtimeTransports).toEqual(A_DAY_OF_LONG_POLLING);
    expect(facts.addressCheck).toEqual(NGINX_DROPS_UPGRADE);

    const findings: Array<InstallationHealthFinding> =
      longPollingFindings(facts);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.fixSentence).toBe(NGINX_WEBSOCKET_FIX);
    // The address check's own findings are said by those who ask for it, not here.
    expect(
      InstallationHealthUtil.evaluate(facts).map(
        (finding: InstallationHealthFinding): string => {
          return finding.id;
        },
      ),
    ).not.toContain(InstallationHealthFindingId.ProxyBlocksWebSocket);
  });

  test("not asked while Valkey does not answer; a read that fails is none, and logged", async () => {
    let asked: boolean = false;
    const down: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isValkeyConnected: async (): Promise<boolean> => {
          return false;
        },
        realtimeTransports:
          async (): Promise<RealtimeTransportCounts | null> => {
            asked = true;
            return A_DAY_OF_LONG_POLLING;
          },
      }),
    );

    expect(asked).toBe(false);
    expect(down.realtimeTransports).toBeNull();
    expect(longPollingFindings(down)).toEqual([]);

    const failed: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        realtimeTransports:
          async (): Promise<RealtimeTransportCounts | null> => {
            throw new Error("Connection is closed.");
          },
        addressCheck: async (): Promise<AddressCheckResult | null> => {
          throw new Error("Connection is closed.");
        },
      }),
    );

    expect(failed.realtimeTransports).toBeNull();
    expect(failed.addressCheck).toBeNull();
    expect(longPollingFindings(failed)).toEqual([]);
    expect(logger.error).toHaveBeenCalled();
  });

  test("the doctor's own readers read what every App server counted, and the kept check, never a new one", async () => {
    const counted: SpyInstance = jest
      .spyOn(RealtimeTransports, "read")
      .mockResolvedValue(A_DAY_OF_LONG_POLLING);
    const kept: SpyInstance = jest
      .spyOn(AddressCheckStore, "read")
      .mockResolvedValue(NGINX_DROPS_UPGRADE);
    const run: SpyInstance<typeof AddressCheck.run> = jest.spyOn(
      AddressCheck,
      "run",
    );

    expect(
      await DEFAULT_INSTALLATION_HEALTH_READERS.realtimeTransports!(),
    ).toEqual(A_DAY_OF_LONG_POLLING);
    expect(await DEFAULT_INSTALLATION_HEALTH_READERS.addressCheck!()).toEqual(
      NGINX_DROPS_UPGRADE,
    );
    expect(counted).toHaveBeenCalledTimes(1);
    expect(kept).toHaveBeenCalledTimes(1);
    expect(run).not.toHaveBeenCalled();
  });
});

describe("POST /admin/health/address-check", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("answers what the check found, and its findings as Admin Health says them", () => {
    const answer: JSONObject = getAddressCheckAnswer(NGINX_DROPS_UPGRADE);
    const findings: Array<JSONObject> = answer["findings"] as Array<JSONObject>;

    expect(answer["result"]).toEqual(
      JSON.parse(JSON.stringify(NGINX_DROPS_UPGRADE)),
    );
    expect(
      findings.map((finding: JSONObject): unknown => {
        return [finding["id"], finding["level"], finding["fixSentence"]];
      }),
    ).toEqual([
      [
        InstallationHealthFindingId.ProxyBlocksWebSocket,
        "warn",
        NGINX_WEBSOCKET_FIX,
      ],
    ]);
    expect(findings[0]!["sentence"]).toBe(
      "A proxy in front of OneUptime does not pass WebSocket connections on: a WebSocket request for /realtime/ at https://oneuptime.example.com reached OneUptime without its Upgrade header. Live updates fall back to long-polling, which is slower and needs each page's requests to reach the same App server.",
    );
    expect(findings[0]!["guidePath"]).toBe(
      "/docs/self-hosted/oneuptime-health#the-proxy-in-front-of-oneuptime",
    );
    expect(getAddressCheckAnswer(null)).toEqual({ result: null, findings: [] });
  });

  test("runs the check now, keeps it, and sends the answer", async () => {
    const run: SpyInstance<typeof AddressCheck.run> = jest
      .spyOn(AddressCheck, "run")
      .mockResolvedValue(NGINX_DROPS_UPGRADE);
    const save: SpyInstance<typeof AddressCheckStore.save> = jest
      .spyOn(AddressCheckStore, "save")
      .mockResolvedValue(undefined);
    const sent: SpyInstance<typeof Response.sendJsonObjectResponse> = jest
      .spyOn(Response, "sendJsonObjectResponse")
      .mockImplementation((): void => {
        return undefined;
      });
    const next: Mock = jest.fn();

    await answerAddressCheck()(
      {} as ExpressRequest,
      {} as ExpressResponse,
      next as unknown as NextFunction,
    );

    expect(run).toHaveBeenCalledTimes(1);
    expect(save).toHaveBeenCalledWith(NGINX_DROPS_UPGRADE);
    expect(sent).toHaveBeenCalledTimes(1);
    expect((sent.mock.calls[0] as Array<unknown>)[2]).toEqual(
      getAddressCheckAnswer(NGINX_DROPS_UPGRADE),
    );
    expect(next).not.toHaveBeenCalled();
  });

  test("a check that could not run is an error, never an answer that all is well", async () => {
    jest.spyOn(AddressCheck, "run").mockRejectedValue(new Error("no"));
    const sent: SpyInstance<typeof Response.sendJsonObjectResponse> =
      jest.spyOn(Response, "sendJsonObjectResponse");
    const next: Mock = jest.fn();

    await answerAddressCheck()(
      {} as ExpressRequest,
      {} as ExpressResponse,
      next as unknown as NextFunction,
    );

    expect(sent).not.toHaveBeenCalled();
    expect(next).toHaveBeenCalledWith(new Error("no"));
  });
});
