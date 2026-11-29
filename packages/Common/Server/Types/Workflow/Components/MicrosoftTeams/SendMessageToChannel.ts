import ComponentCode, { RunOptions, RunReturnType } from "../../ComponentCode";
import { getChatMessageNotSent } from "../OtherSystemSaidNothing";
import IncomingWebhookUtils from "../IncomingWebhookUtils";
import {
  executeWithStepRetry,
  isRetryableHttpStatus,
  readStepRetrySettings,
  StepRetrySettings,
} from "../RetryHelper";
import WorkspaceProjectAuthToken, {
  MicrosoftTeamsMiscData,
} from "../../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import MicrosoftTeamsUtil, {
  MICROSOFT_TEAMS_WEBHOOK_DOMAINS,
} from "../../../../Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import { WorkspaceSendMessageResponse } from "../../../../Utils/Workspace/WorkspaceBase";
import WorkspaceProjectAuthTokenService from "../../../../Services/WorkspaceProjectAuthTokenService";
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
import MicrosoftTeamComponents from "../../../../../Types/Workflow/Components/MicrosoftTeams";
import WorkspaceMessagePayload, {
  WorkspacePayloadMarkdown,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../../Types/Workspace/WorkspaceType";
import API from "../../../../../Utils/API";
import CaptureSpan from "../../../../Utils/Telemetry/CaptureSpan";

const TEAMS_CHANNEL_ID_PATTERN: RegExp = /^19:/;

export default class SendMessageToChannel extends ComponentCode {
  public constructor() {
    super();

    const Component: ComponentMetadata | undefined =
      MicrosoftTeamComponents.find((i: ComponentMetadata) => {
        return i.id === ComponentID.MicrosoftTeamsSendMessageToChannel;
      });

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
      throw options.onError(
        new BadDataException("Microsoft teams message not found"),
      );
    }

    const messageText: string = args["text"].toString();
    const retrySettings: StepRetrySettings = readStepRetrySettings(args);
    const connectedChannel: string = args["channel-name"]
      ? args["channel-name"].toString().trim()
      : "";

    if (connectedChannel) {
      return await this.sendViaConnectedWorkspace({
        teamIdArg: args["team-id"] ? args["team-id"].toString().trim() : "",
        channelTarget: connectedChannel,
        messageText,
        retrySettings,
        options,
        successPort,
        errorPort,
      });
    }

    const webhookUrl: URL = IncomingWebhookUtils.getPinnedWebhookUrl({
      args,
      options,
      allowedDomains: MICROSOFT_TEAMS_WEBHOOK_DOMAINS,
      vendorName: "Microsoft Teams",
    });

    let apiResult: HTTPResponse<JSONObject> | HTTPErrorResponse | null = null;

    try {
      // https://github.com/OfficeDev/Microsoft-Teams-Samples/blob/main/samples/incoming-webhook/nodejs/api/server/index.js#L28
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
          return await API.post({
            url: webhookUrl,
            data: {
              type: "message",
              attachments: [
                {
                  contentType: "application/vnd.microsoft.card.adaptive",
                  contentUrl: null,
                  content: {
                    $schema:
                      "http://adaptivecards.io/schemas/adaptive-card.json",
                    msteams: {
                      width: "Full",
                    },
                    type: "AdaptiveCard",
                    version: "1.2",
                    body: [
                      {
                        type: "TextBlock",
                        wrap: true,
                        text: messageText,
                      },
                    ],
                  },
                },
              ],
            },
            /*
             * The host is pinned above; following a redirect would hand the
             * destination back to whoever controls that host.
             */
            options: {
              doNotFollowRedirects: true,
            },
          });
        },
      });

      if (apiResult instanceof HTTPErrorResponse) {
        return Promise.resolve({
          returnValues: {
            error:
              apiResult.message || getChatMessageNotSent("Microsoft Teams"),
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
            error: err.message || getChatMessageNotSent("Microsoft Teams"),
          },
          executePort: errorPort,
        });
      }

      throw options.onError(new APIException("Something wrong happened."));
    }
  }

  private async sendViaConnectedWorkspace(data: {
    teamIdArg: string;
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
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    if (!projectAuth) {
      return {
        returnValues: {
          error:
            "Microsoft Teams is not connected for this project. Connect Microsoft Teams in Project Settings, or provide a Teams Incoming Webhook URL.",
        },
        executePort: data.errorPort,
      };
    }

    const miscData: MicrosoftTeamsMiscData | undefined =
      projectAuth.miscData as MicrosoftTeamsMiscData | undefined;

    let resolvedTeamId: string = data.teamIdArg || miscData?.teamId || "";

    if (!resolvedTeamId && miscData?.availableTeams) {
      const teamIds: Array<string> = Object.keys(miscData.availableTeams);

      if (teamIds.length === 1) {
        resolvedTeamId = teamIds[0]!;
      }
    }

    if (!resolvedTeamId) {
      return {
        returnValues: {
          error:
            "Connected Teams Team is required when posting to a connected Microsoft Teams channel.",
        },
        executePort: data.errorPort,
      };
    }

    const isChannelId: boolean = TEAMS_CHANNEL_ID_PATTERN.test(
      data.channelTarget,
    );

    const payload: WorkspaceMessagePayload = {
      _type: "WorkspaceMessagePayload",
      workspaceType: WorkspaceType.MicrosoftTeams,
      teamId: resolvedTeamId,
      channelNames: isChannelId ? [] : [data.channelTarget],
      channelIds: isChannelId ? [data.channelTarget] : [],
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
            return await MicrosoftTeamsUtil.sendMessage({
              workspaceMessagePayload: payload,
              authToken: projectAuth.authToken || "",
              userId: miscData?.botId || "",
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
            error:
              response.errors[0]!.error ||
              getChatMessageNotSent("Microsoft Teams"),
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
        err instanceof Error
          ? err.message
          : getChatMessageNotSent("Microsoft Teams");

      return {
        returnValues: {
          error: message,
        },
        executePort: data.errorPort,
      };
    }
  }
}
