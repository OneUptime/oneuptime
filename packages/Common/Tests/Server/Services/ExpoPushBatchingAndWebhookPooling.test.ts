import PushNotificationLog from "../../../Models/DatabaseModels/PushNotificationLog";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import PushNotificationLogService from "../../../Server/Services/PushNotificationLogService";
import PushNotificationService from "../../../Server/Services/PushNotificationService";
import UserPushService from "../../../Server/Services/UserPushService";
import SafeWebhookRequest, {
  WebhookTarget,
} from "../../../Server/Utils/SafeWebhookRequest";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PushDeviceType from "../../../Types/PushNotification/PushDeviceType";
import PushStatus from "../../../Types/PushNotification/PushStatus";
import API, { APIRequestOptions } from "../../../Utils/API";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Expo, ExpoPushMessage, ExpoPushTicket } from "expo-server-sdk";

jest.mock("../../../Server/Utils/Logger");

describe("Expo push notification batching and SafeWebhookRequest agent pooling (#11749)", () => {
  beforeEach(() => {
    SafeWebhookRequest.destroyPooledAgents();
  });

  afterEach(() => {
    SafeWebhookRequest.destroyPooledAgents();
    jest.restoreAllMocks();
  });

  test("PushNotificationService batches 250 direct Expo tokens via chunkPushNotifications into 3 HTTP calls", async () => {
    jest
      .spyOn(GlobalConfigService, "getPushNotificationsTurnedOff")
      .mockResolvedValue(false);
    jest
      .spyOn(PushNotificationService, "hasExpoAccessToken")
      .mockReturnValue(true);
    jest.spyOn(UserPushService, "markExpoPushTokenAsGone").mockResolvedValue(1);

    const logs: Array<PushNotificationLog> = [];
    jest
      .spyOn(PushNotificationLogService, "create")
      .mockImplementation(async (createBy: { data: PushNotificationLog }) => {
        logs.push(createBy.data);
        return createBy.data;
      });

    const chunkSizes: Array<number> = [];
    const sendSpy: jest.SpiedFunction<
      typeof Expo.prototype.sendPushNotificationsAsync
    > = jest
      .spyOn(Expo.prototype, "sendPushNotificationsAsync")
      .mockImplementation(
        async (
          messages: Array<ExpoPushMessage>,
        ): Promise<Array<ExpoPushTicket>> => {
          chunkSizes.push(messages.length);
          return messages.map((msg: ExpoPushMessage, idx: number) => {
            if (msg.to === "ExponentPushToken[device-0005]") {
              return {
                status: "error",
                message: "Device not registered",
                details: { error: "DeviceNotRegistered" },
              };
            }

            return {
              status: "ok",
              id: `00000000-0000-4000-8000-${String(idx).padStart(12, "0")}`,
            };
          });
        },
      );

    const devices: Array<{ token: string; name: string }> = [];
    for (let i: number = 0; i < 250; i++) {
      devices.push({
        token: `ExponentPushToken[device-${String(i).padStart(4, "0")}]`,
        name: `Device ${i}`,
      });
    }

    await PushNotificationService.sendPushNotification(
      {
        devices,
        message: {
          title: "Incident #11749",
          body: "Batch test",
        },
        deviceType: PushDeviceType.iOS,
      },
      {
        projectId: new ObjectID("11749000-0000-4000-8000-000000000099"),
      },
    );

    // 250 valid Expo tokens -> 3 chunked HTTP calls (100, 100, 50), not 250 calls.
    expect(sendSpy).toHaveBeenCalledTimes(3);
    expect(chunkSizes).toEqual([100, 100, 50]);
    expect(logs).toHaveLength(250);
    expect(logs[5]!.status).toBe(PushStatus.Error);
    expect(logs[0]!.status).toBe(PushStatus.Success);
    expect(logs[249]!.status).toBe(PushStatus.Success);
    expect(UserPushService.markExpoPushTokenAsGone).toHaveBeenCalledWith({
      deviceToken: "ExponentPushToken[device-0005]",
    });
  });

  test("SafeWebhookRequest reuses keep-alive pooled agents for identical approved IPs and isolates different IPs", async () => {
    const capturedAgents: Array<unknown> = [];
    jest
      .spyOn(API, "post")
      .mockImplementation(async (options: APIRequestOptions) => {
        capturedAgents.push(options.options?.httpsAgent);
        return new HTTPResponse<JSONObject>(200, { ok: true }, {}) as never;
      });

    const targetIp1: WebhookTarget = {
      url: new globalThis.URL("https://hooks.example.com/webhook"),
      addresses: [{ address: "93.184.216.34", family: 4 }],
    };
    const targetIp2: WebhookTarget = {
      url: new globalThis.URL("https://hooks.example.com/webhook"),
      addresses: [{ address: "93.184.216.35", family: 4 }],
    };

    await SafeWebhookRequest.send(targetIp1, { data: { n: 1 } });
    await SafeWebhookRequest.send(targetIp1, { data: { n: 2 } });
    await SafeWebhookRequest.send(targetIp2, { data: { n: 3 } });

    expect(capturedAgents[0]).toBe(capturedAgents[1]);
    expect(capturedAgents[2]).not.toBe(capturedAgents[0]);
    expect(SafeWebhookRequest.getPooledAgentCount()).toBe(2);
  });
});
