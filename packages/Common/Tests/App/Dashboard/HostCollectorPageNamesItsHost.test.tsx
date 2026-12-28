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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import HostCollector from "../../../../App/FeatureSet/Dashboard/src/Pages/Host/View/Collector";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import Host from "../../../Models/DatabaseModels/Host";
import HostCollectionMethod from "../../../Types/HostCollection/HostCollectionMethod";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * A host's Collector page gives the install command in three places: a host
 * that a probe reads, a collector installed by hand that OneUptime takes
 * over, and installing OneUptime's own again. Each names the host, so what
 * the collector sends is this host's, whatever the machine calls itself: a
 * host that was added by its full name or its address is called otherwise.
 */

jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (props: { text: string }): React.ReactElement => {
      return React.createElement("div", {}, props.text);
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/HostProbeCollectionCard",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return React.createElement("div", {}, "Read by a probe");
      },
    };
  },
);

const HOST_ID: ObjectID = new ObjectID("30000000-0000-4000-8000-000000000001");
const FULL_NAME: string = "web-prod-01.example.com";

function hostWith(fields: Partial<Host>): Host {
  const host: Host = new Host();
  host._id = HOST_ID.toString();
  host.name = "Web 1";
  host.hostIdentifier = FULL_NAME;
  host.osType = "linux";
  return Object.assign(host, fields);
}

beforeEach(() => {
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID("10000000-0000-4000-8000-000000000001"));
  jest.spyOn(Navigation, "getLastParamAsObjectID").mockReturnValue(HOST_ID);
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 50,
  } as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function openPageOf(host: Host): Promise<void> {
  jest.spyOn(ModelAPI, "getItem").mockResolvedValue(host as never);
  render(
    <MemoryRouter>
      <HostCollector {...({} as PageComponentProps)} />
    </MemoryRouter>,
  );
}

async function expectCommand(words: string): Promise<void> {
  await waitFor(() => {
    expect(document.body.textContent).toContain(words);
  });
}

describe("the install command on a host's Collector page names the host", () => {
  test("a host that a probe reads", async () => {
    await openPageOf(
      hostWith({ collectionMethod: HostCollectionMethod.Probe }),
    );
    fireEvent.click(
      await screen.findByRole("button", {
        name: "Upgrade to OpenTelemetry Collector",
      }),
    );

    await expectCommand(`--host-name ${FULL_NAME}`);
  });

  test("a host whose collector was installed by hand", async () => {
    await openPageOf(hostWith({}));

    await expectCommand(`--host-name ${FULL_NAME} --replace-existing`);
  });

  test("a host whose collector OneUptime manages", async () => {
    await openPageOf(
      hostWith({
        osType: "windows",
        collectorInstanceUid: "20000000-0000-4000-8000-000000000001",
        collectorLastContactAt: new Date(),
      }),
    );
    fireEvent.click(
      await screen.findByTestId("host-collector-show-install-command"),
    );

    await expectCommand(`-HostName '${FULL_NAME}'`);
  });
});
