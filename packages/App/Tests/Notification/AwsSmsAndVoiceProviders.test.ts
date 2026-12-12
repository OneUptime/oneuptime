import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import AwsDefaultCredentialChain, {
  AwsChainCredentials,
} from "Common/Server/Utils/Aws/AwsDefaultCredentialChain";
import AmazonSesProjectRole, {
  AmazonSesRoleSession,
} from "Common/Server/Utils/Mail/AmazonSesProjectRole";
import * as OnCallNotificationStatus from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import NotificationDeliveryMetrics, {
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import CallRequest from "Common/Types/Call/CallRequest";
import CallStatus from "Common/Types/Call/CallStatus";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import * as NotificationConfig from "../../FeatureSet/Notification/Config";
import ProviderHttpClient, {
  ProviderHttpRequest,
  ProviderHttpResponse,
} from "../../FeatureSet/Notification/Utils/ProviderHttpClient";
import { ensureDefaultCallAndSmsProvidersRegistered } from "../../FeatureSet/Notification/Providers/RegisterDefaultProviders";
import SmsProviderRegistry from "../../FeatureSet/Notification/Providers/SmsProviderRegistry";
import OutboundCallProviderRegistry from "../../FeatureSet/Notification/Providers/OutboundCallProviderRegistry";
import { SmsProviderSendResult } from "../../FeatureSet/Notification/Providers/ISmsProvider";
import { CallProviderSendResult } from "../../FeatureSet/Notification/Providers/IOutboundCallProvider";
import AwsEndUserMessagingSmsProvider from "../../FeatureSet/Notification/Providers/Aws/AwsEndUserMessagingSmsProvider";
import AwsEndUserMessagingCallProvider, {
  buildPollySsml,
  resolvePollyVoiceId,
} from "../../FeatureSet/Notification/Providers/Aws/AwsEndUserMessagingCallProvider";
import AmazonSnsSmsProvider from "../../FeatureSet/Notification/Providers/Aws/AmazonSnsSmsProvider";
import {
  isValidAwsSnsSubscribeUrl,
  mapAwsSmsEventToStatus,
  processAwsSmsStatusCallback,
} from "../../FeatureSet/Notification/Providers/Aws/AwsDeliveryCallback";
import MessageLogRow from "./Fixtures/MessageLogRow";

describe("AWS End User Messaging & Amazon SNS providers", () => {
  let httpSpy: SpyInstance<typeof ProviderHttpClient.request>;

  beforeEach(() => {
    httpSpy = jest.spyOn(ProviderHttpClient, "request");
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers AwsEndUserMessaging (SMS & Call) and AmazonSns (SMS) in default registries", () => {
    ensureDefaultCallAndSmsProvidersRegistered();
    expect(
      SmsProviderRegistry.has(CallAndSmsProviderType.AwsEndUserMessaging),
    ).toBe(true);
    expect(SmsProviderRegistry.has(CallAndSmsProviderType.AmazonSns)).toBe(
      true,
    );
    expect(
      OutboundCallProviderRegistry.has(
        CallAndSmsProviderType.AwsEndUserMessaging,
      ),
    ).toBe(true);
  });

  test("AwsEndUserMessagingSmsProvider signs SigV4 SendTextMessage for commercial, GovCloud, and China regions", async () => {
    httpSpy.mockResolvedValue({
      status: 200,
      headers: {},
      bodyText: JSON.stringify({ MessageId: "eum-msg-12345" }),
      attempts: 1,
    } satisfies ProviderHttpResponse);

    const smsLogId: ObjectID = ObjectID.generate();
    const res: SmsProviderSendResult =
      await AwsEndUserMessagingSmsProvider.sendSms({
        to: new Phone("+15551234567"),
        message: "GovCloud DB failover triggered",
        config: {
          providerType: CallAndSmsProviderType.AwsEndUserMessaging,
          providerConfig: {
            region: "us-gov-west-1",
            authenticationType: "Access Key",
            accessKeyId: "AKIAIOSFODNN7EXAMPLE",
            originationIdentity: "+14155550100",
            configurationSetName: "oneuptime-events",
            messageType: "TRANSACTIONAL",
            maxPrice: "0.05",
          },
          providerSecrets: {
            secretAccessKey: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
          },
        },
        smsLogId,
        isSensitive: false,
      });

    expect(res.status).toBe(SmsStatus.Sent);
    expect(res.providerMessageId).toBe("eum-msg-12345");
    expect(res.fromNumber?.toString()).toBe("+14155550100");
    expect(res.awaitsCallback).toBe(true);

    const req: ProviderHttpRequest = httpSpy.mock.calls[0]![0];
    expect(req.mode).toBe("public");
    expect(req.url).toBe("https://sms-voice.us-gov-west-1.amazonaws.com/");
    expect(req.headers!["X-Amz-Target"]).toBe(
      "PinpointSMSVoiceV2.SendTextMessage",
    );
    expect(req.headers!["Authorization"]).toMatch(
      /^AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE\/\d{8}\/us-gov-west-1\/sms-voice\/aws4_request,/,
    );
    expect(JSON.parse(req.body!)).toEqual({
      DestinationPhoneNumber: "+15551234567",
      OriginationIdentity: "+14155550100",
      MessageBody: "GovCloud DB failover triggered",
      MessageType: "TRANSACTIONAL",
      ConfigurationSetName: "oneuptime-events",
      MaxPrice: "0.05",
      Context: { oneuptimeSmsLogId: smsLogId.toString() },
    });

    // China partition endpoint check
    await AwsEndUserMessagingSmsProvider.sendSms({
      to: new Phone("+8613800138000"),
      message: "CN region check",
      config: {
        providerType: CallAndSmsProviderType.AwsEndUserMessaging,
        providerConfig: {
          region: "cn-north-1",
          accessKeyId: "AKIAIOSFODNN7EXAMPLE",
          originationIdentity: "pool-123",
        },
        providerSecrets: {
          secretAccessKey: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        },
      },
      isSensitive: false,
    });

    expect(httpSpy.mock.calls[1]![0].url).toBe(
      "https://sms-voice.cn-north-1.amazonaws.com.cn/",
    );
  });

  test("supports Server IAM Role (IRSA/IMDSv2) for global scope, refuses it for project scope, and uses AmazonSesProjectRole for project IAM Role", async () => {
    httpSpy.mockResolvedValue({
      status: 200,
      headers: {},
      bodyText: JSON.stringify({ MessageId: "eum-iam-1" }),
      attempts: 1,
    });

    const chainCreds: AwsChainCredentials = {
      accessKeyId: "ASIASERVERROLEEXAMPLE",
      secretAccessKey: "server-temp-secret-key",
      sessionToken: "server-session-token-xyz",
      expiresAt: new Date(Date.now() + 3600_000),
      source: "web-identity",
    };

    const chainSpy: SpyInstance<AwsDefaultCredentialChain["getCredentials"]> =
      jest
        .spyOn(AwsDefaultCredentialChain.getShared(), "getCredentials")
        .mockResolvedValue(chainCreds);

    // 1. Global scope with Server IAM Role succeeds and includes X-Amz-Security-Token
    await AwsEndUserMessagingSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "Global IRSA test",
      config: {
        providerType: CallAndSmsProviderType.AwsEndUserMessaging,
        providerConfig: {
          region: "us-east-1",
          authenticationType: "Server IAM Role",
          originationIdentity: "+14155550100",
        },
        providerSecrets: {},
      },
      isSensitive: false,
    });

    expect(chainSpy).toHaveBeenCalledTimes(1);
    expect(httpSpy.mock.calls[0]![0].headers!["X-Amz-Security-Token"]).toBe(
      "server-session-token-xyz",
    );

    // 2. Project-scoped config attempting Server IAM Role MUST be refused
    await expect(
      AwsEndUserMessagingSmsProvider.sendSms({
        to: new Phone("+15551234567"),
        message: "Blocked project server role",
        projectId: ObjectID.generate(),
        config: {
          providerType: CallAndSmsProviderType.AwsEndUserMessaging,
          configId: ObjectID.generate().toString(),
          providerConfig: {
            region: "us-east-1",
            authenticationType: "Server IAM Role",
            originationIdentity: "+14155550100",
          },
          providerSecrets: {},
        },
        isSensitive: false,
      }),
    ).rejects.toBeInstanceOf(BadDataException);

    // 3. Project-scoped config with IAM Role ARN assumes cross-account role via AmazonSesProjectRole
    const roleSession: AmazonSesRoleSession = {
      credentials: {
        accessKeyId: "ASIAPROJECTROLEEXAMP",
        secretAccessKey: "proj-temp-secret-key",
        sessionToken: "proj-session-token-abc",
      },
      key: "session-key-1",
    };
    const roleSpy: SpyInstance<typeof AmazonSesProjectRole.getSession> = jest
      .spyOn(AmazonSesProjectRole, "getSession")
      .mockResolvedValue(roleSession);

    const projectId: ObjectID = ObjectID.generate();
    const configId: string = ObjectID.generate().toString();

    await AwsEndUserMessagingSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "Project cross-account role SMS",
      projectId,
      config: {
        providerType: CallAndSmsProviderType.AwsEndUserMessaging,
        configId,
        providerConfig: {
          region: "eu-west-1",
          authenticationType: "IAM Role",
          roleArn: "arn:aws:iam::123456789012:role/OneUptimeSms",
          originationIdentity: "+442079460958",
        },
        providerSecrets: {},
      },
      isSensitive: false,
    });

    expect(roleSpy).toHaveBeenCalledWith({
      projectId: projectId.toString(),
      configId,
      roleArn: "arn:aws:iam::123456789012:role/OneUptimeSms",
      region: "eu-west-1",
    });
    expect(httpSpy.mock.calls[1]![0].headers!["X-Amz-Security-Token"]).toBe(
      "proj-session-token-abc",
    );
  });

  test("AwsEndUserMessagingCallProvider sends escaped Polly SSML and maps language to Polly VoiceId", async () => {
    expect(buildPollySsml('DB <primary> & "replica"\nCheck now')).toBe(
      '<speak>DB &lt;primary&gt; &amp; &quot;replica&quot;<break time="400ms"/>Check now</speak>',
    );
    expect(resolvePollyVoiceId("", "de-DE")).toBe("VICKI");
    expect(resolvePollyVoiceId("Joanna", "de-DE")).toBe("JOANNA");

    httpSpy.mockResolvedValue({
      status: 200,
      headers: {},
      bodyText: JSON.stringify({ MessageId: "voice-call-777" }),
      attempts: 1,
    });

    const callRequest: CallRequest = {
      to: new Phone("+49301234567"),
      data: [{ sayMessage: "Alert in English" }],
    };

    const res: CallProviderSendResult =
      await AwsEndUserMessagingCallProvider.makeCall({
        callRequest,
        spokenMessage: "Alert in English",
        inLanguage: {
          language: "de",
          message: "Alarm: Dienst A & B ausgefallen\nBitte prüfen",
        },
        config: {
          providerType: CallAndSmsProviderType.AwsEndUserMessaging,
          providerConfig: {
            region: "eu-central-1",
            accessKeyId: "AKIAIOSFODNN7EXAMPLE",
            voiceOriginationIdentity: "+49309999999",
          },
          providerSecrets: {
            secretAccessKey: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
          },
        },
        callLogId: ObjectID.generate(),
        isSensitive: false,
      });

    expect(res.status).toBe(CallStatus.Success);
    expect(res.providerCallId).toBe("voice-call-777");
    const req: ProviderHttpRequest = httpSpy.mock.calls[0]![0];
    expect(req.headers!["X-Amz-Target"]).toBe(
      "PinpointSMSVoiceV2.SendVoiceMessage",
    );
    const body: Record<string, unknown> = JSON.parse(req.body!) as Record<
      string,
      unknown
    >;
    expect(body["VoiceId"]).toBe("VICKI");
    expect(body["MessageBodyTextType"]).toBe("SSML");
    expect(body["MessageBody"]).toBe(
      '<speak>Alarm: Dienst A &amp; B ausgefallen<break time="400ms"/>Bitte prüfen</speak>',
    );
  });

  test("AmazonSnsSmsProvider sends SigV4 Query Publish, parses XML MessageId, and scrubs secret on XML errors", async () => {
    httpSpy.mockResolvedValueOnce({
      status: 200,
      headers: {},
      bodyText:
        "<PublishResponse><PublishResult><MessageId>sns-id-8811</MessageId></PublishResult></PublishResponse>",
      attempts: 1,
    });

    const res: SmsProviderSendResult = await AmazonSnsSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "SNS alert: API 5xx spike",
      config: {
        providerType: CallAndSmsProviderType.AmazonSns,
        providerConfig: {
          region: "us-west-2",
          accessKeyId: "AKIAIOSFODNN7EXAMPLE",
          senderId: "OneUptime",
          smsType: "Transactional",
          maxPrice: "0.10",
        },
        providerSecrets: {
          secretAccessKey: "sns-super-secret-access-key-999",
        },
      },
      isSensitive: false,
    });

    expect(res.status).toBe(SmsStatus.Sent);
    expect(res.providerMessageId).toBe("sns-id-8811");
    const req: ProviderHttpRequest = httpSpy.mock.calls[0]![0];
    expect(req.url).toBe("https://sns.us-west-2.amazonaws.com/");
    expect(req.headers!["Authorization"]).toContain(
      "/us-west-2/sns/aws4_request",
    );
    expect(req.body).toContain("Action=Publish");
    expect(req.body).toContain("PhoneNumber=%2B15551234567");
    expect(req.body).toContain("AWS.SNS.SMS.SenderID");
    expect(req.body).toContain("OneUptime");

    // XML error response scrubs secret key
    httpSpy.mockResolvedValueOnce({
      status: 403,
      headers: {},
      bodyText:
        "<ErrorResponse><Error><Code>InvalidClientTokenId</Code><Message>Bad key sns-super-secret-access-key-999</Message></Error></ErrorResponse>",
      attempts: 1,
    });

    let errThrown: unknown = null;
    try {
      await AmazonSnsSmsProvider.sendSms({
        to: new Phone("+15551234567"),
        message: "Fail test",
        config: {
          providerType: CallAndSmsProviderType.AmazonSns,
          providerConfig: {
            region: "us-west-2",
            accessKeyId: "AKIAIOSFODNN7EXAMPLE",
          },
          providerSecrets: {
            secretAccessKey: "sns-super-secret-access-key-999",
          },
        },
        isSensitive: false,
      });
    } catch (err: unknown) {
      errThrown = err;
    }

    expect(errThrown).toBeInstanceOf(BadDataException);
    expect((errThrown as Error).message).toContain("InvalidClientTokenId");
    expect((errThrown as Error).message).not.toContain(
      "sns-super-secret-access-key-999",
    );
  });

  test("AwsDeliveryCallback enforces token auth, validates SNS SubscribeURL, and processes delivery notifications", async () => {
    expect(
      isValidAwsSnsSubscribeUrl(
        "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&Token=abc",
      ),
    ).toBe(true);
    expect(
      isValidAwsSnsSubscribeUrl("https://evil.example.com/?Action=Confirm"),
    ).toBe(false);
    expect(mapAwsSmsEventToStatus("TEXT_DELIVERED")).toBe(SmsStatus.Delivered);
    expect(mapAwsSmsEventToStatus("TEXT_CARRIER_BLOCKED")).toBe(
      SmsStatus.Undelivered,
    );

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.AwsEndUserMessaging,
        providerConfig: { region: "us-east-1" },
        providerSecrets: { webhookVerifyToken: "verify-tok-123456" },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);

    // 1. Wrong token -> 403
    const forbidden: { statusCode: number; message: string } =
      await processAwsSmsStatusCallback({
        token: "wrong-token",
        body: {},
      });
    expect(forbidden.statusCode).toBe(403);

    // 2. SNS SubscriptionConfirmation with spoofed URL -> 400
    const badConfirm: { statusCode: number; message: string } =
      await processAwsSmsStatusCallback({
        token: "verify-tok-123456",
        body: {
          Type: "SubscriptionConfirmation",
          SubscribeURL: "https://attacker.example/steal",
        },
      });
    expect(badConfirm.statusCode).toBe(400);

    // 3. Valid SNS SubscriptionConfirmation -> GETs SubscribeURL
    httpSpy.mockResolvedValueOnce({
      status: 200,
      headers: {},
      bodyText: "<ConfirmSubscriptionResponse/>",
      attempts: 1,
    });
    const okConfirm: { statusCode: number; message: string } =
      await processAwsSmsStatusCallback({
        token: "verify-tok-123456",
        body: {
          Type: "SubscriptionConfirmation",
          SubscribeURL:
            "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&Token=xyz",
        },
      });
    expect(okConfirm.statusCode).toBe(200);
    expect(httpSpy).toHaveBeenCalledTimes(1);

    // 4. SNS Notification carrying TEXT_DELIVERED updates SmsLog, metrics, and on-call timeline
    const smsLogId: ObjectID = ObjectID.generate();
    const timelineId: ObjectID = ObjectID.generate();
    const smsProjectId: ObjectID = ObjectID.generate();
    const foreignProjectId: ObjectID = ObjectID.generate();

    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue({
      id: smsLogId,
      projectId: smsProjectId,
      providerType: CallAndSmsProviderType.AwsEndUserMessaging,
      status: SmsStatus.Sent,
      userOnCallLogTimelineId: timelineId,
      createdAt: new Date(Date.now() - 1000),
    } as unknown as SmsLog);
    const casSpy: SpyInstance<
      typeof SmsLogService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});
    const timelineSpy: SpyInstance<
      typeof OnCallNotificationStatus.recordProviderReport
    > = jest
      .spyOn(OnCallNotificationStatus, "recordProviderReport")
      .mockResolvedValue(true);

    const notifResult: { statusCode: number; message: string } =
      await processAwsSmsStatusCallback({
        token: "verify-tok-123456",
        body: {
          Type: "Notification",
          Message: JSON.stringify({
            eventType: "TEXT_DELIVERED",
            messageId: "eum-msg-999",
            context: { oneuptimeSmsLogId: smsLogId.toString() },
            messageStatusDescription: "Message has been delivered",
          }),
        },
      });

    expect(notifResult.statusCode).toBe(200);
    expect(casSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: smsLogId,
        data: expect.objectContaining({ status: SmsStatus.Delivered }),
      }),
    );
    // Came in on the installation's own SNS subscription: its account.
    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.AwsEndUserMessaging,
        providerConfig: NotificationProviderConfig.Global,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );
    expect(timelineSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        userOnCallLogTimelineId: timelineId,
        status: UserNotificationStatus.Sent,
      }),
    );

    /*
     * 5. Came in on a project's own SNS subscription, by its token: the SMS
     * went out on the project's account. SNS reports to one address for the
     * account, so the token it came in on names the account.
     */
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([
      {
        projectId: smsProjectId,
        providerSecrets: JSON.stringify({
          webhookVerifyToken: "project-verify-tok-654321",
        }),
      } as unknown as ProjectCallSMSConfig,
      {
        projectId: foreignProjectId,
        providerSecrets: JSON.stringify({
          webhookVerifyToken: "foreign-project-verify-tok",
        }),
      } as unknown as ProjectCallSMSConfig,
    ]);

    const projectResult: { statusCode: number; message: string } =
      await processAwsSmsStatusCallback({
        token: "project-verify-tok-654321",
        body: {
          Type: "Notification",
          Message: JSON.stringify({
            eventType: "TEXT_DELIVERED",
            messageId: "eum-msg-1000",
            context: { oneuptimeSmsLogId: smsLogId.toString() },
          }),
        },
      });

    expect(projectResult.statusCode).toBe(200);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.AwsEndUserMessaging,
        providerConfig: NotificationProviderConfig.Project,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // 6. Cross-tenant isolation: another project's webhookVerifyToken must be rejected (403)
    const casCallsBeforeForeign: number = casSpy.mock.calls.length;
    const timelineCallsBeforeForeign: number = timelineSpy.mock.calls.length;
    const foreignResult: { statusCode: number; message: string } =
      await processAwsSmsStatusCallback({
        token: "foreign-project-verify-tok",
        body: {
          Type: "Notification",
          Message: JSON.stringify({
            eventType: "TEXT_INVALID",
            messageId: "eum-msg-1001",
            context: { oneuptimeSmsLogId: smsLogId.toString() },
          }),
        },
      });

    expect(foreignResult.statusCode).toBe(403);
    expect(casSpy.mock.calls.length).toBe(casCallsBeforeForeign);
    expect(timelineSpy.mock.calls.length).toBe(timelineCallsBeforeForeign);
  });

  /*
   * A final status is counted for the project its log names, which
   * OneUptime Health > Delivery counts the projects a failure affects by
   * (#13447): found by the log id the SMS carried, or by AWS's message id.
   */
  test("AwsDeliveryCallback counts an SMS's final status for the project of the log it read", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const smsLogId: ObjectID = ObjectID.generate();

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.AwsEndUserMessaging,
        providerConfig: { region: "us-east-1" },
        providerSecrets: { webhookVerifyToken: "verify-tok-123456" },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);
    const smsLog: SmsLog = {
      id: smsLogId,
      projectId: projectId,
      status: SmsStatus.Sent,
      createdAt: new Date(Date.now() - 1000),
    } as unknown as SmsLog;
    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue(smsLog);
    jest.spyOn(SmsLogService, "findOneBy").mockResolvedValue(smsLog);
    jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    for (const event of [
      {
        eventType: "TEXT_CARRIER_UNREACHABLE",
        messageId: "eum-msg-2001",
        context: { oneuptimeSmsLogId: smsLogId.toString() },
      },
      { eventType: "TEXT_CARRIER_UNREACHABLE", messageId: "eum-msg-2001" },
    ]) {
      await processAwsSmsStatusCallback({
        token: "verify-tok-123456",
        body: { Type: "Notification", Message: JSON.stringify(event) },
      });
      expect(metricsSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({
          provider: NotificationDeliveryProvider.AwsEndUserMessaging,
          status: NotificationDeliveryStatus.Undelivered,
          projectId: projectId,
        }),
      );
    }

    expect(metricsSpy).toHaveBeenCalledTimes(2);
  });

  /*
   * A final status is counted by the report whose write moved the log into
   * it (ProviderReportWrite, #13497): the same event SNS delivers again
   * counts nothing more, and neither does a copy whose write lost to the
   * other.
   */
  test("AwsDeliveryCallback counts an SMS's final status once: not for an event sent again, nor for one whose write lost", async () => {
    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.AwsEndUserMessaging,
        providerConfig: { region: "us-east-1" },
        providerSecrets: { webhookVerifyToken: "verify-tok-123456" },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const report: (row: MessageLogRow) => Promise<void> = async (
      row: MessageLogRow,
    ): Promise<void> => {
      await processAwsSmsStatusCallback({
        token: "verify-tok-123456",
        body: {
          Type: "Notification",
          Message: JSON.stringify({
            eventType: "TEXT_DELIVERED",
            messageId: "eum-msg-3001",
            context: { oneuptimeSmsLogId: row.id.toString() },
          }),
        },
      });
    };

    const sms: MessageLogRow = new MessageLogRow({ status: SmsStatus.Sent });
    sms.standIn(SmsLogService);
    await report(sms);
    await report(sms);

    expect(sms.columns.status).toBe(SmsStatus.Delivered);
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.AwsEndUserMessaging,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // Two copies at once: the other copy wrote between this read and this write.
    const raced: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
    });
    raced.standIn(SmsLogService);
    raced.landFirst({ status: SmsStatus.Delivered });
    await report(raced);

    expect(metricsSpy).toHaveBeenCalledTimes(1);
  });
});
