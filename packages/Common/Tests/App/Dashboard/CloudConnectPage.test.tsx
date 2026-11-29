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
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import Project from "../../../Models/DatabaseModels/Project";
import Route from "../../../Types/API/Route";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import { CloudConnectionAwsRoleSetup } from "../../../Types/CloudConnection/CloudConnectionSetupCommands";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import CloudConnectPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Cloud/Connect";
import { LinkedConnectionState } from "../../../../App/FeatureSet/Dashboard/src/Components/Connections/LinkedConnection";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";

/*
 * CLOUD > CONNECT, the page itself, with the network stubbed and the
 * connection list and form replaced by markers that show what the page
 * told them:
 *
 *   - a tile per cloud, counted from the project's connections, and three
 *     promises: read-only, read every few minutes, chart and alert;
 *   - the list shows only once something is connected, and stays; when
 *     it loads again after a change made in it (a connection deleted),
 *     the tiles count the connections again;
 *   - a tile, or an address naming a cloud, opens that cloud's form, with
 *     what this OneUptime can offer for an AWS role (asked once; a failed
 *     ask is "no role");
 *   - saving says what happens next and reads everything again;
 *   - without the right to connect, the tiles are disabled and say why,
 *     and nothing is asked about roles;
 *   - an address naming a connection opens its form to edit, for someone
 *     who may (#11039);
 *   - a plan without telemetry says so and reads nothing.
 */

type TableProps = {
  refreshToggle: string;
  updateGate: PermissionGateResult;
  linkedConnection?: LinkedConnectionState | undefined;
  onEdit: (connection: CloudConnection) => void;
  onConnectionsLoaded: (totalCount: number) => void;
};

type FormProps = {
  provider: CloudProvider;
  connection?: CloudConnection | undefined;
  awsRoleSetup?: CloudConnectionAwsRoleSetup | undefined;
  onClose: () => void;
  onSaved: (saved: { name: string; isNew: boolean }) => void;
};

// How many rows the list marker reports it found; undefined: still loading.
let listedForTest: number | undefined = undefined;

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectionsTable",
  () => {
    return {
      __esModule: true,
      default: (props: TableProps): React.ReactElement => {
        const ReactActual: typeof React = jest.requireActual(
          "react",
        ) as typeof React;

        ReactActual.useEffect(() => {
          if (listedForTest !== undefined) {
            props.onConnectionsLoaded(listedForTest);
          }
        }, [props.refreshToggle]);

        return ReactActual.createElement(
          "div",
          {
            "data-testid": "connections-table",
            "data-refresh": props.refreshToggle,
            "data-can-update": String(props.updateGate.isAllowed),
            // The connection a link opened the list on (#11553).
            "data-filter-id": props.linkedConnection?.filterId || "",
            "data-linked-name": props.linkedConnection?.connection?.name || "",
          },
          ReactActual.createElement(
            "button",
            {
              type: "button",
              onClick: () => {
                props.linkedConnection?.showAll();
              },
            },
            "Show all connections",
          ),
          ReactActual.createElement(
            "button",
            {
              type: "button",
              onClick: () => {
                const connection: CloudConnection = new CloudConnection();
                connection.provider = CloudProvider.GCP;
                connection.name = "acme-prod";
                props.onEdit(connection);
              },
            },
            "Edit a connection",
          ),
          // The list loading again, as it does after a row is deleted.
          ReactActual.createElement(
            "button",
            {
              type: "button",
              onClick: () => {
                props.onConnectionsLoaded(listedForTest || 0);
              },
            },
            "Reload the list",
          ),
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectionFormModal",
  () => {
    return {
      __esModule: true,
      default: (props: FormProps): React.ReactElement => {
        const ReactActual: typeof React = jest.requireActual(
          "react",
        ) as typeof React;

        return ReactActual.createElement(
          "div",
          {
            "data-testid": "connection-form",
            "data-provider": props.provider,
            "data-editing": String(Boolean(props.connection)),
            "data-role":
              props.awsRoleSetup === undefined
                ? "unknown"
                : String(props.awsRoleSetup.isAvailable),
          },
          ReactActual.createElement(
            "button",
            {
              type: "button",
              onClick: () => {
                props.onSaved({
                  name: "Saved",
                  isNew: !props.connection,
                });
              },
            },
            "Save the connection",
          ),
          ReactActual.createElement(
            "button",
            { type: "button", onClick: props.onClose },
            "Close the form",
          ),
        );
      },
    };
  },
);

function connection(provider: CloudProvider): CloudConnection {
  const item: CloudConnection = new CloudConnection();
  item.provider = provider;
  return item;
}

let connectionsForTest: Array<CloudConnection> = [];
let roleSetupForTest: JSONObject | Error = {
  isAvailable: true,
  trustedPrincipalArn: "arn:aws:iam::999988887777:root",
  externalId: "oneuptime-0123",
};
let createGate: PermissionGateResult = { isAllowed: true };
let updateGate: PermissionGateResult = { isAllowed: true };
let getListSpy: jest.SpyInstance<any, any>;
let getSpy: jest.SpyInstance<any, any>;

const pageProps: PageComponentProps = {
  pageRoute: new Route(`/dashboard/${PROJECT_ID}/cloud/connect`),
  currentProject: null,
  hasPaymentMethod: true,
};

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/cloud/connect`);

  connectionsForTest = [];
  listedForTest = undefined;
  roleSetupForTest = {
    isAvailable: true,
    trustedPrincipalArn: "arn:aws:iam::999988887777:root",
    externalId: "oneuptime-0123",
  };
  createGate = { isAllowed: true };
  updateGate = { isAllowed: true };

  getListSpy = getJestSpyOn(ModelAPI, "getList").mockImplementation(
    async (): Promise<unknown> => {
      return {
        data: connectionsForTest,
        count: connectionsForTest.length,
        skip: 0,
        limit: 100,
      };
    },
  );

  getSpy = getJestSpyOn(API, "get").mockImplementation(
    async (): Promise<unknown> => {
      if (roleSetupForTest instanceof Error) {
        throw roleSetupForTest;
      }

      return { data: roleSetupForTest };
    },
  );

  getJestSpyOn(PermissionGate, "check").mockImplementation(
    (_model: unknown, action: ModelAction): PermissionGateResult => {
      return action === ModelAction.Create ? createGate : updateGate;
    },
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function openPage(props: PageComponentProps = pageProps): Promise<void> {
  await act(async () => {
    render(<CloudConnectPage {...props} />);
  });
}

function listIsShown(): boolean {
  return !screen
    .getByTestId("connections-table")
    .parentElement!.classList.contains("hidden");
}

describe("the page", () => {
  test("three tiles, three promises, no list while nothing is connected", async () => {
    await openPage();

    for (const provider of ["aws", "azure", "gcp"]) {
      expect(
        screen.getByTestId(`cloud-connection-tile-${provider}`),
      ).toBeEnabled();
    }

    const promises: HTMLElement = screen.getByTestId("cloud-connect-promises");

    expect(promises).toHaveTextContent(
      "Read-only: OneUptime can read, never change, anything in your cloud.",
    );
    expect(promises).toHaveTextContent(
      "Resources and their key metrics are read every few minutes.",
    );
    expect(promises).toHaveTextContent(
      "Chart them, and alert on them with a metric monitor.",
    );
    expect(listIsShown()).toBe(false);
    expect(screen.queryByTestId("connection-form")).not.toBeInTheDocument();
  });

  test("those who run their own collector are pointed to that guide", async () => {
    await openPage();

    const note: HTMLElement = screen.getByTestId(
      "cloud-connect-collector-note",
    );

    expect(note).toHaveTextContent("Already run an OpenTelemetry Collector?");
    // Streaming is the connections' own now: no Metric Streams by hand.
    expect(note).not.toHaveTextContent("Metric Streams");
    expect(note.querySelector("a")!.getAttribute("href")).toMatch(
      /\/telemetry\/cloud-resources$/,
    );
  });

  test("the tiles count the project's connections, and the list shows", async () => {
    connectionsForTest = [
      connection(CloudProvider.AWS),
      connection(CloudProvider.AWS),
      connection(CloudProvider.GCP),
    ];
    listedForTest = 3;

    await openPage();

    await waitFor(() => {
      expect(
        screen.getByTestId("cloud-connection-tile-connected-aws"),
      ).toHaveTextContent("Connected (2)");
    });
    expect(
      screen.getByTestId("cloud-connection-tile-connected-gcp"),
    ).toHaveTextContent("Connected");
    expect(
      screen.queryByTestId("cloud-connection-tile-connected-azure"),
    ).not.toBeInTheDocument();
    expect(listIsShown()).toBe(true);
    // Only what the tiles need: never settings or credentials.
    expect(getListSpy.mock.calls[0]![0].select).toEqual({
      _id: true,
      provider: true,
    });
  });
});

describe("a change made in the list", () => {
  test("a connection deleted there is counted at once: the tile no longer says Connected", async () => {
    connectionsForTest = [
      connection(CloudProvider.AWS),
      connection(CloudProvider.Azure),
    ];
    listedForTest = 2;

    await openPage();

    await waitFor(() => {
      expect(
        screen.getByTestId("cloud-connection-tile-connected-azure"),
      ).toBeInTheDocument();
    });

    const readsBefore: number = getListSpy.mock.calls.length;

    // The Azure connection is deleted from the list, which loads again.
    connectionsForTest = [connection(CloudProvider.AWS)];
    listedForTest = 1;

    await act(async () => {
      fireEvent.click(screen.getByText("Reload the list"));
    });

    await waitFor(() => {
      expect(
        screen.queryByTestId("cloud-connection-tile-connected-azure"),
      ).not.toBeInTheDocument();
    });
    expect(getListSpy.mock.calls.length).toBeGreaterThan(readsBefore);
    expect(screen.getByTestId("cloud-connection-tile-azure")).toHaveTextContent(
      "Connect",
    );
    expect(
      screen.getByTestId("cloud-connection-tile-connected-aws"),
    ).toHaveTextContent("Connected");
    // The list stays, so a search that finds nothing can still be cleared.
    expect(listIsShown()).toBe(true);
  });

  test("the list's first load is not a change: the connections are read once", async () => {
    connectionsForTest = [connection(CloudProvider.GCP)];
    listedForTest = 1;

    await openPage();

    await waitFor(() => {
      expect(
        screen.getByTestId("cloud-connection-tile-connected-gcp"),
      ).toBeInTheDocument();
    });
    expect(getListSpy).toHaveBeenCalledTimes(1);
  });
});

describe("opening a form", () => {
  test("a tile opens its cloud's form; AWS's knows it can offer a role", async () => {
    await openPage();

    await act(async () => {
      fireEvent.click(screen.getByTestId("cloud-connection-tile-aws"));
    });

    const form: HTMLElement = screen.getByTestId("connection-form");

    expect(form).toHaveAttribute("data-provider", "aws");
    expect(form).toHaveAttribute("data-editing", "false");
    expect(form).toHaveAttribute("data-role", "true");
    // Asked once, at /cloud-connection/aws-role-setup.
    expect(getSpy).toHaveBeenCalledTimes(1);
    expect(getSpy.mock.calls[0]![0].url.toString()).toMatch(
      /\/cloud-connection\/aws-role-setup$/,
    );
  });

  test("a failed ask is read as no role: the form offers an access key", async () => {
    roleSetupForTest = new Error("Network Error");

    await openPage();

    await act(async () => {
      fireEvent.click(screen.getByTestId("cloud-connection-tile-aws"));
    });

    expect(screen.getByTestId("connection-form")).toHaveAttribute(
      "data-role",
      "false",
    );
  });

  test("an address naming a cloud opens its form at once; closing forgets it", async () => {
    goTo(`/dashboard/${PROJECT_ID}/cloud/connect?cloud=gcp`);

    await openPage();

    expect(screen.getByTestId("connection-form")).toHaveAttribute(
      "data-provider",
      "gcp",
    );

    await act(async () => {
      fireEvent.click(screen.getByText("Close the form"));
    });

    expect(screen.queryByTestId("connection-form")).not.toBeInTheDocument();
    expect(window.location.search).toBe("");
  });

  test("an address naming no cloud we know opens nothing", async () => {
    goTo(`/dashboard/${PROJECT_ID}/cloud/connect?cloud=oracle`);

    await openPage();

    expect(screen.queryByTestId("connection-form")).not.toBeInTheDocument();
  });
});

describe("saving", () => {
  test("a new connection: what happens next is said, and everything is read again", async () => {
    await openPage();

    const before: string = screen
      .getByTestId("connections-table")
      .getAttribute("data-refresh")!;
    const readsBefore: number = getListSpy.mock.calls.length;

    await act(async () => {
      fireEvent.click(screen.getByTestId("cloud-connection-tile-azure"));
    });
    await act(async () => {
      fireEvent.click(screen.getByText("Save the connection"));
    });

    expect(screen.queryByTestId("connection-form")).not.toBeInTheDocument();
    expect(screen.getByTestId("cloud-connect-saved")).toHaveTextContent(
      "Connected. The first read starts within a minute; resources appear under All Resources as it finds them.",
    );
    expect(
      screen.getByTestId("connections-table").getAttribute("data-refresh"),
    ).not.toBe(before);
    await waitFor(() => {
      expect(getListSpy.mock.calls.length).toBeGreaterThan(readsBefore);
    });
  });

  test("a new connection hears how its cloud streams: AWS and Azure their metrics and logs, Google Cloud its logs", async () => {
    await openPage();

    for (const [tile, said] of [
      [
        "aws",
        "Connected. The first read starts within a minute; resources appear under All Resources as it finds them. For metrics within minutes, and CloudWatch Logs, choose Stream metrics and logs in its row.",
      ],
      [
        "azure",
        "Connected. The first read starts within a minute; resources appear under All Resources as it finds them. For metrics within minutes, and resource logs, choose Stream metrics and logs in its row.",
      ],
      [
        "gcp",
        "Connected. The first read starts within a minute; resources appear under All Resources as it finds them. For its logs as they are written, choose Stream logs in its row.",
      ],
    ] as Array<[string, string]>) {
      await act(async () => {
        fireEvent.click(screen.getByTestId(`cloud-connection-tile-${tile}`));
      });
      await act(async () => {
        fireEvent.click(screen.getByText("Save the connection"));
      });

      expect(screen.getByTestId("cloud-connect-saved")).toHaveTextContent(said);
    }
  });

  test("an edit from the list: the form is the connection's, and saving says it is read again", async () => {
    listedForTest = 1;
    connectionsForTest = [connection(CloudProvider.GCP)];

    await openPage();

    await act(async () => {
      fireEvent.click(screen.getByText("Edit a connection"));
    });

    expect(screen.getByTestId("connection-form")).toHaveAttribute(
      "data-editing",
      "true",
    );

    await act(async () => {
      fireEvent.click(screen.getByText("Save the connection"));
    });

    expect(screen.getByTestId("cloud-connect-saved")).toHaveTextContent(
      "Saved. The connection is read again within a minute.",
    );
  });
});

describe("rights and plans", () => {
  test("without the right to connect: tiles disabled, why said in words, no role asked about", async () => {
    createGate = {
      isAllowed: false,
      disabledReason: "Ask a Project Admin to connect a cloud account.",
    };

    await openPage();

    for (const provider of ["aws", "azure", "gcp"]) {
      expect(
        screen.getByTestId(`cloud-connection-tile-${provider}`),
      ).toBeDisabled();
    }
    expect(screen.getByTestId("cloud-connect-locked")).toHaveTextContent(
      "Ask a Project Admin to connect a cloud account.",
    );
    expect(getSpy).not.toHaveBeenCalled();
  });

  test("without the right to edit, the list is told so", async () => {
    updateGate = { isAllowed: false, disabledReason: "Read only." };

    await openPage();

    expect(screen.getByTestId("connections-table")).toHaveAttribute(
      "data-can-update",
      "false",
    );
  });

  test("a plan without telemetry says so and reads nothing", async () => {
    const project: Project = new Project();
    project.reseller = { enableTelemetryFeatures: false } as never;

    await openPage({ ...pageProps, currentProject: project });

    expect(document.body).toHaveTextContent(
      "Your plan does not include cloud monitoring",
    );
    expect(getListSpy).not.toHaveBeenCalled();
    expect(getSpy).not.toHaveBeenCalled();
  });
});

/*
 * A LINK NAMING A CONNECTION (#11039): a security case's step links to the
 * AWS connection to turn Security case checks on for, as
 * ?connection=<id>. The page reads that connection - its name, its cloud
 * and its settings, never its credentials - and opens its form to edit
 * it, for someone who may; anyone else sees the list.
 */
describe("a link naming a connection (#11039)", () => {
  const LINKED_ID: string = "5d0c2a7e-0000-4000-8000-00000000c0de";
  let getItemSpy: jest.SpyInstance<any, any>;
  let linkedForTest: CloudConnection | null | Error = null;

  beforeEach(() => {
    const linked: CloudConnection = connection(CloudProvider.AWS);
    linked.id = new ObjectID(LINKED_ID);
    linked.name = "Production";
    linked.config = { authMethod: "aws-role", securityCaseChecks: "off" };
    linkedForTest = linked;

    getItemSpy = getJestSpyOn(ModelAPI, "getItem").mockImplementation(
      async (): Promise<unknown> => {
        if (linkedForTest instanceof Error) {
          throw linkedForTest;
        }

        return linkedForTest;
      },
    );
  });

  test("opens that connection's form to edit, read with its name, cloud and settings - never its credentials", async () => {
    goTo(`/dashboard/${PROJECT_ID}/cloud/connect?connection=${LINKED_ID}`);

    await openPage();

    await waitFor(() => {
      expect(screen.getByTestId("connection-form")).toHaveAttribute(
        "data-editing",
        "true",
      );
    });
    expect(screen.getByTestId("connection-form")).toHaveAttribute(
      "data-provider",
      "aws",
    );
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    const asked: {
      modelType: unknown;
      id: ObjectID;
      select: JSONObject;
    } = getItemSpy.mock.calls[0]![0];

    expect(asked.modelType).toBe(CloudConnection);
    expect(asked.id.toString()).toBe(LINKED_ID);
    expect(asked.select).toEqual({
      _id: true,
      name: true,
      provider: true,
      config: true,
    });
  });

  test("closing the form forgets the link: a refresh opens nothing", async () => {
    goTo(`/dashboard/${PROJECT_ID}/cloud/connect?connection=${LINKED_ID}`);

    await openPage();

    await waitFor(() => {
      expect(screen.getByTestId("connection-form")).toBeInTheDocument();
    });

    await act(async () => {
      fireEvent.click(screen.getByText("Close the form"));
    });

    expect(screen.queryByTestId("connection-form")).not.toBeInTheDocument();
    expect(window.location.search).toBe("");
  });

  /*
   * #11553: for someone who may only see connections the link opened the
   * whole list, with nothing to say which connection the case meant.
   */
  test("for someone who may only see connections, the list opens on it, named: its name and cloud alone are read, and no form opens", async () => {
    updateGate = { isAllowed: false, disabledReason: "Read only." };
    goTo(`/dashboard/${PROJECT_ID}/cloud/connect?connection=${LINKED_ID}`);

    await openPage();

    await waitFor(() => {
      expect(screen.getByTestId("connections-table")).toHaveAttribute(
        "data-linked-name",
        "Production",
      );
    });
    expect(screen.getByTestId("connections-table")).toHaveAttribute(
      "data-filter-id",
      LINKED_ID,
    );
    expect(screen.queryByTestId("connection-form")).not.toBeInTheDocument();
    expect(screen.getByTestId("connections-table")).toHaveAttribute(
      "data-can-update",
      "false",
    );
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    const asked: { id: ObjectID; select: JSONObject } =
      getItemSpy.mock.calls[0]![0];

    expect(asked.id.toString()).toBe(LINKED_ID);
    expect(asked.select).toEqual({ _id: true, name: true, provider: true });
  });

  test("the list is on that connection from the start, before its name is read: never every connection first", async () => {
    updateGate = { isAllowed: false, disabledReason: "Read only." };
    getItemSpy.mockImplementation((): Promise<unknown> => {
      return new Promise<unknown>(() => {
        // Never answered: the name is still being read.
      });
    });
    goTo(`/dashboard/${PROJECT_ID}/cloud/connect?connection=${LINKED_ID}`);

    await openPage();

    expect(screen.getByTestId("connections-table")).toHaveAttribute(
      "data-filter-id",
      LINKED_ID,
    );
    expect(screen.getByTestId("connections-table")).toHaveAttribute(
      "data-linked-name",
      "",
    );
  });

  test("Show all connections lists every connection and forgets the link", async () => {
    updateGate = { isAllowed: false, disabledReason: "Read only." };
    goTo(`/dashboard/${PROJECT_ID}/cloud/connect?connection=${LINKED_ID}`);

    await openPage();

    await waitFor(() => {
      expect(screen.getByTestId("connections-table")).toHaveAttribute(
        "data-linked-name",
        "Production",
      );
    });

    await act(async () => {
      fireEvent.click(screen.getByText("Show all connections"));
    });

    expect(screen.getByTestId("connections-table")).toHaveAttribute(
      "data-filter-id",
      "",
    );
    expect(screen.getByTestId("connections-table")).toHaveAttribute(
      "data-linked-name",
      "",
    );
    expect(window.location.search).toBe("");
  });

  test("for someone who may only see connections, one gone since, unreadable or no cloud's is no filter: every connection, as before", async () => {
    updateGate = { isAllowed: false, disabledReason: "Read only." };

    const notACloud: CloudConnection = connection(CloudProvider.AWS);
    notACloud.id = new ObjectID(LINKED_ID);
    notACloud.name = "Somewhere else";
    notACloud.provider = "not-a-cloud" as unknown as CloudProvider;

    for (const linked of [null, new Error("Not found"), notACloud]) {
      linkedForTest = linked;
      getItemSpy.mockClear();
      goTo(`/dashboard/${PROJECT_ID}/cloud/connect?connection=${LINKED_ID}`);

      await openPage();

      await waitFor(() => {
        expect(screen.getByTestId("connections-table")).toHaveAttribute(
          "data-filter-id",
          "",
        );
      });
      expect(getItemSpy).toHaveBeenCalledTimes(1);
      expect(screen.getByTestId("connections-table")).toHaveAttribute(
        "data-linked-name",
        "",
      );
      cleanup();
    }
  });

  test("for someone who may edit connections, the list is never filtered: the link opens the connection's form", async () => {
    goTo(`/dashboard/${PROJECT_ID}/cloud/connect?connection=${LINKED_ID}`);

    await openPage();

    await waitFor(() => {
      expect(screen.getByTestId("connection-form")).toBeInTheDocument();
    });
    expect(screen.getByTestId("connections-table")).toHaveAttribute(
      "data-filter-id",
      "",
    );
  });

  // The page, opened on a link to the connection, once it has asked for it.
  async function openOnTheLink(): Promise<void> {
    goTo(`/dashboard/${PROJECT_ID}/cloud/connect?connection=${LINKED_ID}`);

    await openPage();

    await waitFor(() => {
      expect(getItemSpy).toHaveBeenCalledTimes(1);
    });
  }

  test("an id that is no connection's opens nothing, and asks for nothing", async () => {
    goTo(`/dashboard/${PROJECT_ID}/cloud/connect?connection=not-an-id`);

    await openPage();

    expect(getItemSpy).not.toHaveBeenCalled();
    expect(screen.queryByTestId("connection-form")).not.toBeInTheDocument();
  });

  test("a connection gone since opens nothing", async () => {
    linkedForTest = null;

    await openOnTheLink();

    expect(screen.queryByTestId("connection-form")).not.toBeInTheDocument();
  });

  test("a connection that cannot be read opens nothing", async () => {
    linkedForTest = new Error("Not found");

    await openOnTheLink();

    expect(screen.queryByTestId("connection-form")).not.toBeInTheDocument();
  });

  test("a link naming a cloud as well opens that cloud's form, and the connection waits", async () => {
    goTo(
      `/dashboard/${PROJECT_ID}/cloud/connect?cloud=gcp&connection=${LINKED_ID}`,
    );

    await openPage();

    await waitFor(() => {
      expect(getItemSpy).toHaveBeenCalled();
    });
    expect(screen.getByTestId("connection-form")).toHaveAttribute(
      "data-provider",
      "gcp",
    );
    expect(screen.getByTestId("connection-form")).toHaveAttribute(
      "data-editing",
      "false",
    );
  });

  test("a plan without telemetry reads no connection, whoever follows the link", async () => {
    const project: Project = new Project();
    project.reseller = { enableTelemetryFeatures: false } as never;

    for (const gate of [
      { isAllowed: true },
      { isAllowed: false, disabledReason: "Read only." },
    ]) {
      updateGate = gate;
      goTo(`/dashboard/${PROJECT_ID}/cloud/connect?connection=${LINKED_ID}`);

      await openPage({ ...pageProps, currentProject: project });

      expect(getItemSpy).not.toHaveBeenCalled();
      cleanup();
    }
  });
});
