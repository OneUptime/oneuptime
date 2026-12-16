import StatusPageIncidentCategory from "../../../Models/DatabaseModels/StatusPageIncidentCategory";
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import SubscriberUtil from "../../../UI/Utils/StatusPage";
import Navigation from "../../../UI/Utils/Navigation";
import StatusPageHeader, {
  STATUS_PAGE_HEADER_SUBSCRIBE_TEST_ID,
} from "../../../../App/FeatureSet/StatusPage/src/Components/Header/Header";
import StatusHeroBanner, {
  StatusHeroBannerKind,
} from "../../../../App/FeatureSet/StatusPage/src/Components/StatusHeroBanner/StatusHeroBanner";
import { ShellSkeleton } from "../../../../App/FeatureSet/StatusPage/src/Components/Skeleton/PageSkeletons";
import EmailSubscribe from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/EmailSubscribe";
import SmsSubscribe from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/SmsSubscribe";
import SlackSubscribe from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/SlackSubscribe";
import MicrosoftTeamsSubscribe from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/MicrosoftTeamsSubscribe";
import WebhookSubscribe from "../../../../App/FeatureSet/StatusPage/src/Pages/Subscribe/WebhookSubscribe";
import StatusPageLogin from "../../../../App/FeatureSet/StatusPage/src/Pages/Accounts/Login";
import StatusPageMasterPassword from "../../../../App/FeatureSet/StatusPage/src/Pages/Accounts/MasterPassword";
import StatusPageResetPassword from "../../../../App/FeatureSet/StatusPage/src/Pages/Accounts/ResetPassword";
import StatusPageUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/StatusPage";
import UserUtil from "../../../../App/FeatureSet/StatusPage/src/Utils/User";
import { clearSubscribeResourceCache } from "../../../../App/FeatureSet/StatusPage/src/Utils/SubscribeResourceCache";
import i18n from "../../../../App/FeatureSet/StatusPage/src/Utils/i18n";

describe("Status Page polish (#12002)", () => {
  beforeEach(async () => {
    await i18n.changeLanguage("en");
    clearSubscribeResourceCache();
    jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
  });

  afterEach(() => {
    cleanup();
    clearSubscribeResourceCache();
    jest.restoreAllMocks();
  });

  test("Header renders neutral-accent Subscribe pill CTA and closes mobile menu on Escape", async () => {
    const user: ReturnType<typeof userEvent.setup> = userEvent.setup();

    render(
      <MemoryRouter>
        <StatusPageHeader
          name="Acme Cloud"
          links={[
            {
              title: "Docs",
              to: URL.fromString("https://docs.example.com"),
              openInNewTab: true,
            },
          ]}
          subscribeRoute={new Route("/subscribe/email")}
          onLogoClicked={() => {}}
        />
      </MemoryRouter>,
    );

    const subscribePill: HTMLElement = screen.getByTestId(
      STATUS_PAGE_HEADER_SUBSCRIBE_TEST_ID,
    );
    expect(subscribePill).toHaveTextContent("Subscribe");
    expect(subscribePill).toHaveAttribute("href", "/subscribe/email");
    expect(subscribePill.className).toContain("rounded-full");

    const toggle: HTMLElement = screen.getByTestId("mobile-header-toggle");
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");

    fireEvent.keyDown(document, { key: "Escape" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveFocus();
  });

  test("StatusHeroBanner renders an interactive jump link badge when badgeHref is set and smooth-scrolls to the anchor", () => {
    const target: HTMLDivElement = document.createElement("div");
    target.id = "incidents-list";
    const scrollIntoViewMock: Mock = jest.fn();
    target.scrollIntoView = scrollIntoViewMock;
    document.body.appendChild(target);

    try {
      render(
        <StatusHeroBanner
          title="Some Resources are Degraded"
          badgeText="2 active incidents"
          badgeHref="#incidents-list"
          color={new Color("#ef4444")}
          kind={StatusHeroBannerKind.Degraded}
        />,
      );

      const badge: HTMLElement = screen.getByTestId("status-hero-badge");
      expect(badge.tagName).toBe("A");
      expect(badge).toHaveAttribute("href", "#incidents-list");
      expect(badge.className).toContain("focus-visible:ring-2");

      fireEvent.click(badge);
      expect(scrollIntoViewMock).toHaveBeenCalledWith({
        behavior: "smooth",
        block: "start",
      });
    } finally {
      target.remove();
    }
  });

  test("ShellSkeleton matches status-page-masthead geometry and horizontal gutters", () => {
    const { container } = render(<ShellSkeleton />);

    expect(container.querySelector(".status-page-masthead")).not.toBeNull();
    expect(container.querySelector(".status-page-footer-band")).not.toBeNull();
    expect(container.innerHTML).toContain("px-4 sm:px-6");
    expect(container.innerHTML).toContain("rounded-2xl");
  });

  test("Subscribe channels cache resource options per statusPageId for instant switching without skeleton flicker or duplicate fetches", async () => {
    const pageA: ObjectID = new ObjectID(
      "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
    );
    const pageB: ObjectID = new ObjectID(
      "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
    );
    let currentId: ObjectID = pageA;

    jest.spyOn(StatusPageUtil, "getStatusPageId").mockImplementation(() => {
      return currentId;
    });
    jest
      .spyOn(StatusPageUtil, "checkIfUserHasLoggedIn")
      .mockImplementation(() => {});
    jest.spyOn(StatusPageUtil, "isPreviewPage").mockReturnValue(false);

    const fetchSpy: SpyInstance<
      typeof SubscriberUtil.getCategoryCheckboxPropsBasedOnResources
    > = jest
      .spyOn(SubscriberUtil, "getCategoryCheckboxPropsBasedOnResources")
      .mockResolvedValue({
        categories: [{ id: "core", title: "Core" }],
        options: [{ value: "api", label: "API", categoryId: "core" }],
      });

    const commonProps: {
      pageRoute: Route;
      onLoadComplete: () => void;
      enableEmailSubscribers: boolean;
      enableSMSSubscribers: boolean;
      enableSlackSubscribers: boolean;
      enableMicrosoftTeamsSubscribers: boolean;
      enableWebhookSubscribers: boolean;
      allowSubscribersToChooseResources: boolean;
      allowSubscribersToChooseEventTypes: boolean;
      allowSubscribersToChooseIncidentCategories: boolean;
      incidentCategories: Array<StatusPageIncidentCategory>;
    } = {
      pageRoute: new Route("/subscribe/email"),
      onLoadComplete: () => {},
      enableEmailSubscribers: true,
      enableSMSSubscribers: true,
      enableSlackSubscribers: true,
      enableMicrosoftTeamsSubscribers: true,
      enableWebhookSubscribers: true,
      allowSubscribersToChooseResources: true,
      allowSubscribersToChooseEventTypes: true,
      allowSubscribersToChooseIncidentCategories: false,
      incidentCategories: [],
    };

    // First channel fetches resources once.
    const { unmount } = render(
      <MemoryRouter>
        <EmailSubscribe {...commonProps} />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(fetchSpy).toHaveBeenCalledTimes(1);
    });
    expect(await screen.findByText("Subscribe by Email")).toBeInTheDocument();
    unmount();

    // Switching across SMS, Slack, MS Teams, and Webhooks renders synchronously with 0 skeleton flicker and 0 extra fetches.
    const channels: Array<[string, React.ComponentType<typeof commonProps>]> = [
      ["Subscribe by SMS", SmsSubscribe],
      ["Subscribe by Slack", SlackSubscribe],
      ["Subscribe by Microsoft Teams", MicrosoftTeamsSubscribe],
      ["Subscribe by Webhook", WebhookSubscribe],
    ];

    for (const [heading, ChannelComponent] of channels) {
      const rendered: ReturnType<typeof render> = render(
        <MemoryRouter>
          <ChannelComponent {...commonProps} />
        </MemoryRouter>,
      );

      // Form renders immediately without a LoadingRegion / FormSkeleton flash.
      expect(rendered.queryByRole("status")).toBeNull();
      expect(rendered.getByText(heading)).toBeInTheDocument();
      rendered.unmount();
    }

    expect(fetchSpy).toHaveBeenCalledTimes(1);

    // Switching to a different status page fetches cleanly for that page ID.
    currentId = pageB;
    await act(async () => {
      render(
        <MemoryRouter>
          <SmsSubscribe {...commonProps} />
        </MemoryRouter>,
      );
    });
    await waitFor(() => {
      expect(fetchSpy).toHaveBeenCalledTimes(2);
    });
  });

  test("StatusPage Login, MasterPassword, and ResetPassword render password show/hide toggles", async () => {
    const statusPageId: ObjectID = new ObjectID(
      "cccccccc-cccc-cccc-cccc-cccccccccccc",
    );
    jest.spyOn(StatusPageUtil, "getStatusPageId").mockReturnValue(statusPageId);
    jest.spyOn(StatusPageUtil, "isPrivateStatusPage").mockReturnValue(true);
    jest.spyOn(StatusPageUtil, "isPreviewPage").mockReturnValue(false);
    jest.spyOn(StatusPageUtil, "requiresMasterPassword").mockReturnValue(false);
    jest.spyOn(UserUtil, "isLoggedIn").mockReturnValue(false);

    const { unmount: unmountLogin } = render(
      <MemoryRouter>
        <StatusPageLogin
          statusPageName="Acme Status"
          logoFileId={new ObjectID("11111111-1111-1111-1111-111111111111")}
          forceSSO={false}
          hasEnabledSSOConfig={false}
        />
      </MemoryRouter>,
    );
    expect(
      await screen.findByRole("button", { name: "Show password" }),
    ).toBeInTheDocument();
    unmountLogin();

    jest.spyOn(StatusPageUtil, "requiresMasterPassword").mockReturnValue(true);
    jest
      .spyOn(StatusPageUtil, "isMasterPasswordValidated")
      .mockReturnValue(false);
    const { unmount: unmountMaster } = render(
      <MemoryRouter>
        <StatusPageMasterPassword
          statusPageName="Acme Status"
          logoFileId={new ObjectID("11111111-1111-1111-1111-111111111111")}
        />
      </MemoryRouter>,
    );
    expect(
      await screen.findByRole("button", { name: "Show password" }),
    ).toBeInTheDocument();
    unmountMaster();

    jest.spyOn(StatusPageUtil, "requiresMasterPassword").mockReturnValue(false);
    render(
      <MemoryRouter>
        <StatusPageResetPassword
          statusPageName="Acme Status"
          logoFileId={new ObjectID("11111111-1111-1111-1111-111111111111")}
          forceSSO={false}
        />
      </MemoryRouter>,
    );
    expect(
      await screen.findAllByRole("button", { name: "Show password" }),
    ).toHaveLength(2);
  });
});
