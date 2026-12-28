import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import * as React from "react";
import ApiKeyLifecyclePill, {
  ApiKeyExpiryCell,
  ApiKeyLifecycleState,
  getApiKeyLifecycleState,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ApiKey/ApiKeyLifecyclePill";
import ApiKeyAccessCell, {
  ApiKeyAccessSummaryData,
  loadApiKeyAccessSummaries,
  summarizeApiKeyAccess,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ApiKey/ApiKeyAccessSummary";
import ShownOnceSecretModal, {
  SHOWN_ONCE_COPY_HEADER_TEST_ID,
  SHOWN_ONCE_SNIPPETS_TEST_ID,
  SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID,
  SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID,
  getApiKeyShownOnceSnippets,
} from "../../../UI/Components/ShownOnceSecret/ShownOnceSecretModal";
import Clipboard from "../../../UI/Utils/Clipboard";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import APIKey from "../../../Models/DatabaseModels/ApiKey";
import APIKeyPermission from "../../../Models/DatabaseModels/ApiKeyPermission";
import ApiKeyCustomRole from "../../../Models/DatabaseModels/ApiKeyCustomRole";
import CustomRole from "../../../Models/DatabaseModels/CustomRole";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  extractInviteTeamIds,
  normalizePastedInviteEmails,
  ParsedInviteEmails,
  parseInviteEmails,
} from "../../../Utils/BatchInviteEmails";

describe("API Keys lifecycle accuracy & Access summary (#12003)", () => {
  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("derives Expired (even when isEnabled=true), Expiring soon (within 14d), Paused, and Active accurately", () => {
    const now: Date = new Date("2026-12-02T12:00:00.000Z");

    expect(
      getApiKeyLifecycleState(
        {
          isEnabled: true,
          expiresAt: new Date("2026-12-01T00:00:00.000Z"),
        },
        now,
      ),
    ).toBe(ApiKeyLifecycleState.Expired);

    expect(
      getApiKeyLifecycleState(
        {
          isEnabled: false,
          expiresAt: new Date("2026-11-01T00:00:00.000Z"),
        },
        now,
      ),
    ).toBe(ApiKeyLifecycleState.Expired);

    expect(
      getApiKeyLifecycleState(
        {
          isEnabled: true,
          expiresAt: new Date("2026-12-10T12:00:00.000Z"),
        },
        now,
      ),
    ).toBe(ApiKeyLifecycleState.ExpiringSoon);

    expect(
      getApiKeyLifecycleState(
        {
          isEnabled: false,
          expiresAt: new Date("2027-06-01T00:00:00.000Z"),
        },
        now,
      ),
    ).toBe(ApiKeyLifecycleState.Paused);

    expect(
      getApiKeyLifecycleState(
        {
          isEnabled: true,
          expiresAt: new Date("2027-06-01T00:00:00.000Z"),
        },
        now,
      ),
    ).toBe(ApiKeyLifecycleState.Active);
  });

  test("renders Expired badge and relative expiry countdown instead of green Enabled", () => {
    const expiredKey: APIKey = new APIKey();
    expiredKey.isEnabled = true;
    expiredKey.expiresAt = new Date(Date.now() - 86_400_000 * 3);

    render(
      <div>
        <ApiKeyLifecyclePill apiKey={expiredKey} />
        <ApiKeyExpiryCell expiresAt={expiredKey.expiresAt} />
      </div>,
    );

    expect(screen.getByTestId("api-key-lifecycle-pill")).toHaveTextContent(
      "Expired",
    );
    expect(screen.queryByText("Enabled")).toBeNull();
    expect(screen.getByTestId("api-key-expiry-relative")).toHaveTextContent(
      /days ago/,
    );
  });

  test("loads Access summaries in one batched query per table (zero N+1) and summarizes roles, custom roles, counts, and No permissions", async () => {
    const keyA: string = "12003000-0000-4000-8000-00000000a001";
    const keyB: string = "12003000-0000-4000-8000-00000000a002";
    const keyC: string = "12003000-0000-4000-8000-00000000a003";
    const projectId: ObjectID = new ObjectID(
      "12003000-0000-4000-8000-000000000001",
    );

    const perm1: APIKeyPermission = new APIKeyPermission();
    perm1.apiKeyId = new ObjectID(keyA);
    perm1.permission = Permission.ProjectAdmin;

    const customRole: CustomRole = new CustomRole();
    customRole.name = "Incident Responder";
    const crLink: ApiKeyCustomRole = new ApiKeyCustomRole();
    crLink.apiKeyId = new ObjectID(keyB);
    crLink.customRole = customRole;

    const getListSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "getList")
      .mockImplementation(async (params: { modelType: unknown }) => {
        if (params.modelType === APIKeyPermission) {
          return { data: [perm1], count: 1, skip: 0, limit: 1000 } as never;
        }
        return { data: [crLink], count: 1, skip: 0, limit: 1000 } as never;
      });

    const summaries: Map<string, ApiKeyAccessSummaryData> =
      await loadApiKeyAccessSummaries({
        apiKeyIds: [keyA, keyB, keyC],
        projectId: projectId,
      });

    // At most 2 batched queries for 3 keys (1 for permissions, optional 1 for custom roles) — zero N+1!
    expect(getListSpy.mock.calls.length).toBeLessThanOrEqual(2);
    expect(getListSpy.mock.calls.length).toBeGreaterThanOrEqual(1);
    expect(summaries.get(keyA)).toEqual({
      builtInRoles: ["Project Admin"],
      customRoles: [],
      otherPermissionCount: 0,
      totalPermissionCount: 1,
    });
    expect(summaries.get(keyC)).toEqual({
      builtInRoles: [],
      customRoles: [],
      otherPermissionCount: 0,
      totalPermissionCount: 0,
    });

    const customRoleSummary: ApiKeyAccessSummaryData = summarizeApiKeyAccess({
      permissions: [],
      customRoleNames: ["Incident Responder"],
    });

    render(
      <div>
        <div data-testid="cell-a">
          <ApiKeyAccessCell summary={summaries.get(keyA)} isLoading={false} />
        </div>
        <div data-testid="cell-b">
          <ApiKeyAccessCell summary={customRoleSummary} isLoading={false} />
        </div>
        <div data-testid="cell-c">
          <ApiKeyAccessCell summary={summaries.get(keyC)} isLoading={false} />
        </div>
      </div>,
    );

    expect(screen.getByTestId("cell-a")).toHaveTextContent("Project Admin");
    expect(screen.getByTestId("cell-b")).toHaveTextContent(
      "Incident Responder",
    );
    expect(screen.getByTestId("cell-c")).toHaveTextContent("No permissions");

    expect(
      summarizeApiKeyAccess({
        permissions: [
          Permission.ReadProjectMonitor,
          Permission.CreateProjectMonitor,
        ],
        customRoleNames: [],
      }),
    ).toEqual({
      builtInRoles: [],
      customRoles: [],
      otherPermissionCount: 2,
      totalPermissionCount: 2,
    });
  });
});

describe("ShownOnceSecretModal uncopied guard & quick-copy snippets (#12003)", () => {
  beforeEach(() => {
    jest.spyOn(Clipboard, "copyToClipboard").mockResolvedValue(true);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("warns when Done is clicked before copying, allows second-click 'Done anyway', and copies opt-in API key quick snippets through Clipboard", async () => {
    const onDone: Mock = jest.fn();

    render(
      <ShownOnceSecretModal
        title="Your new API key"
        description="Save it now."
        secret="ou_secret_abc123"
        snippets={getApiKeyShownOnceSnippets("ou_secret_abc123")}
        doneButtonText="Done"
        onDone={onDone}
      />,
    );

    // Clicking Done before copying shows warning and does NOT close yet.
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(onDone).not.toHaveBeenCalled();
    expect(
      screen.getByTestId(SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Done anyway" }),
    ).toBeInTheDocument();

    // Opening collapsible quick-copy snippets and copying marks the secret copied & clears the warning.
    fireEvent.click(screen.getByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID));
    const snippets: HTMLElement = screen.getByTestId(
      SHOWN_ONCE_SNIPPETS_TEST_ID,
    );
    expect(snippets).toHaveTextContent("ApiKey: ou_secret_abc123");
    expect(snippets).toHaveTextContent(
      'export ONEUPTIME_API_KEY="ou_secret_abc123"',
    );

    await act(async () => {
      fireEvent.click(
        within(snippets).getByTestId(SHOWN_ONCE_COPY_HEADER_TEST_ID),
      );
    });

    expect(Clipboard.copyToClipboard).toHaveBeenCalledWith(
      "ApiKey: ou_secret_abc123",
    );
    expect(
      screen.queryByTestId(SHOWN_ONCE_UNCOPIED_WARNING_TEST_ID),
    ).toBeNull();

    // After copying, Done dismisses immediately on the first click.
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(onDone).toHaveBeenCalledTimes(1);
  });

  test("omits quick-copy snippets by default when snippets prop is not provided (#12123)", () => {
    render(
      <ShownOnceSecretModal
        title="Generic secret"
        description="Save it now."
        secret="ou_generic_secret"
        doneButtonText="Done"
        onDone={jest.fn()}
      />,
    );

    expect(screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TOGGLE_TEST_ID)).toBeNull();
    expect(screen.queryByTestId(SHOWN_ONCE_SNIPPETS_TEST_ID)).toBeNull();
    expect(document.body.textContent).not.toContain("ApiKey:");
    expect(document.body.textContent).not.toContain("ONEUPTIME_API_KEY");
  });
});

describe("BatchInviteEmails parsing, deduplication & validation (#12003)", () => {
  test("parses comma, newline, and semicolon-separated addresses, deduplicates case-insensitively, and flags invalid entries", () => {
    const parsed: ParsedInviteEmails = parseInviteEmails(
      "alice@example.com, BOB@example.com\nalice@example.com; not-an-email\ncharlie@example.com",
    );

    expect(parsed.emails).toEqual([
      "alice@example.com",
      "bob@example.com",
      "charlie@example.com",
    ]);
    expect(parsed.invalidEmails).toEqual(["not-an-email"]);
    expect(parsed.duplicateCount).toBe(1);
  });

  test("normalizes pasted multi-line lists and extracts multi-team selections", () => {
    expect(
      normalizePastedInviteEmails(
        "a@example.com\nb@example.com; c@example.com",
      ),
    ).toBe("a@example.com, b@example.com, c@example.com");

    const id1: string = "12003000-0000-4000-8000-000000000001";
    const id2: string = "12003000-0000-4000-8000-000000000002";
    const id3: string = "12003000-0000-4000-8000-000000000003";

    expect(
      extractInviteTeamIds([id1, { _id: id2 }, new ObjectID(id3), id1]),
    ).toEqual([id1, id2, id3]);
  });
});
