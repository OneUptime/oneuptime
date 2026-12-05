import EditionLabel from "../../../UI/Components/EditionLabel/EditionLabel";
import UpdateStatusLoader from "../../../UI/Utils/UpdateStatus";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import { SecurityAdvisorySeverity } from "../../../Types/UpdateCheck/SecurityAdvisory";
import { ReleaseChannel } from "../../../Types/UpdateCheck/ReleaseChannel";
import UpdateStatusUtil, {
  UpdateState,
  UpdateStatus,
} from "../../../Types/UpdateCheck/UpdateStatus";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

/*
 * The update notice in the edition dialog's "This installation" card, with
 * breaking changes between the version that runs and the latest (#12885).
 *
 * Breaking changes ship in minor releases as well as major ones
 * (RELEASING.md), each titled with what to do. The notice used to say
 * "Upgrading picks up the latest fixes and improvements." of any minor
 * release, and offered the upgrade guide for a major alone. With 18.0.0
 * running and 18.4.0 out, it now lists the titles of the breaking changes
 * the releases between them list, newest release first, and offers the
 * guide; with none in between, it says so; with nothing read of them, it is
 * as it was.
 */

const fetchedUrls: Array<string> = [];
let statusJson: JSONObject | null = null;

jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;
  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "IS_ENTERPRISE_EDITION", {
    get: (): boolean => {
      return false;
    },
  });

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return false;
    },
  });

  return mockedConfig;
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return true;
      },
      isLoggedIn: (): boolean => {
        return true;
      },
    },
  };
});

const LICENSE: JSONObject = {
  edition: "community",
  status: null,
  verification: null,
  licenseValid: false,
  currentVersion: "18.0.0",
  latestVersion: "18.4.0",
  latestVersionPublishedAt: "2026-12-03T00:00:00.000Z",
  latestVersionCheckedAt: "2026-12-04T08:00:00.000Z",
  isUpdateAvailable: true,
  isUpdateCheckDisabled: false,
};

// What the server says of the license, and of the versions, per test.
let licenseJson: JSONObject = LICENSE;

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      fetch: (options: {
        url: { toString: () => string };
      }): Promise<HTTPResponse<JSONObject>> => {
        const url: string = options.url.toString();
        fetchedUrls.push(url);

        return Promise.resolve(
          new HTTPResponse<JSONObject>(
            200,
            url.includes("/update-status")
              ? (statusJson as JSONObject)
              : licenseJson,
            {},
          ),
        );
      },
      getFriendlyMessage: (err: unknown): string => {
        return String(err);
      },
    },
  };
});

// The breaking changes 18.1.0 and 18.4.0 list, as their notes title them.
const BREAKING_CHANGES: UpdateStatus["breakingChanges"] = [
  {
    version: "18.4.0",
    breakingChanges: [
      "Retention: A self-hosted server deletes notification logs after 30 days and run logs after 90 days, unless its admin keeps them longer (48cce9c)",
      "Helm: The small scale profile no longer runs the telemetry writer, saving a pod and 512 MiB of requested memory (#12141) (abf116e)",
    ],
  },
  {
    version: "18.1.0",
    breakingChanges: [
      "Docker Compose: The ingress listens on 127.0.0.1 unless ONEUPTIME_HTTP_HOST says otherwise (#12207)",
    ],
  },
];

const status: (overrides?: Partial<UpdateStatus>) => UpdateStatus = (
  overrides?: Partial<UpdateStatus>,
): UpdateStatus => {
  return {
    state: UpdateState.UpdateAvailable,
    currentVersion: "18.0.0",
    isVersionComparable: true,
    isUpdateCheckDisabled: false,
    latestVersion: "18.4.0",
    latestVersionPublishedAt: "2026-12-03T00:00:00.000Z",
    isUpdateAvailable: true,
    isMajorUpgrade: false,
    breakingChanges: BREAKING_CHANGES,
    breakingChangeCount: 3,
    areBreakingChangesKnown: true,
    newerReleaseSince: "2026-11-20T00:00:00.000Z",
    recommendedVersion: null,
    advisories: [],
    latestVersionCheckedAt: "2026-12-04T08:00:00.000Z",
    advisoriesCheckedAt: "2026-12-04T08:00:01.000Z",
    lastCheckAttemptedAt: "2026-12-04T08:00:00.000Z",
    lastCheckFailure: null,
    ...(overrides || {}),
  };
};

// What the footer does on every page a master admin opens.
const footerReads: (value: UpdateStatus) => Promise<void> = async (
  value: UpdateStatus,
): Promise<void> => {
  statusJson = UpdateStatusUtil.toJSON(value);
  await UpdateStatusLoader.load();
};

const openDialog: () => Promise<HTMLElement> =
  async (): Promise<HTMLElement> => {
    render(<EditionLabel />);

    fireEvent.click(screen.getByRole("button", { name: /Community Edition/i }));

    await waitFor(() => {
      expect(screen.getByText("This installation")).toBeInTheDocument();
    });

    await act(async () => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
    });

    return screen
      .getByText("This installation")
      .closest("section") as HTMLElement;
  };

const listed: (card: HTMLElement) => Array<string> = (
  card: HTMLElement,
): Array<string> => {
  return within(within(card).getByTestId("edition-breaking-changes"))
    .getAllByRole("listitem")
    .map((item: HTMLElement): string => {
      return item.textContent || "";
    });
};

beforeEach(() => {
  fetchedUrls.length = 0;
  statusJson = null;
  licenseJson = LICENSE;
  UpdateStatusLoader.clear();
});

afterEach(() => {
  cleanup();
});

describe("the update notice, with breaking changes in between", () => {
  it("with 18.0.0 running and 18.4.0 out, lists the title of each breaking change in between, newest release first", async () => {
    await footerReads(status());

    const card: HTMLElement = await openDialog();
    const list: HTMLElement = within(card).getByTestId(
      "edition-breaking-changes",
    );

    expect(list).toHaveTextContent(
      "3 breaking changes between 18.0.0 and 18.4.0",
    );
    expect(listed(card)).toEqual([
      "18.4.0 Retention: A self-hosted server deletes notification logs after 30 days and run logs after 90 days, unless its admin keeps them longer (48cce9c)",
      "18.4.0 Helm: The small scale profile no longer runs the telemetry writer, saving a pod and 512 MiB of requested memory (#12141) (abf116e)",
      "18.1.0 Docker Compose: The ingress listens on 127.0.0.1 unless ONEUPTIME_HTTP_HOST says otherwise (#12207)",
    ]);
  });

  it("offers the upgrade guide for a minor release with breaking changes, and never calls it routine", async () => {
    await footerReads(status());

    const card: HTMLElement = await openDialog();

    expect(
      within(card).getByRole("link", { name: /Read the upgrade guide/ }),
    ).toBeInTheDocument();
    expect(card).not.toHaveTextContent(
      "Upgrading picks up the latest fixes and improvements.",
    );
  });

  it("says one breaking change as one", async () => {
    await footerReads(
      status({
        breakingChanges: [BREAKING_CHANGES[1]!],
        breakingChangeCount: 1,
      }),
    );

    const card: HTMLElement = await openDialog();

    expect(
      within(card).getByTestId("edition-breaking-changes"),
    ).toHaveTextContent("1 breaking change between 18.0.0 and 18.4.0");
  });

  it("lists them under a security notice as well", async () => {
    await footerReads(
      status({
        state: UpdateState.SecurityUpdate,
        recommendedVersion: "18.4.0",
        advisories: [
          {
            ghsaId: "GHSA-aaaa-bbbb-cccc",
            cveId: null,
            summary: "A summary",
            severity: SecurityAdvisorySeverity.High,
            url: null,
            publishedAt: null,
            affectedVersions: "<= 18.0.0",
            fixedIn: "18.0.1",
          },
        ],
      }),
    );

    const card: HTMLElement = await openDialog();

    expect(
      within(within(card).getByTestId("edition-security-update")).getByTestId(
        "edition-breaking-changes",
      ),
    ).toBeInTheDocument();
    expect(listed(card)).toHaveLength(3);
  });
});

describe("the update notice, otherwise", () => {
  it("says none of the releases in between lists a breaking change, when every one was read", async () => {
    await footerReads(status({ breakingChanges: [], breakingChangeCount: 0 }));

    const card: HTMLElement = await openDialog();

    expect(within(card).queryByTestId("edition-breaking-changes")).toBeNull();
    expect(card).toHaveTextContent(
      "None of the releases in between lists a breaking change. Upgrading picks up the latest fixes and improvements.",
    );
    // Routine: nothing to read first, so no call to action.
    expect(
      within(card).queryByRole("link", { name: /Read the upgrade guide/ }),
    ).toBeNull();
  });

  it("is as it was when the releases in between were not read", async () => {
    await footerReads(
      status({
        breakingChanges: [],
        breakingChangeCount: 0,
        areBreakingChangesKnown: false,
      }),
    );

    const card: HTMLElement = await openDialog();

    expect(within(card).queryByTestId("edition-breaking-changes")).toBeNull();
    expect(card).not.toHaveTextContent("None of the releases in between");
    expect(card).toHaveTextContent(
      "Upgrading picks up the latest fixes and improvements.",
    );
  });

  it("is as it was when the footer has read nothing", async () => {
    const card: HTMLElement = await openDialog();

    expect(within(card).queryByTestId("edition-breaking-changes")).toBeNull();
    expect(within(card).getByText("Update available")).toBeInTheDocument();
  });

  it("a major upgrade is applied one at a time, whatever lies in between", async () => {
    licenseJson = { ...LICENSE, currentVersion: "17.3.0" };
    await footerReads(
      status({
        currentVersion: "17.3.0",
        isMajorUpgrade: true,
        breakingChanges: [],
        breakingChangeCount: 0,
      }),
    );

    const card: HTMLElement = await openDialog();

    expect(card).toHaveTextContent(
      "Major versions have to be applied one at a time, so check the upgrade guide before you start.",
    );
  });
});

/*
 * The release channel the installation follows (#12895). On the stable
 * channel the release the card offers is the newest stable one, so the card
 * says which channel the installation follows, with an update out and with
 * none. The release channel, the default, is not named: a pinned version is
 * on it too, and follows nothing.
 */
describe("the update notice, on the stable channel", () => {
  const STABLE_WORDS: string =
    "Follows the stable channel: releases that have been out for a week with no fix release.";

  it("says the installation follows the stable channel, beside the stable release it offers", async () => {
    await footerReads(status({ channel: ReleaseChannel.Stable }));

    const card: HTMLElement = await openDialog();

    expect(
      within(card).getByTestId("edition-update-channel"),
    ).toHaveTextContent(STABLE_WORDS);
    expect(card).toHaveTextContent("OneUptime v18.4.0 is available");
    // The breaking changes up to that stable release, as on any channel.
    expect(listed(card)).toHaveLength(3);
  });

  it("says it when the installation runs the newest stable release, too", async () => {
    licenseJson = {
      ...LICENSE,
      currentVersion: "18.2.1",
      latestVersion: "18.2.1",
      isUpdateAvailable: false,
    };
    await footerReads(
      status({
        state: UpdateState.UpToDate,
        channel: ReleaseChannel.Stable,
        currentVersion: "18.2.1",
        latestVersion: "18.2.1",
        isUpdateAvailable: false,
        breakingChanges: [],
        breakingChangeCount: 0,
        newerReleaseSince: null,
      }),
    );

    const card: HTMLElement = await openDialog();

    expect(within(card).getByText("Up to date")).toBeInTheDocument();
    expect(
      within(card).getByTestId("edition-update-channel"),
    ).toHaveTextContent(STABLE_WORDS);
  });

  it("names no channel on the release channel, the default", async () => {
    await footerReads(status());

    const card: HTMLElement = await openDialog();

    expect(within(card).queryByTestId("edition-update-channel")).toBeNull();
    expect(card).not.toHaveTextContent("stable channel");
  });

  it("names no channel when the footer has read nothing", async () => {
    const card: HTMLElement = await openDialog();

    expect(within(card).queryByTestId("edition-update-channel")).toBeNull();
  });
});
