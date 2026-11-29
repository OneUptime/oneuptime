import ComponentCode, { RunOptions, RunReturnType } from "../../ComponentCode";
import { getChatMessageNotSent } from "../OtherSystemSaidNothing";
import {
  executeWithStepRetry,
  isRetryableHttpStatus,
  readStepRetrySettings,
  StepRetrySettings,
} from "../RetryHelper";
import WorkspaceProjectAuthToken, {
  SlackMiscData,
} from "../../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import HTTPErrorResponse from "../../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../../Types/API/HTTPResponse";
import URL from "../../../../../Types/API/URL";
import APIException from "../../../../../Types/Exception/ApiException";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../../Types/JSON";
import ComponentMetadata, {
  Port,
} from "../../../../../Types/Workflow/Component";
import ComponentID from "../../../../../Types/Workflow/ComponentID";
import SlackComponents from "../../../../../Types/Workflow/Components/Slack";
import WorkspaceMessagePayload, {
  WorkspacePayloadMarkdown,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../../Types/Workspace/WorkspaceType";
import WorkspaceProjectAuthTokenService from "../../../../Services/WorkspaceProjectAuthTokenService";
import { WorkspaceSendMessageResponse } from "../../../../Utils/Workspace/WorkspaceBase";
import SlackUtil from "../../../../Utils/Workspace/Slack/Slack";
import CaptureSpan from "../../../../Utils/Telemetry/CaptureSpan";

const SLACK_CHANNEL_ID_PATTERN: RegExp = /^[CGD][A-Z0-9]{7,}$/i;

export default class SendMessageToChannel extends ComponentCode {
  public constructor() {
    super();

    const Component: ComponentMetadata | undefined = SlackComponents.find(
      (i: ComponentMetadata) => {
        return i.id === ComponentID.SlackSendMessageToChannel;
      },
    );

    if (!Component) {
      throw new BadDataException("Component not found.");
    }

    this.setMetadata(Component);
  }

  @CaptureSpan()
  public override async run(
    args: JSONObject,
    options: RunOptions,
  ): Promise<RunReturnType> {
    const successPort: Port | undefined = this.getMetadata().outPorts.find(
      (p: Port) => {
        return p.id === "success";
      },
    );

    if (!successPort) {
      throw options.onError(new BadDataException("Success port not found"));
    }

    const errorPort: Port | undefined = this.getMetadata().outPorts.find(
      (p: Port) => {
        return p.id === "error";
      },
    );

    if (!errorPort) {
      throw options.onError(new BadDataException("Error port not found"));
    }

    if (!args["text"]) {
      throw options.onError(new BadDataException("Slack message not found"));
    }

    const messageText: string = args["text"].toString();
    const retrySettings: StepRetrySettings = readStepRetrySettings(args);
    const connectedChannel: string = args["channel-name"]
      ? args["channel-name"].toString().trim()
      : "";

    if (connectedChannel) {
      return await this.sendViaConnectedWorkspace({
        channelTarget: connectedChannel,
        messageText,
        retrySettings,
        options,
        successPort,
        errorPort,
      });
    }

    if (!args["webhook-url"]) {
      throw options.onError(
        new BadDataException(
          "Provide either a Connected Slack Channel or a Slack Webhook URL.",
        ),
      );
    }

    /*
     * Pin the target to Slack's own incoming-webhook endpoint. Without this the
     * component POSTs from the API server to any URL a workflow author types -
     * the SSRF reported as GHSA-v5xh-rw9h-77fv against the API components.
     */
    if (
      !SlackUtil.isValidSlackIncomingWebhookUrl(
        args["webhook-url"]?.toString() as string,
      )
    ) {
      throw options.onError(
        new BadDataException(
          "Slack Webhook URL must start with https://hooks.slack.com/services/",
        ),
      );
    }

    const webhookUrl: URL = URL.fromString(
      args["webhook-url"]?.toString() as string,
    );

    let apiResult: HTTPResponse<JSONObject> | HTTPErrorResponse | null = null;

    try {
      // https://api.slack.com/messaging/webhooks#advanced_message_formatting
      apiResult = await executeWithStepRetry({
        settings: retrySettings,
        options,
        shouldRetryResult: (
          res: HTTPResponse<JSONObject> | HTTPErrorResponse,
        ): boolean => {
          return (
            res instanceof HTTPErrorResponse &&
            isRetryableHttpStatus(res.statusCode)
          );
        },
        run: async (): Promise<
          HTTPResponse<JSONObject> | HTTPErrorResponse
        > => {
          return await SlackUtil.sendMessageToChannelViaIncomingWebhook({
            url: webhookUrl,
            text: messageText,
            // The workflow's own request, not a notification: not counted.
            isNotification: false,
          });
        },
      });

      if (apiResult instanceof HTTPErrorResponse) {
        return Promise.resolve({
          returnValues: {
            error: apiResult.message || getChatMessageNotSent("Slack"),
          },
          executePort: errorPort,
        });
      }
      return Promise.resolve({
        returnValues: {},
        executePort: successPort,
      });
    } catch (err) {
      if (err instanceof HTTPErrorResponse) {
        return Promise.resolve({
          returnValues: {
            error: err.message || getChatMessageNotSent("Slack"),
          },
          executePort: errorPort,
        });
      }

      throw options.onError(new APIException("Something wrong happened."));
    }
  }

  private async sendViaConnectedWorkspace(data: {
    channelTarget: string;
    messageText: string;
    retrySettings: StepRetrySettings;
    options: RunOptions;
    successPort: Port;
    errorPort: Port;
  }): Promise<RunReturnType> {
    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.options.projectId,
        workspaceType: WorkspaceType.Slack,
      });

    if (!projectAuth || !projectAuth.authToken) {
      return {
        returnValues: {
          error:
            "Slack is not connected for this project. Connect Slack in Project Settings, or provide a Slack Incoming Webhook URL.",
        },
        executePort: data.errorPort,
      };
    }

    const strippedChannel: string = data.channelTarget.replace(/^#/, "").trim();

    if (!strippedChannel) {
      return {
        returnValues: {
          error: "Connected Slack Channel cannot be empty.",
        },
        executePort: data.errorPort,
      };
    }

    const isChannelId: boolean = SLACK_CHANNEL_ID_PATTERN.test(strippedChannel);
    const miscData: SlackMiscData | undefined = projectAuth.miscData as
      | SlackMiscData
      | undefined;

    const payload: WorkspaceMessagePayload = {
      _type: "WorkspaceMessagePayload",
      workspaceType: WorkspaceType.Slack,
      channelNames: isChannelId ? [] : [strippedChannel],
      channelIds: isChannelId ? [strippedChannel] : [],
      text: data.messageText,
      messageBlocks: [
        {
          _type: "WorkspacePayloadMarkdown",
          text: data.messageText,
        } as WorkspacePayloadMarkdown,
      ],
    };

    try {
      const response: WorkspaceSendMessageResponse = await executeWithStepRetry(
        {
          settings: data.retrySettings,
          options: data.options,
          run: async (): Promise<WorkspaceSendMessageResponse> => {
            return await SlackUtil.sendMessage({
              workspaceMessagePayload: payload,
              authToken: projectAuth.authToken!,
              userId: miscData?.botUserId || "",
              projectId: data.options.projectId,
            });
          },
        },
      );

      if (
        response.errors &&
        response.errors.length > 0 &&
        (!response.threads || response.threads.length === 0)
      ) {
        return {
          returnValues: {
            error: response.errors[0]!.error || getChatMessageNotSent("Slack"),
          },
          executePort: data.errorPort,
        };
      }

      return {
        returnValues: {},
        executePort: data.successPort,
      };
    } catch (err: unknown) {
      const message: string =
        err instanceof Error ? err.message : getChatMessageNotSent("Slack");

      return {
        returnValues: {
          error: message,
        },
        executePort: data.errorPort,
      };
    }
  }
}
