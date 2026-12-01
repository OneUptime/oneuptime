import ForEachComponent from "../../../../../Server/Types/Workflow/Components/ForEach/ForEach";
import MicrosoftTeamsSendMessage from "../../../../../Server/Types/Workflow/Components/MicrosoftTeams/SendMessageToChannel";
import RunRunbookComponent from "../../../../../Server/Types/Workflow/Components/Runbook/RunRunbook";
import SlackSendMessage from "../../../../../Server/Types/Workflow/Components/Slack/SendMessageToChannel";
import TransformDataComponent from "../../../../../Server/Types/Workflow/Components/Transform/TransformData";
import {
  RunOptions,
  RunReturnType,
} from "../../../../../Server/Types/Workflow/ComponentCode";
import WorkspaceProjectAuthTokenService from "../../../../../Server/Services/WorkspaceProjectAuthTokenService";
import RunbookStarter, {
  RunbookStartRefusal,
} from "../../../../../Server/Utils/Runbook/RunbookStarter";
import MicrosoftTeamsUtil from "../../../../../Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import SlackUtil from "../../../../../Server/Utils/Workspace/Slack/Slack";
import WorkspaceProjectAuthToken from "../../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import HTTPResponse from "../../../../../Types/API/HTTPResponse";
import Exception from "../../../../../Types/Exception/Exception";
import ObjectID from "../../../../../Types/ObjectID";
import RunbookTriggerType from "../../../../../Types/Runbook/RunbookTriggerType";
import { ForEachOperation } from "../../../../../Types/Workflow/Components/ForEach";
import {
  TransformDateFormat,
  TransformOperation,
} from "../../../../../Types/Workflow/Components/Transform";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const WORKFLOW_ID: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);
const WORKFLOW_LOG_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const RUNBOOK_ID: ObjectID = new ObjectID(
  "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
);

function makeOptions(): RunOptions {
  return {
    log: (): void => {
      return undefined;
    },
    workflowLogId: WORKFLOW_LOG_ID,
    workflowId: WORKFLOW_ID,
    projectId: PROJECT_ID,
    onError: (err: Exception): Exception => {
      return err;
    },
    executeWorkflow: async (): Promise<void> => {},
  };
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("TransformData workflow component", () => {
  const component: TransformDataComponent = new TransformDataComponent();

  test("applies fallback default when input is empty or whitespace", async () => {
    const emptyRes: RunReturnType = await component.run(
      {
        operation: TransformOperation.Default,
        input: "   ",
        fallback: "Unknown",
      },
      makeOptions(),
    );
    expect(emptyRes.executePort?.id).toBe("success");
    expect(emptyRes.returnValues["result"]).toBe("Unknown");

    const presentRes: RunReturnType = await component.run(
      {
        operation: TransformOperation.Default,
        input: "SEV-1",
        fallback: "Unknown",
      },
      makeOptions(),
    );
    expect(presentRes.returnValues["result"]).toBe("SEV-1");
  });

  test("formats dates across ISO, date-only, time-only, and unix seconds", async () => {
    const input: string = "2026-05-01T14:30:45.000Z";

    const dateOnly: RunReturnType = await component.run(
      {
        operation: TransformOperation.FormatDate,
        input,
        "date-format": TransformDateFormat.DateOnly,
      },
      makeOptions(),
    );
    expect(dateOnly.executePort?.id).toBe("success");
    expect(dateOnly.returnValues["result"]).toBe("2026-05-01");

    const timeOnly: RunReturnType = await component.run(
      {
        operation: TransformOperation.FormatDate,
        input,
        "date-format": TransformDateFormat.TimeOnly,
      },
      makeOptions(),
    );
    expect(timeOnly.returnValues["result"]).toBe("14:30:45");

    const unixSeconds: RunReturnType = await component.run(
      {
        operation: TransformOperation.FormatDate,
        input,
        "date-format": TransformDateFormat.UnixSeconds,
      },
      makeOptions(),
    );
    expect(unixSeconds.returnValues["result"]).toBe(1777645845);

    const invalidDate: RunReturnType = await component.run(
      {
        operation: TransformOperation.FormatDate,
        input: "not-a-date",
        "date-format": TransformDateFormat.ISO,
      },
      makeOptions(),
    );
    expect(invalidDate.executePort?.id).toBe("error");
  });

  test("supports regex extract, replace, split, join, case, and trim operations", async () => {
    const extracted: RunReturnType = await component.run(
      {
        operation: TransformOperation.RegexExtract,
        input: "Alert INC-4291 on web-01",
        pattern: "INC-(\\d+)",
      },
      makeOptions(),
    );
    expect(extracted.executePort?.id).toBe("success");
    expect(extracted.returnValues["result"]).toBe("4291");
    expect(extracted.returnValues["matched"]).toBe(true);

    const replaced: RunReturnType = await component.run(
      {
        operation: TransformOperation.Replace,
        input: "prod-us-east-1",
        search: "prod",
        replacement: "staging",
      },
      makeOptions(),
    );
    expect(replaced.returnValues["result"]).toBe("staging-us-east-1");

    const split: RunReturnType = await component.run(
      {
        operation: TransformOperation.Split,
        input: "api, web, db",
        delimiter: ",",
      },
      makeOptions(),
    );
    expect(split.returnValues["result"]).toEqual(["api", "web", "db"]);

    const joined: RunReturnType = await component.run(
      {
        operation: TransformOperation.Join,
        input: ["api", "web", "db"],
        "join-delimiter": " | ",
      },
      makeOptions(),
    );
    expect(joined.returnValues["result"]).toBe("api | web | db");

    const lowered: RunReturnType = await component.run(
      { operation: TransformOperation.Lowercase, input: "HELLO" },
      makeOptions(),
    );
    expect(lowered.returnValues["result"]).toBe("hello");

    const uppered: RunReturnType = await component.run(
      { operation: TransformOperation.Uppercase, input: "hello" },
      makeOptions(),
    );
    expect(uppered.returnValues["result"]).toBe("HELLO");

    const trimmed: RunReturnType = await component.run(
      { operation: TransformOperation.Trim, input: "  ok \n " },
      makeOptions(),
    );
    expect(trimmed.returnValues["result"]).toBe("ok");
  });
});

describe("ForEach workflow component", () => {
  const component: ForEachComponent = new ForEachComponent();

  test("maps templates over objects using {{@index}} and property paths", async () => {
    const res: RunReturnType = await component.run(
      {
        items: [
          { title: "API latency", severity: "High" },
          { title: "DB pool", severity: "Critical" },
        ],
        operation: ForEachOperation.MapTemplate,
        template: "{{@index}}: {{title}} ({{severity}})",
        delimiter: "\n",
      },
      makeOptions(),
    );

    expect(res.executePort?.id).toBe("success");
    expect(res.returnValues["count"]).toBe(2);
    expect(res.returnValues["first"]).toBe("0: API latency (High)");
    expect(res.returnValues["joined"]).toBe(
      "0: API latency (High)\n1: DB pool (Critical)",
    );
  });

  test("extracts nested fields (pluck) and filters matching items", async () => {
    const plucked: RunReturnType = await component.run(
      {
        items: [
          { service: { name: "checkout" } },
          { service: { name: "billing" } },
        ],
        operation: ForEachOperation.Pluck,
        "field-path": "service.name",
      },
      makeOptions(),
    );
    expect(plucked.executePort?.id).toBe("success");
    expect(plucked.returnValues["results"]).toEqual(["checkout", "billing"]);

    const filtered: RunReturnType = await component.run(
      {
        items: [
          { id: 1, status: "open" },
          { id: 2, status: "closed" },
          { id: 3, status: "open" },
        ],
        operation: ForEachOperation.Filter,
        "filter-field": "status",
        "filter-value": "open",
      },
      makeOptions(),
    );
    expect(filtered.executePort?.id).toBe("success");
    expect(filtered.returnValues["count"]).toBe(2);

    const empty: RunReturnType = await component.run(
      {
        items: [{ id: 2, status: "closed" }],
        operation: ForEachOperation.Filter,
        "filter-field": "status",
        "filter-value": "open",
      },
      makeOptions(),
    );
    expect(empty.executePort?.id).toBe("empty");
    expect(empty.returnValues["count"]).toBe(0);
  });
});

describe("RunRunbook workflow component", () => {
  const component: RunRunbookComponent = new RunRunbookComponent();

  test("starts a runbook with RunbookTriggerType.Workflow, inputs, and incident linkage", async () => {
    const startSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(RunbookStarter, "start")
      .mockResolvedValue({
        isStarted: true,
        execution: {
          _id: "99999999-9999-4999-8999-999999999999",
          status: "Queued",
        },
      } as never);

    const res: RunReturnType = await component.run(
      {
        runbookId: RUNBOOK_ID.toString(),
        inputs: '{"service":"checkout"}',
        incidentId: INCIDENT_ID.toString(),
      },
      makeOptions(),
    );

    expect(res.executePort?.id).toBe("out");
    expect(res.returnValues["runbookExecutionId"]).toBe(
      "99999999-9999-4999-8999-999999999999",
    );
    expect(res.returnValues["status"]).toBe("Queued");
    expect(startSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        runbookId: RUNBOOK_ID,
        trigger: RunbookTriggerType.Workflow,
        inputs: { service: "checkout" },
        linkage: { incidentId: INCIDENT_ID },
      }),
    );
  });

  test("routes refusals from RunbookStarter to the error port", async () => {
    jest.spyOn(RunbookStarter, "start").mockResolvedValue({
      isStarted: false,
      refusal: RunbookStartRefusal.TurnedOff,
    } as never);

    const res: RunReturnType = await component.run(
      { runbookId: RUNBOOK_ID.toString() },
      makeOptions(),
    );

    expect(res.executePort?.id).toBe("error");
    expect(String(res.returnValues["error"] || "")).toBeTruthy();
  });
});

describe("Connected workspace messaging in Slack & Microsoft Teams workflow components", () => {
  test("Slack sends via connected WorkspaceProjectAuthToken when channel-name is provided", async () => {
    const auth: WorkspaceProjectAuthToken = new WorkspaceProjectAuthToken();
    auth.authToken = "xoxb-test-token";
    auth.miscData = { botUserId: "U123456" };

    jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
      .mockResolvedValue(auth);
    const sendSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SlackUtil, "sendMessage")
      .mockResolvedValue({
        threads: [{ threadId: "1700000000.000100", channelId: "C01234567" }],
        workspaceType: "Slack",
      } as never);

    const slack: SlackSendMessage = new SlackSendMessage();
    const res: RunReturnType = await slack.run(
      {
        "channel-name": "C01234567",
        text: "Deployment finished",
      },
      makeOptions(),
    );

    expect(res.executePort?.id).toBe("success");
    expect(sendSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        authToken: "xoxb-test-token",
        userId: "U123456",
      }),
    );
  });

  test("Slack keeps incoming webhook URL path working when no connected channel is given", async () => {
    const webhookSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SlackUtil, "sendMessageToChannelViaIncomingWebhook")
      .mockResolvedValue(new HTTPResponse(200, {}, {}));

    const slack: SlackSendMessage = new SlackSendMessage();
    const res: RunReturnType = await slack.run(
      {
        "webhook-url": "https://hooks.slack.com/services/T000/B000/XXXX",
        text: "Legacy webhook alert",
      },
      makeOptions(),
    );

    expect(res.executePort?.id).toBe("success");
    expect(webhookSpy).toHaveBeenCalledTimes(1);
  });

  test("Slack routes to error port when connected channel is set but Slack is not connected", async () => {
    jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
      .mockResolvedValue(null);

    const slack: SlackSendMessage = new SlackSendMessage();
    const res: RunReturnType = await slack.run(
      { "channel-name": "#incidents", text: "Hello" },
      makeOptions(),
    );

    expect(res.executePort?.id).toBe("error");
    expect(String(res.returnValues["error"])).toContain("Slack");
  });

  test("Microsoft Teams sends via connected WorkspaceProjectAuthToken when channel-name is provided", async () => {
    const auth: WorkspaceProjectAuthToken = new WorkspaceProjectAuthToken();
    auth.authToken = "teams-token";
    auth.miscData = { teamId: "team-abc" };

    jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
      .mockResolvedValue(auth);
    const sendSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(MicrosoftTeamsUtil, "sendMessage")
      .mockResolvedValue({
        threads: [{ threadId: "msg-1", channelId: "19:abc@thread.tacv2" }],
        workspaceType: "MicrosoftTeams",
      } as never);

    const teams: MicrosoftTeamsSendMessage = new MicrosoftTeamsSendMessage();
    const res: RunReturnType = await teams.run(
      {
        "channel-name": "19:abc@thread.tacv2",
        text: "Incident acknowledged",
      },
      makeOptions(),
    );

    expect(res.executePort?.id).toBe("success");
    expect(sendSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        authToken: "teams-token",
        projectId: PROJECT_ID,
      }),
    );
  });
});
