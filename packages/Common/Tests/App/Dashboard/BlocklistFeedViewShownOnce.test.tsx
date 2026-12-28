import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import SecurityBlocklistFeedViewPage from "../../../../App/FeatureSet/Dashboard/src/Pages/SecurityEvents/BlocklistFeedView";
import { rememberSecretForFeed } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/BlocklistFeeds/BlocklistFeedApi";
import {
  ROTATE_SECRET,
  SECRET_DONE,
  SECRET_SHOWN_ONCE_DESCRIPTION,
  SECRET_SHOWN_ONCE_TITLE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/BlocklistFeeds/BlocklistFeedsCopy";
import Project from "../../../Models/DatabaseModels/Project";
import SecurityBlocklistFeed from "../../../Models/DatabaseModels/SecurityBlocklistFeed";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  SecurityBlocklistFeedFamily,
  SecurityBlocklistFeedFirewall,
} from "../../../Types/SecurityBlocklist/SecurityBlocklistFeed";
import {
  SHOWN_ONCE_SECRET_COPY,
  SHOWN_ONCE_SECRET_TEST_ID,
  SHOWN_ONCE_SECRET_VALUE_TEST_ID,
  SHOWN_ONCE_SNIPPETS_TEST_ID,
  SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID,
  SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID,
} from "../../../UI/Components/ShownOnceSecret/ShownOnceSecretModal";
import API from "../../../UI/Utils/API/API";
import Clipboard from "../../../UI/Utils/Clipboard";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import Toast from "../../../UI/Utils/Toast";

/*
 * SECURITY EVENTS > PLAYBOOKS > BLOCKLIST FEEDS > ONE FEED (#12123):
 *
 * When a blocklist feed is created or its secret is rotated, the shown-once
 * dialog displays the feed's secret without API-key quick-copy snippets
 * (`ApiKey:` / `ONEUPTIME_API_KEY`): firewalls authenticate differently
 * (Basic auth password, Bearer token, or URL path secret) and the setup card
 * right beneath the modal holds the exact firewall-specific URL/script.
 */

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: { id?: string }) => {
      return React.createElement("div", {
        "data-testid": props.id || "mock-model-table",
      });
    },
  };
});

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: (props: {
      cardProps?: {
        title?: string;
        buttons?: Array<{ title?: string; onClick?: () => void }>;
      };
    }) => {
      return React.createElement(
        "div",
        { "data-testid": "mock-card-model-detail" },
        ...(props.cardProps?.buttons || []).map(
          (
            btn: { title?: string; onClick?: () => void },
            index: number,
          ): React.ReactElement => {
            return React.createElement(
              "button",
              {
                key: index,
                type: "button",
                onClick: btn.onClick,
              },
              btn.title,
            );
          },
        ),
      );
    },
  };
});

jest.mock("../../../UI/Components/ModelDelete/ModelDelete", () => {
  return {
    __esModule: true,
    default: () => {
      return React.createElement("div", { "data-testid": "mock-model-delete" });
    },
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "12123000-0000-4000-8000-000000000001",
);
const FEED_ID: ObjectID = new ObjectID("12123000-0000-4000-8000-000000000002");
const INITIAL_SECRET: string = "ou_feed_initial_secret_1234567890abcdef";
const ROTATED_SECRET: string = "ou_feed_rotated_secret_fedcba0987654321";

function buildFeed(): SecurityBlocklistFeed {
  const feed: SecurityBlocklistFeed = new SecurityBlocklistFeed();
  feed._id = FEED_ID.toString();
  feed.name = "Palo Alto feed";
  feed.firewall = SecurityBlocklistFeedFirewall.PaloAlto;
  feed.family = SecurityBlocklistFeedFamily.Both;
  feed.secretHint = "cdef";
  return feed;
}

describe("BlocklistFeedView ShownOnceSecretModal (#12123)", () => {
  let postCallCount: number;
  let copySpy: SpyInstance<typeof Clipboard.copyToClipboard>;

  beforeEach(() => {
    postCallCount = 0;
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(Navigation, "getLastParamAsObjectID").mockReturnValue(FEED_ID);
    jest
      .spyOn(Navigation, "getRoutePath")
      .mockReturnValue(
        `/dashboard/${PROJECT_ID.toString()}/security-events/blocklist/feeds/${FEED_ID.toString()}`,
      );
    jest
      .spyOn(ModelAPI, "getItem")
      .mockResolvedValue(buildFeed() as unknown as never);
    jest.spyOn(ModelAPI, "getCommonHeaders").mockReturnValue({});
    jest
      .spyOn(PermissionGate, "gateCardButton")
      .mockImplementation((button: unknown) => {
        return button as never;
      });
    jest.spyOn(Toast, "success").mockReturnValue("");

    jest.spyOn(API, "post").mockImplementation(async () => {
      postCallCount += 1;
      return new HTTPResponse<JSONObject>(
        200,
        {
          secret: ROTATED_SECRET,
          secretHint: "4321",
          previousSecretExpiresAt: null,
        },
        {},
      ) as never;
    });
    copySpy = jest.spyOn(Clipboard, "copyToClipboard").mockResolvedValue(true);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  async function renderFeedView(): Promise<void> {
    const project: Project = new Project();
    project.id = PROJECT_ID;

    await act(async () => {
      render(
        <MemoryRouter>
          <SecurityBlocklistFeedViewPage
            pageRoute={
              new Route(
                `/dashboard/${PROJECT_ID.toString()}/security-events/blocklist/feeds/${FEED_ID.toString()}`,
              )
            }
            currentProject={project}
            hasPaymentMethod={true}
          />
        </MemoryRouter>,
      );
    });
  }

  test("newly created feed secret modal omits API-key quick-copy snippets completely", async () => {
    rememberSecretForFeed(FEED_ID, INITIAL_SECRET);

    await renderFeedView();

    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: SECRET_SHOWN_ONCE_TITLE,
    });

    expect(
      within(dialog).getByText(SECRET_SHOWN_ONCE_DESCRIPTION),
    ).toBeVisible();
    expect(
      within(dialog).getByTestId(SHOWN_ONCE_SECRET_VALUE_TEST_ID),
    ).toHaveTextContent(INITIAL_SECRET);
    expect(
      within(dialog).getByTestId(SHOWN_ONCE_SECRET_VALUE_TEST_ID),
    ).toHaveAttribute("dir", "ltr");

    // No quick-copy toggle or invalid ApiKey / ONEUPTIME_API_KEY instructions.
    expect(
      within(dialog).queryByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID),
    ).not.toBeInTheDocument();
    expect(
      within(dialog).queryByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID),
    ).not.toBeInTheDocument();
    expect(dialog.textContent).not.toContain("ApiKey");
    expect(dialog.textContent).not.toContain("ONEUPTIME_API_KEY");
    expect(dialog.textContent).not.toContain(
      SHOWN_ONCE_SECRET_COPY.showSnippets,
    );

    // Uncopied guard still protects against accidental dismissal.
    fireEvent.click(within(dialog).getByRole("button", { name: SECRET_DONE }));
    expect(
      within(dialog).getByTestId(SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID),
    ).toBeVisible();

    // Copying the secret clears the warning and lets Done close immediately.
    const secretBox: HTMLElement = within(dialog).getByTestId(
      SHOWN_ONCE_SECRET_TEST_ID,
    );
    await act(async () => {
      fireEvent.click(within(secretBox).getByRole("button", { name: "Copy" }));
    });
    expect(copySpy).toHaveBeenCalledWith(INITIAL_SECRET);

    fireEvent.click(within(dialog).getByRole("button", { name: SECRET_DONE }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  test("rotated feed secret modal also omits API-key quick-copy snippets", async () => {
    await renderFeedView();

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: ROTATE_SECRET }),
      ).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: ROTATE_SECRET }));

    const confirmRotate: HTMLElement = await screen.findByRole("dialog", {
      name: ROTATE_SECRET,
    });

    await act(async () => {
      fireEvent.click(
        within(confirmRotate).getByRole("button", { name: ROTATE_SECRET }),
      );
    });

    expect(postCallCount).toBe(1);

    const secretDialog: HTMLElement = await screen.findByRole("dialog", {
      name: SECRET_SHOWN_ONCE_TITLE,
    });

    expect(
      within(secretDialog).getByTestId(SHOWN_ONCE_SECRET_VALUE_TEST_ID),
    ).toHaveTextContent(ROTATED_SECRET);
    expect(
      within(secretDialog).queryByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID),
    ).not.toBeInTheDocument();
    expect(secretDialog.textContent).not.toContain("ApiKey");
    expect(secretDialog.textContent).not.toContain("ONEUPTIME_API_KEY");
  });
});
