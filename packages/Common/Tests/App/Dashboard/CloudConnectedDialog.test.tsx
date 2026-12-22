import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import * as React from "react";

/*
 * ONCE AN ACCOUNT IS CONNECTED (#12549): the form used to close on a
 * banner, its logs a sentence in it, and people took for granted that logs
 * were coming. It now closes on a dialog that says what the account
 * collects - its metrics, read from then on, and its logs, which take one
 * more step: what that step makes in the cloud, and that the cloud bills
 * it - with Set up logs, or Not now. Nothing is set up without asking.
 *
 * And what opens behind it: the connection's streaming dialog, in its
 * cloud's way, on its logs - starting from what the stream brings already,
 * so running its command again never stops what streams, and for a
 * connection not read yet, from the account and Regions its test found.
 * Links to it: Cloud > Connect?logs=<id>.
 */

type StreamDialogProps = {
  connection: { id?: { toString: () => string } | null; provider?: string };
  forLogs?: boolean;
  onClose: () => void;
  onChanged: () => void;
};

const mockStreamDialogs: Array<{ kind: string; props: StreamDialogProps }> = [];

function mockStreamDialog(kind: string): {
  __esModule: true;
  default: (props: StreamDialogProps) => React.ReactElement;
} {
  return {
    __esModule: true,
    default: (props: StreamDialogProps): React.ReactElement => {
      mockStreamDialogs.push({ kind, props });

      const ReactActual: typeof React = jest.requireActual(
        "react",
      ) as typeof React;

      return ReactActual.createElement("div", {
        "data-testid": `stream-dialog-${kind}`,
        "data-for-logs": String(props.forLogs),
      });
    },
  };
}

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamDialog",
  () => {
    return mockStreamDialog("aws");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamAzureDialog",
  () => {
    return mockStreamDialog("azure");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamGcpDialog",
  () => {
    return mockStreamDialog("gcp");
  },
);

import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import { CloudConnectionTestResult } from "../../../Types/CloudConnection/CloudConnectionTest";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import CloudConnectedDialog, {
  CLOUD_CONNECTED_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectedDialog";
import CloudStreamSetupDialog from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamSetupDialog";
import {
  CLOUD_CONNECTED_LOGS_SENTENCES,
  CLOUD_CONNECTED_METRICS_SENTENCE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudCollectionWords";
import {
  CLOUD_CONNECT_LOGS_QUERY_PARAM,
  getCloudConnectLogsRoute,
  getCloudConnectRoute,
  isCloudConnectionIdInLink,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectRoutes";
import { readCloudConnectionForStream } from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectApi";
import {
  CloudStreamWhat,
  getCloudStreamStartWhat,
  getDefaultCloudStreamChoices,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamSetup";
import { getDefaultAzureStreamChoices } from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamAzureSetup";
import {
  getCloudConnectionTestReach,
  getCloudStreamReach,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamWords";

const CONNECTION_ID: string = "6f1c3a2e-9b8d-4c7e-a1f0-2d3c4b5a6e7f";
const NOW: Date = new Date();

function ago(milliseconds: number): string {
  return new Date(NOW.getTime() - milliseconds).toISOString();
}

function streamSummary(data: {
  metrics?: boolean;
  logs?: boolean;
}): JSONObject {
  return {
    metricSources: data.metrics
      ? [
          {
            accountId: "123456789012",
            region: "us-east-1",
            namespaces: ["AWS/Lambda"],
            lastAt: ago(60 * 1000),
          },
        ]
      : [],
    logSources: data.logs
      ? [
          {
            accountId: "123456789012",
            region: "us-east-1",
            logGroups: ["/aws/lambda/checkout"],
            lastAt: ago(60 * 1000),
          },
        ]
      : [],
  };
}

beforeEach(() => {
  mockStreamDialogs.length = 0;
  goTo(`/dashboard/${PROJECT_ID}/cloud/connect`);
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the dialog that opens once an account is connected", () => {
  function open(
    data: {
      provider?: CloudProvider;
      minutes?: number;
      canSetUpLogs?: boolean;
      reason?: string | undefined;
      onSetUpLogs?: (() => Promise<void>) | undefined | null;
      onClose?: MockFunction;
    } = {},
  ): void {
    render(
      <CloudConnectedDialog
        name="Production"
        provider={data.provider || CloudProvider.AWS}
        readIntervalInMinutes={data.minutes || 10}
        canSetUpLogs={data.canSetUpLogs ?? true}
        setUpLogsDisabledReason={data.reason}
        onSetUpLogs={
          data.onSetUpLogs === null
            ? undefined
            : data.onSetUpLogs ||
              ((): Promise<void> => {
                return Promise.resolve();
              })
        }
        onClose={data.onClose || getJestMockFunction()}
      />,
    );
  }

  function row(name: "metrics" | "logs"): HTMLElement {
    return screen.getByTestId(`${CLOUD_CONNECTED_TEST_ID}-${name}`);
  }

  test("says the account is connected, and what it collects: its metrics from now on, its logs not yet", () => {
    open();

    expect(screen.getByTestId("modal-title")).toHaveTextContent(
      "Production is connected",
    );
    expect(screen.getByTestId(CLOUD_CONNECTED_TEST_ID)).toHaveAttribute(
      "data-provider",
      "aws",
    );

    expect(row("metrics")).toHaveTextContent("Metrics");
    expect(
      within(row("metrics")).getByTestId(
        `${CLOUD_CONNECTED_TEST_ID}-metrics-value`,
      ),
    ).toHaveTextContent("Every 10 minutes");
    expect(row("metrics")).toHaveTextContent(CLOUD_CONNECTED_METRICS_SENTENCE);

    expect(row("logs")).toHaveTextContent("Logs");
    expect(
      within(row("logs")).getByTestId(`${CLOUD_CONNECTED_TEST_ID}-logs-value`),
    ).toHaveTextContent("Not collected");
    /*
     * What the step makes in the cloud, and that the cloud bills it -
     * before anyone runs it.
     */
    expect(row("logs")).toHaveTextContent(
      "Logs take one more step in AWS: a CloudFormation stack in each Region that sends CloudWatch Logs to OneUptime through Amazon Data Firehose. AWS bills what Firehose delivers.",
    );

    // Two ways on: set logs up, or leave them for later.
    expect(screen.getByTestId("modal-footer-submit-button")).toHaveTextContent(
      "Set up logs",
    );
    expect(screen.getByTestId("modal-footer-close-button")).toHaveTextContent(
      "Not now",
    );
  });

  test("each cloud says its own step, and who bills it", () => {
    for (const provider of [
      CloudProvider.AWS,
      CloudProvider.Azure,
      CloudProvider.GCP,
    ]) {
      open({ provider, minutes: 60 });

      expect(screen.getByTestId(CLOUD_CONNECTED_TEST_ID)).toHaveAttribute(
        "data-provider",
        provider,
      );
      expect(row("logs")).toHaveTextContent(
        CLOUD_CONNECTED_LOGS_SENTENCES[provider],
      );
      expect(
        within(row("metrics")).getByTestId(
          `${CLOUD_CONNECTED_TEST_ID}-metrics-value`,
        ),
      ).toHaveTextContent("Every hour");
      cleanup();
    }

    expect(CLOUD_CONNECTED_LOGS_SENTENCES[CloudProvider.Azure]).toBe(
      "Logs take one more step in Azure: event hubs that Azure Monitor sends resource logs to, for OneUptime to read. Azure bills the event hubs.",
    );
    expect(CLOUD_CONNECTED_LOGS_SENTENCES[CloudProvider.GCP]).toBe(
      "Logs take one more step in Google Cloud: a log sink that sends logs to a Pub/Sub topic, which pushes them to OneUptime. Google bills Pub/Sub for the logs it delivers.",
    );
  });

  test("Set up logs hands over to the page, which opens the streaming dialog; nothing is set up before it is pressed", async () => {
    const onSetUpLogs: MockFunction = getJestMockFunction();
    onSetUpLogs.mockResolvedValue(undefined);
    const onClose: MockFunction = getJestMockFunction();

    open({ onSetUpLogs, onClose });

    expect(onSetUpLogs).not.toHaveBeenCalled();

    await act(async () => {
      fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    });

    expect(onSetUpLogs).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
  });

  test("while the connection is read, Set up logs says it is busy, once", async () => {
    let finish: () => void = (): void => {};
    const onSetUpLogs: MockFunction = getJestMockFunction();
    onSetUpLogs.mockImplementation((): Promise<void> => {
      return new Promise<void>((resolve: () => void) => {
        finish = resolve;
      });
    });

    open({ onSetUpLogs });

    await act(async () => {
      fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    });

    expect(screen.getByTestId("modal-footer-submit-button")).toBeDisabled();

    await act(async () => {
      finish();
    });

    expect(onSetUpLogs).toHaveBeenCalledTimes(1);
  });

  test("a connection that could not be read says so in the dialog, which stays open to try again", async () => {
    const onSetUpLogs: MockFunction = getJestMockFunction();
    onSetUpLogs.mockRejectedValueOnce(
      new Error("The connection could not be read."),
    );
    onSetUpLogs.mockResolvedValueOnce(undefined);

    open({ onSetUpLogs });

    await act(async () => {
      fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    });

    expect(screen.getByTestId("modal")).toHaveTextContent(
      "The connection could not be read.",
    );
    expect(screen.getByTestId("modal-footer-submit-button")).toBeEnabled();

    await act(async () => {
      fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    });

    expect(onSetUpLogs).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("modal")).not.toHaveTextContent(
      "The connection could not be read.",
    );
  });

  test("Not now, or the close button, leaves logs for later", async () => {
    const onClose: MockFunction = getJestMockFunction();
    const onSetUpLogs: MockFunction = getJestMockFunction();

    open({ onClose, onSetUpLogs });

    await act(async () => {
      fireEvent.click(screen.getByTestId("modal-footer-close-button"));
    });

    expect(onClose).toHaveBeenCalledTimes(1);

    await act(async () => {
      fireEvent.click(screen.getByTestId("close-button"));
    });

    expect(onClose).toHaveBeenCalledTimes(2);
    expect(onSetUpLogs).not.toHaveBeenCalled();
  });

  test("someone who may connect accounts but not change them is told why logs are not theirs to set up, and gets no button", () => {
    open({
      canSetUpLogs: false,
      reason: "Ask a Project Admin to change cloud connections.",
    });

    expect(
      screen.queryByTestId("modal-footer-submit-button"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("modal-footer-close-button")).toHaveTextContent(
      "Close",
    );
    expect(
      screen.getByTestId(`${CLOUD_CONNECTED_TEST_ID}-locked`),
    ).toHaveTextContent("Ask a Project Admin to change cloud connections.");
    // What logs take is still said.
    expect(row("logs")).toHaveTextContent(
      CLOUD_CONNECTED_LOGS_SENTENCES[CloudProvider.AWS],
    );
  });

  test("a connection whose id the server did not say offers no Set up logs: the list's own is the way", () => {
    open({ onSetUpLogs: null });

    expect(
      screen.queryByTestId("modal-footer-submit-button"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("modal-footer-close-button")).toHaveTextContent(
      "Close",
    );
    expect(
      screen.queryByTestId(`${CLOUD_CONNECTED_TEST_ID}-locked`),
    ).not.toBeInTheDocument();
  });
});

describe("a connection's streaming dialog, in its cloud's way", () => {
  function connection(provider: CloudProvider): CloudConnection {
    const item: CloudConnection = new CloudConnection();
    item._id = CONNECTION_ID;
    item.provider = provider;
    return item;
  }

  test("AWS's Firehose stacks and Azure's event hubs open on logs when Set up logs opened them; Google Cloud's Pub/Sub streams logs alone", () => {
    for (const [provider, kind] of [
      [CloudProvider.AWS, "aws"],
      [CloudProvider.Azure, "azure"],
      [CloudProvider.GCP, "gcp"],
    ] as Array<[CloudProvider, string]>) {
      const onClose: MockFunction = getJestMockFunction();
      const onChanged: MockFunction = getJestMockFunction();

      render(
        <CloudStreamSetupDialog
          connection={connection(provider)}
          forLogs={true}
          onClose={onClose}
          onChanged={onChanged}
        />,
      );

      expect(screen.getByTestId(`stream-dialog-${kind}`)).toBeInTheDocument();

      const props: StreamDialogProps =
        mockStreamDialogs[mockStreamDialogs.length - 1]!.props;

      expect(props.connection.id?.toString()).toBe(CONNECTION_ID);
      expect(props.forLogs).toBe(kind === "gcp" ? undefined : true);
      expect(props.onClose).toBe(onClose);
      expect(props.onChanged).toBe(onChanged);
      cleanup();
    }
  });

  test("opened from a row's Stream action it starts where the stream is", () => {
    render(
      <CloudStreamSetupDialog
        connection={connection(CloudProvider.AWS)}
        onClose={getJestMockFunction()}
        onChanged={getJestMockFunction()}
      />,
    );

    expect(screen.getByTestId("stream-dialog-aws")).toHaveAttribute(
      "data-for-logs",
      "undefined",
    );
  });
});

describe("what a streaming dialog starts on", () => {
  test("opened to set logs up: logs - with the metrics a stream may carry already, so running its command again keeps them", () => {
    // No stream yet: logs alone, the one step left.
    expect(
      getCloudStreamStartWhat({
        streamKeyCreatedAt: null,
        streamSummary: streamSummary({ metrics: true, logs: true }),
        forLogs: true,
      }),
    ).toBe(CloudStreamWhat.Logs);
    // A stream: what it may carry, and logs.
    expect(
      getCloudStreamStartWhat({
        streamKeyCreatedAt: ago(3600 * 1000),
        streamSummary: undefined,
        forLogs: true,
      }),
    ).toBe(CloudStreamWhat.MetricsAndLogs);
    expect(
      getCloudStreamStartWhat({
        streamKeyCreatedAt: ago(3600 * 1000),
        streamSummary: streamSummary({ metrics: true }),
        forLogs: true,
      }),
    ).toBe(CloudStreamWhat.MetricsAndLogs);
    expect(
      getCloudStreamStartWhat({
        streamKeyCreatedAt: ago(3600 * 1000),
        streamSummary: streamSummary({ metrics: true, logs: true }),
        forLogs: true,
      }),
    ).toBe(CloudStreamWhat.MetricsAndLogs);
    // A stream of logs alone stays logs alone.
    expect(
      getCloudStreamStartWhat({
        streamKeyCreatedAt: ago(3600 * 1000),
        streamSummary: streamSummary({ logs: true }),
        forLogs: true,
      }),
    ).toBe(CloudStreamWhat.Logs);
  });

  test("opened from the row: what the stream brings, else metrics - what most people open it for", () => {
    for (const forLogs of [false, undefined]) {
      expect(
        getCloudStreamStartWhat({
          streamKeyCreatedAt: null,
          streamSummary: undefined,
          forLogs,
        }),
      ).toBe(CloudStreamWhat.Metrics);
      expect(
        getCloudStreamStartWhat({
          streamKeyCreatedAt: ago(3600 * 1000),
          streamSummary: streamSummary({ metrics: true }),
          forLogs,
        }),
      ).toBe(CloudStreamWhat.Metrics);
      expect(
        getCloudStreamStartWhat({
          streamKeyCreatedAt: ago(3600 * 1000),
          streamSummary: streamSummary({ logs: true }),
          forLogs,
        }),
      ).toBe(CloudStreamWhat.Logs);
      expect(
        getCloudStreamStartWhat({
          streamKeyCreatedAt: ago(3600 * 1000),
          streamSummary: streamSummary({ metrics: true, logs: true }),
          forLogs,
        }),
      ).toBe(CloudStreamWhat.MetricsAndLogs);
      // What a stream stopped since brought is no stream.
      expect(
        getCloudStreamStartWhat({
          streamKeyCreatedAt: null,
          streamSummary: streamSummary({ logs: true }),
          forLogs,
        }),
      ).toBe(CloudStreamWhat.Metrics);
    }
  });

  test("the AWS and Azure dialogs' first choices take it, and start on metrics without it", () => {
    expect(getDefaultCloudStreamChoices(["us-east-1"]).what).toBe(
      CloudStreamWhat.Metrics,
    );
    expect(
      getDefaultCloudStreamChoices(["us-east-1"], CloudStreamWhat.Logs).what,
    ).toBe(CloudStreamWhat.Logs);
    expect(
      getDefaultCloudStreamChoices(["us-east-1"], CloudStreamWhat.Logs),
    ).toEqual({
      ...getDefaultCloudStreamChoices(["us-east-1"]),
      what: CloudStreamWhat.Logs,
    });

    expect(getDefaultAzureStreamChoices(["sub-a"]).what).toBe(
      CloudStreamWhat.Metrics,
    );
    expect(
      getDefaultAzureStreamChoices(["sub-a", "sub-b"], CloudStreamWhat.Logs),
    ).toEqual({
      ...getDefaultAzureStreamChoices(["sub-a", "sub-b"]),
      what: CloudStreamWhat.Logs,
    });
  });
});

describe("where a streaming dialog opened before the first read starts", () => {
  function testResult(
    data: Partial<CloudConnectionTestResult>,
  ): CloudConnectionTestResult {
    return {
      provider: CloudProvider.AWS,
      status: "pass",
      message: "Signed in.",
      accounts: [],
      resourceCount: 0,
      resourceTypes: [],
      regions: [],
      durationMs: 1,
      ...data,
    };
  }

  test("a test that signed in found the account and the Regions it found resources in", () => {
    expect(
      getCloudConnectionTestReach(
        testResult({
          accounts: ["123456789012", "", "  "],
          regions: [
            { region: "us-east-1", count: 12 },
            { region: "", count: 1 },
            { region: "eu-west-1", count: 3 },
          ],
        }),
      ),
    ).toEqual({
      accounts: ["123456789012"],
      regions: [
        { region: "us-east-1", count: 12 },
        { region: "eu-west-1", count: 3 },
      ],
    });
    // A test that warned still found where.
    expect(
      getCloudConnectionTestReach(
        testResult({ status: "warn", accounts: ["sub-1"] }),
      ),
    ).toEqual({ accounts: ["sub-1"], regions: [] });
  });

  test("a test that failed, found nowhere, or never ran found nothing to start from", () => {
    expect(
      getCloudConnectionTestReach(
        testResult({ status: "fail", accounts: ["123456789012"] }),
      ),
    ).toBeUndefined();
    expect(getCloudConnectionTestReach(testResult({}))).toBeUndefined();
    expect(getCloudConnectionTestReach(null)).toBeUndefined();
    expect(getCloudConnectionTestReach(undefined)).toBeUndefined();
  });

  test("a connection read once starts from its read; one not read yet from its test; with neither, from nothing", () => {
    const read: JSONObject = {
      status: "success",
      accounts: ["123456789012"],
      regions: [{ region: "ap-south-1", count: 4 }],
    };
    const tested: {
      accounts: Array<string>;
      regions: Array<{ region: string; count: number }>;
    } = {
      accounts: ["210987654321"],
      regions: [{ region: "us-west-2", count: 2 }],
    };

    expect(getCloudStreamReach({ lastPullResult: read, tested })).toBe(read);
    expect(getCloudStreamReach({ lastPullResult: undefined, tested })).toEqual({
      accounts: ["210987654321"],
      regions: [{ region: "us-west-2", count: 2 }],
    });
    // A read that found nothing says no more than the test did.
    expect(
      getCloudStreamReach({
        lastPullResult: { status: "success", accounts: [], regions: [] },
        tested,
      }),
    ).toEqual({
      accounts: ["210987654321"],
      regions: [{ region: "us-west-2", count: 2 }],
    });
    expect(getCloudStreamReach({ lastPullResult: undefined })).toBeUndefined();
    expect(getCloudStreamReach({ lastPullResult: read })).toBe(read);

    // The copy is the dialog's own: the test's answer is left as it was.
    const reach: JSONObject | undefined = getCloudStreamReach({
      lastPullResult: undefined,
      tested,
    });
    (reach!["accounts"] as Array<string>).push("changed");
    expect(tested.accounts).toEqual(["210987654321"]);
  });
});

describe("a link to a connection's logs", () => {
  test("Cloud > Connect?logs=<id>: the streaming dialog of that connection, on its logs", () => {
    expect(CLOUD_CONNECT_LOGS_QUERY_PARAM).toBe("logs");
    expect(getCloudConnectLogsRoute(CONNECTION_ID).toString()).toBe(
      `/dashboard/${PROJECT_ID}/cloud/connect?logs=${CONNECTION_ID}`,
    );
  });

  test("an id that is no connection's makes a link to the page alone", () => {
    for (const id of ["not-an-id", "", null, undefined, `${CONNECTION_ID}x`]) {
      expect(getCloudConnectLogsRoute(id).toString()).toBe(
        `/dashboard/${PROJECT_ID}/cloud/connect`,
      );
    }
  });

  test("the form's link is as it was: ?connection=<id>", () => {
    expect(getCloudConnectRoute(CONNECTION_ID).toString()).toBe(
      `/dashboard/${PROJECT_ID}/cloud/connect?connection=${CONNECTION_ID}`,
    );
    expect(getCloudConnectRoute().toString()).toBe(
      `/dashboard/${PROJECT_ID}/cloud/connect`,
    );
    expect(isCloudConnectionIdInLink(CONNECTION_ID.toUpperCase())).toBe(true);
    expect(isCloudConnectionIdInLink("../../etc")).toBe(false);
  });
});

describe("reading a connection for its streaming dialog", () => {
  test("what the dialog needs - never its credentials", async () => {
    const item: CloudConnection = new CloudConnection();
    item._id = CONNECTION_ID;
    item.provider = CloudProvider.Azure;

    const getItemSpy: jest.Spied<typeof ModelAPI.getItem> = jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValue(item);

    await expect(
      readCloudConnectionForStream(new ObjectID(CONNECTION_ID)),
    ).resolves.toBe(item);

    const asked: { modelType: unknown; id: ObjectID; select: JSONObject } =
      getItemSpy.mock.calls[0]![0];

    expect(asked.modelType).toBe(CloudConnection);
    expect(asked.id.toString()).toBe(CONNECTION_ID);
    expect(Object.keys(asked.select).sort()).toEqual([
      "_id",
      "config",
      "isEnabled",
      "lastPullResult",
      "name",
      "provider",
      "streamKeyCreatedAt",
      "streamState",
      "streamSummary",
    ]);
    expect(asked.select).not.toHaveProperty("secrets");
  });

  test("a connection gone since, or of no cloud OneUptime streams from, is none to stream", async () => {
    const other: CloudConnection = new CloudConnection();
    other._id = CONNECTION_ID;
    other.provider = "oracle" as unknown as CloudProvider;

    const getItemSpy: jest.Spied<typeof ModelAPI.getItem> = jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValueOnce(null);
    getItemSpy.mockResolvedValueOnce(other);

    await expect(
      readCloudConnectionForStream(new ObjectID(CONNECTION_ID)),
    ).resolves.toBeNull();
    await expect(
      readCloudConnectionForStream(new ObjectID(CONNECTION_ID)),
    ).resolves.toBeNull();
  });
});
