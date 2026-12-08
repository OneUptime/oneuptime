/** @jest-environment-options {"customExportConditions": ["node", "node-addons"]} */
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import http from "http";
import { AddressInfo } from "net";
import PushDeviceType from "../../../../Types/PushNotification/PushDeviceType";
import {
  isExpoPushDeviceType,
  isMobilePushDeviceType,
  isUnifiedPushDeviceType,
} from "../../../../Types/PushNotification/ExpoPushDeviceType";
import PushStatus from "../../../../Types/PushNotification/PushStatus";
import AndroidNotificationChannel from "../../../../Types/PushNotification/AndroidNotificationChannel";
import ObjectID from "../../../../Types/ObjectID";
import OneUptimeURL from "../../../../Types/API/URL";
import PushNotificationLog from "../../../../Models/DatabaseModels/PushNotificationLog";
import BadDataException from "../../../../Types/Exception/BadDataException";
import UnifiedPushCrypto, {
  UnifiedPushKeyPair,
  UnifiedPushSubscription,
} from "../../../../Server/Utils/PushNotification/UnifiedPushCrypto";
import UnifiedPushSender from "../../../../Server/Utils/PushNotification/UnifiedPushSender";
import SafeWebhookRequest, {
  WebhookTarget,
} from "../../../../Server/Utils/SafeWebhookRequest";
import PushNotificationService from "../../../../Server/Services/PushNotificationService";
import UserPushService from "../../../../Server/Services/UserPushService";
import PushNotificationLogService from "../../../../Server/Services/PushNotificationLogService";
import GlobalConfigService from "../../../../Server/Services/GlobalConfigService";
import BlockedProjectNotifications from "../../../../Server/Utils/Notification/BlockedProjectNotifications";
import ServerSendingOutcomes from "../../../../Server/Utils/ServerSending/ServerSendingOutcomes";
import NotificationDeliveryMetrics, {
  NotificationDeliveryProvider,
} from "../../../../Server/Utils/Telemetry/NotificationDeliveryMetrics";

interface CapturedDistributorRequest {
  method: string;
  url: string;
  headers: http.IncomingHttpHeaders;
  body: Buffer;
}

describe("UnifiedPush (RFC 8291 encryption, egress-guarded delivery, and 404/410 pruning)", () => {
  let server: http.Server;
  let serverPort: number;
  let nextStatusCode: number = 201;
  let capturedRequests: Array<CapturedDistributorRequest> = [];

  beforeAll(async () => {
    server = http.createServer(
      (req: http.IncomingMessage, res: http.ServerResponse) => {
        const chunks: Array<Buffer> = [];
        req.on("data", (chunk: Buffer) => {
          chunks.push(Buffer.from(chunk));
        });
        req.on("end", () => {
          capturedRequests.push({
            method: req.method || "",
            url: req.url || "",
            headers: req.headers,
            body: Buffer.concat(chunks),
          });
          res.statusCode = nextStatusCode;
          res.setHeader("Content-Type", "application/json");
          res.end(JSON.stringify({ ok: nextStatusCode < 400 }));
        });
      },
    );

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", () => {
        resolve();
      });
    });

    serverPort = (server.address() as AddressInfo).port;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });
  });

  beforeEach(() => {
    capturedRequests = [];
    nextStatusCode = 201;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("device type helpers", () => {
    it("treats UnifiedPush as a mobile push device without conflating it with Expo Push", () => {
      expect(isUnifiedPushDeviceType(PushDeviceType.UnifiedPush)).toBe(true);
      expect(isMobilePushDeviceType(PushDeviceType.UnifiedPush)).toBe(true);
      expect(isExpoPushDeviceType(PushDeviceType.UnifiedPush)).toBe(false);

      expect(isMobilePushDeviceType(PushDeviceType.iOS)).toBe(true);
      expect(isMobilePushDeviceType(PushDeviceType.Android)).toBe(true);
      expect(isMobilePushDeviceType(PushDeviceType.Web)).toBe(false);
    });
  });

  describe("UnifiedPushCrypto RFC 8291 (aes128gcm)", () => {
    it("encrypts and decrypts payloads end-to-end while hiding plaintext from the distributor", () => {
      const keys: UnifiedPushKeyPair = UnifiedPushCrypto.generateKeyPair();
      const plaintextObj: Record<string, unknown> = {
        version: 1,
        title: "Critical Incident INC-77: Core Firewall Down",
        body: "Primary perimeter firewall lost BGP neighbors in EU-Sovereign-1.",
        channelId: AndroidNotificationChannel.Critical,
        isCriticalAlert: true,
      };
      const plaintext: Buffer = Buffer.from(
        JSON.stringify(plaintextObj),
        "utf8",
      );

      const ciphertext: Buffer = UnifiedPushCrypto.encryptAes128Gcm({
        plaintext: plaintext,
        p256dh: keys.p256dh,
        auth: keys.auth,
      });

      // Ciphertext starts with 86-byte aes128gcm header (salt + rs + 65 + 0x04...)
      expect(ciphertext.length).toBeGreaterThan(86 + 16);
      expect(ciphertext.readUInt8(20)).toBe(65);
      expect(ciphertext.readUInt8(21)).toBe(0x04);
      // Plaintext must never appear in transit bytes.
      expect(ciphertext.toString("utf8")).not.toContain("Core Firewall Down");

      const decrypted: Buffer = UnifiedPushCrypto.decryptAes128Gcm({
        ciphertext: ciphertext,
        userAgentPrivateKey: keys.privateKey,
        authSecret: keys.authSecret,
      });

      expect(JSON.parse(decrypted.toString("utf8"))).toEqual(plaintextObj);
    });

    it("rejects tampered ciphertext or wrong device keys", () => {
      const keys: UnifiedPushKeyPair = UnifiedPushCrypto.generateKeyPair();
      const otherKeys: UnifiedPushKeyPair = UnifiedPushCrypto.generateKeyPair();
      const ciphertext: Buffer = UnifiedPushCrypto.encryptAes128Gcm({
        plaintext: Buffer.from("secret page", "utf8"),
        p256dh: keys.p256dh,
        auth: keys.auth,
      });

      // Flip a bit in the encrypted body.
      const tampered: Buffer = Buffer.from(ciphertext);
      tampered[tampered.length - 1] = tampered[tampered.length - 1]! ^ 0x01;

      expect(() => {
        UnifiedPushCrypto.decryptAes128Gcm({
          ciphertext: tampered,
          userAgentPrivateKey: keys.privateKey,
          authSecret: keys.authSecret,
        });
      }).toThrow();

      expect(() => {
        UnifiedPushCrypto.decryptAes128Gcm({
          ciphertext: ciphertext,
          userAgentPrivateKey: otherKeys.privateKey,
          authSecret: keys.authSecret,
        });
      }).toThrow();
    });

    it("validates subscription JSON strictly", () => {
      const keys: UnifiedPushKeyPair = UnifiedPushCrypto.generateKeyPair();
      const valid: string = JSON.stringify({
        endpoint: "https://ntfy.corp.internal/up-secret-topic-123",
        keys: { p256dh: keys.p256dh, auth: keys.auth },
        distributor: "io.heckel.ntfy",
      });

      const parsed: UnifiedPushSubscription =
        UnifiedPushCrypto.parseSubscription(valid);
      expect(parsed.endpoint).toBe(
        "https://ntfy.corp.internal/up-secret-topic-123",
      );
      expect(parsed.distributor).toBe("io.heckel.ntfy");

      expect(() => {
        UnifiedPushCrypto.parseSubscription("not-json");
      }).toThrow(BadDataException);

      expect(() => {
        UnifiedPushCrypto.parseSubscription(
          JSON.stringify({
            endpoint: "ftp://ntfy.corp.internal/topic",
            keys: { p256dh: keys.p256dh, auth: keys.auth },
          }),
        );
      }).toThrow(BadDataException);

      expect(() => {
        UnifiedPushCrypto.parseSubscription(
          JSON.stringify({
            endpoint: "https://user:pass@ntfy.corp.internal/topic",
            keys: { p256dh: keys.p256dh, auth: keys.auth },
          }),
        );
      }).toThrow(BadDataException);

      expect(() => {
        UnifiedPushCrypto.parseSubscription(
          JSON.stringify({
            endpoint: "https://ntfy.corp.internal/topic",
            keys: { p256dh: "AAAA", auth: keys.auth },
          }),
        );
      }).toThrow(BadDataException);

      expect(() => {
        UnifiedPushCrypto.parseSubscription(
          JSON.stringify({
            endpoint: "https://ntfy.corp.internal/topic",
            keys: { p256dh: keys.p256dh, auth: "short" },
          }),
        );
      }).toThrow(BadDataException);
    });
  });

  describe("PushNotificationService UnifiedPush delivery against loopback distributor", () => {
    function stubServiceDeps(): {
      resolveSpy: SpyInstance<typeof SafeWebhookRequest.resolveTarget>;
      markGoneSpy: SpyInstance<
        typeof UserPushService.markUnifiedPushSubscriptionAsGone
      >;
      logCreateSpy: SpyInstance<typeof PushNotificationLogService.create>;
      metricsSpy: ReturnType<typeof jest.spyOn>;
    } {
      jest
        .spyOn(BlockedProjectNotifications, "getRefusal")
        .mockResolvedValue(null);
      jest
        .spyOn(GlobalConfigService, "getPushNotificationsTurnedOff")
        .mockResolvedValue(false);
      jest
        .spyOn(ServerSendingOutcomes, "recordSucceeded")
        .mockResolvedValue(undefined);
      jest
        .spyOn(ServerSendingOutcomes, "recordFailed")
        .mockResolvedValue(undefined);

      const resolveSpy: SpyInstance<typeof SafeWebhookRequest.resolveTarget> =
        jest
          .spyOn(SafeWebhookRequest, "resolveTarget")
          .mockImplementation(
            async (rawUrl: string | OneUptimeURL): Promise<WebhookTarget> => {
              return {
                url: new globalThis.URL(rawUrl.toString()),
                addresses: [{ address: "127.0.0.1", family: 4 }],
              };
            },
          );

      const markGoneSpy: SpyInstance<
        typeof UserPushService.markUnifiedPushSubscriptionAsGone
      > = jest
        .spyOn(UserPushService, "markUnifiedPushSubscriptionAsGone")
        .mockResolvedValue(1);

      const logCreateSpy: SpyInstance<
        typeof PushNotificationLogService.create
      > = jest
        .spyOn(PushNotificationLogService, "create")
        .mockResolvedValue(undefined as never);

      const metricsSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        NotificationDeliveryMetrics,
        "measureDispatch",
      );

      return { resolveSpy, markGoneSpy, logCreateSpy, metricsSpy };
    }

    it("delivers RFC 8291 encrypted critical alert to loopback distributor, logs success, and records UnifiedPush metrics", async () => {
      const { resolveSpy, markGoneSpy, logCreateSpy, metricsSpy } =
        stubServiceDeps();
      const keys: UnifiedPushKeyPair = UnifiedPushCrypto.generateKeyPair();
      const endpoint: string = `http://127.0.0.1:${serverPort}/up-token-abc`;
      const deviceToken: string = JSON.stringify({
        endpoint: endpoint,
        keys: { p256dh: keys.p256dh, auth: keys.auth },
        distributor: "io.heckel.ntfy",
      });

      const projectId: ObjectID = ObjectID.generate();
      await PushNotificationService.sendPushNotification(
        {
          devices: [{ token: deviceToken, name: "Pixel 9 Sovereign" }],
          deviceType: PushDeviceType.UnifiedPush,
          message: {
            title: "Critical: Production DB Offline",
            body: "Primary Postgres cluster unreachable.",
            isCriticalAlert: true,
            data: { entityType: "incident", entityId: "inc-500" },
          },
        },
        { projectId: projectId },
      );

      expect(resolveSpy).toHaveBeenCalledWith(endpoint, {
        allowPrivateNetworkTargets: true,
        targetLabel: "UnifiedPush endpoint URL",
      });
      expect(markGoneSpy).not.toHaveBeenCalled();

      expect(capturedRequests).toHaveLength(1);
      const req: CapturedDistributorRequest = capturedRequests[0]!;
      expect(req.method).toBe("POST");
      expect(req.url).toBe("/up-token-abc");
      expect(req.headers["content-encoding"]).toBe("aes128gcm");
      expect(req.headers["content-type"]).toBe("application/octet-stream");
      expect(req.headers["ttl"]).toBe("86400");
      expect(req.headers["urgency"]).toBe("high");

      // Distributor bytes do not expose plaintext.
      expect(req.body.toString("utf8")).not.toContain("Production DB Offline");

      // Device decrypts exact envelope including critical channelId.
      const decrypted: Record<string, unknown> = JSON.parse(
        UnifiedPushCrypto.decryptAes128Gcm({
          ciphertext: req.body,
          userAgentPrivateKey: keys.privateKey,
          authSecret: keys.authSecret,
        }).toString("utf8"),
      );
      expect(decrypted["title"]).toBe("Critical: Production DB Offline");
      expect(decrypted["body"]).toBe("Primary Postgres cluster unreachable.");
      expect(decrypted["isCriticalAlert"]).toBe(true);
      expect(decrypted["channelId"]).toBe(AndroidNotificationChannel.Critical);
      expect(decrypted["data"]).toEqual({
        entityType: "incident",
        entityId: "inc-500",
      });

      expect(metricsSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          provider: NotificationDeliveryProvider.UnifiedPush,
        }),
        expect.any(Function),
      );
      expect(logCreateSpy).toHaveBeenCalledTimes(1);
      const createdLog: PushNotificationLog =
        logCreateSpy.mock.calls[0]![0].data;
      expect(createdLog.status).toBe(PushStatus.Success);
      expect(createdLog.deviceType).toBe(PushDeviceType.UnifiedPush);
    });

    it.each([[404], [410]])(
      "marks stale UnifiedPush subscription as gone on HTTP %i and scrubs endpoint URL",
      async (statusCode: number) => {
        const { markGoneSpy, logCreateSpy } = stubServiceDeps();
        nextStatusCode = statusCode;

        const keys: UnifiedPushKeyPair = UnifiedPushCrypto.generateKeyPair();
        const secretPath: string = "/up-secret-endpoint-token-xyz";
        const endpoint: string = `http://127.0.0.1:${serverPort}${secretPath}`;
        const deviceToken: string = JSON.stringify({
          endpoint: endpoint,
          keys: { p256dh: keys.p256dh, auth: keys.auth },
        });

        await expect(
          PushNotificationService.sendPushNotification(
            {
              devices: [{ token: deviceToken, name: "Stale Handset" }],
              deviceType: PushDeviceType.UnifiedPush,
              message: {
                title: "Alert",
                body: "Testing gone endpoint.",
              },
            },
            { projectId: ObjectID.generate() },
          ),
        ).rejects.toThrow(`HTTP ${statusCode}`);

        expect(markGoneSpy).toHaveBeenCalledWith({
          deviceToken: deviceToken,
        });

        expect(logCreateSpy).toHaveBeenCalledTimes(1);
        const createdLog: PushNotificationLog =
          logCreateSpy.mock.calls[0]![0].data;
        expect(createdLog.status).toBe(PushStatus.Error);
        expect(createdLog.statusMessage).not.toContain(secretPath);
      },
    );

    it("enforces egress guard and scrubs endpoint when resolveTarget refuses a blocked address", async () => {
      const { resolveSpy, markGoneSpy } = stubServiceDeps();
      const blockedEndpoint: string =
        "http://169.254.169.254/latest/meta-data/secret-token";
      resolveSpy.mockRejectedValue(
        new BadDataException(
          `UnifiedPush endpoint URL ${blockedEndpoint} is not allowed.`,
        ),
      );

      const keys: UnifiedPushKeyPair = UnifiedPushCrypto.generateKeyPair();
      const deviceToken: string = JSON.stringify({
        endpoint: blockedEndpoint,
        keys: { p256dh: keys.p256dh, auth: keys.auth },
      });

      let caughtMessage: string = "";
      try {
        await PushNotificationService.sendPushNotification({
          devices: [{ token: deviceToken }],
          deviceType: PushDeviceType.UnifiedPush,
          message: { title: "Alert", body: "Blocked" },
        });
      } catch (err) {
        caughtMessage = (err as Error).message;
      }

      expect(caughtMessage).toContain("[unifiedpush endpoint]");
      expect(caughtMessage).not.toContain("secret-token");
      expect(capturedRequests).toHaveLength(0);
      expect(markGoneSpy).not.toHaveBeenCalled();
      expect(
        UnifiedPushSender.scrubEndpoint(
          `Failed reaching ${blockedEndpoint}`,
          blockedEndpoint,
        ),
      ).toBe("Failed reaching [unifiedpush endpoint]");
    });
  });
});
