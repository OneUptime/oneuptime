import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE FIXES ONEUPTIME HEALTH RUNS ITSELF, AS BUTTONS (#12802).
 *
 *   - a finding that offers one shows its button; pressing it runs nothing:
 *     it asks first, what it does to what, and only a confirmation posts it
 *     (POST /api/admin/health/actions/<kind>), then the card checks again;
 *   - automatic pruning opens the pruning policy filled in at 90% and 80%,
 *     with its warning;
 *   - the Enterprise Edition's kill and end wait until what they end is
 *     typed, and are offered only there;
 *   - the "Why jobs failed" card retries or discards each queue's failed
 *     jobs, as Background Queues does;
 *   - Adopt ENCRYPTION_SECRET waits until adopt is typed, then lists what
 *     still does not decrypt in a dialog of its own, and the page checks
 *     again once that is closed (#13026).
 *
 * The admin API is a stand-in; the English locale is the real one.
 */

const mockGet: MockFunction = getJestMockFunction();
const mockPost: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  const actual: { getFriendlyMessage: (err: unknown) => string } =
    jest.requireActual<{
      default: { getFriendlyMessage: (err: unknown) => string };
    }>("../../../UI/Utils/API/API").default;

  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      post: (...args: Array<unknown>): unknown => {
        return mockPost(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return actual.getFriendlyMessage(err);
      },
    },
  };
});

// A self-hosted server, whatever config.env says.
jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return false;
    },
  });

  return mockedConfig;
});

import InstallationHealthActionButton from "../../../../App/FeatureSet/AdminDashboard/src/Components/HealthActions/InstallationHealthActionButton";
import { ClickhouseMutationsBody } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ClickhouseMutations";
import { FindingRow } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import { PostgresLockWaitsBody } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/PostgresLockWaits";
import { QueueFailuresBody } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/QueueFailures";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import Email from "../../../Types/Email";
import { ClickhouseMutationsAnswer } from "../../../Types/InstallationHealth/ClickhouseMutations";
import InstallationHealthUtil, {
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  getInstallationHealthAction,
  InstallationHealthActionKind,
} from "../../../Types/InstallationHealth/InstallationHealthActions";
import { SERVER_INSTALL_KIND_ENVIRONMENT_KEY } from "../../../Types/InstallationHealth/InstallKindWords";
import { PostgresLockWaitsAnswer } from "../../../Types/InstallationHealth/PostgresLockWaits";
import { JSONObject } from "../../../Types/JSON";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import Toast from "../../../UI/Utils/Toast";
import UserUtil from "../../../UI/Utils/User";
import { readAdminDashboardLocale } from "../../Helpers/AdminDashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

const WAIT: { timeout: number } = { timeout: 20000 };

async function english(): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: readAdminDashboardLocale("en") } },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });

  return instance;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

async function renderIn(element: ReactElement): Promise<void> {
  render(
    <I18nextProvider i18n={await english()}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

function answerAction(answer: JSONObject): void {
  mockPost.mockResolvedValue(new HTTPResponse<JSONObject>(200, answer, {}));
}

// What was posted: the route's path and the body.
function posted(index: number = 0): { path: string; data: unknown } {
  const request: { url: URL; data: unknown } = mockPost.mock.calls[
    index
  ]?.[0] as {
    url: URL;
    data: unknown;
  };

  return {
    path: new globalThis.URL(request.url.toString()).pathname,
    data: request.data,
  };
}

function findingWith(
  id: string,
  kind: InstallationHealthActionKind,
  values?: Record<string, string>,
): InstallationHealthFinding {
  return InstallationHealthUtil.finding({
    id: id,
    level: InstallationHealthLevel.Fix,
    title: "A finding",
    words: "What it found.",
    fix: null,
    action: getInstallationHealthAction(kind, values),
  });
}

function textOf(element: HTMLElement): string {
  return withoutIsolateMarks(element.textContent || "");
}

let success: jest.SpyInstance;

beforeEach(() => {
  mockGet.mockReset();
  mockPost.mockReset();
  success = jest.spyOn(Toast, "success").mockReturnValue("toast");
  jest.spyOn(Toast, "info").mockReturnValue("toast");
  jest.spyOn(Toast, "error").mockReturnValue("toast");
  jest
    .spyOn(UserUtil, "getEmail")
    .mockReturnValue(new Email("admin@example.com"));
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a finding's fix", () => {
  test("a finding with no fix shows no button", async () => {
    await renderIn(
      <FindingRow
        finding={InstallationHealthUtil.finding({
          id: InstallationHealthFindingId.ClickhouseDisk,
          level: InstallationHealthLevel.Fix,
          title: "A finding",
          words: "What it found.",
          fix: null,
        })}
      />,
    );

    expect(
      screen.queryByTestId("installation-health-finding-action"),
    ).not.toBeInTheDocument();
  });

  test("the fix OneUptime runs itself is on the row, outside How to fix (#13560)", async () => {
    await renderIn(
      <FindingRow
        finding={{
          ...findingWith(
            InstallationHealthFindingId.ClickhouseDisk,
            InstallationHealthActionKind.EnableClickhousePruning,
          ),
          fix: "Give the disk more space.",
        }}
      />,
    );

    const action: HTMLElement = screen.getByRole("button", {
      name: "Turn On Automatic Pruning",
    });
    const fold: HTMLElement = screen.getByTestId(
      "installation-health-finding-fold",
    );

    // Folded, the one step OneUptime takes itself is still there to press.
    expect(fold).not.toBeVisible();
    expect(fold).toHaveTextContent("Give the disk more space.");
    expect(action).toBeVisible();
    expect(fold).not.toContainElement(action);
  });

  test("Turn On Automatic Pruning opens the pruning policy at 90% and 80% with its warning, and turns it on only once saved", async () => {
    answerAction({
      kind: "enable-clickhouse-pruning",
      isDone: true,
      words:
        "Automatic pruning is on. Once a ClickHouse disk is {{trigger}}% full, OneUptime deletes its oldest telemetry until it is {{target}}% full.",
      values: { trigger: "90", target: "80" },
    });
    const onActed: MockFunction = getJestMockFunction();

    await renderIn(
      <FindingRow
        finding={findingWith(
          InstallationHealthFindingId.ClickhouseDisk,
          InstallationHealthActionKind.EnableClickhousePruning,
        )}
        onActed={onActed}
      />,
    );

    fireEvent.click(
      screen.getByRole("button", { name: "Turn On Automatic Pruning" }),
    );
    await flush();

    const warning: HTMLElement = await screen.findByTestId(
      "installation-health-action-pruning-warning",
      {},
      WAIT,
    );

    expect(textOf(warning)).toContain(
      "Automatic pruning permanently deletes telemetry.",
    );
    expect(textOf(warning)).toContain(
      "Deleted data cannot be recovered unless you have a backup.",
    );

    const inputs: Array<HTMLInputElement> = Array.from(
      document.querySelectorAll<HTMLInputElement>("input"),
    );

    expect(
      inputs.map((input: HTMLInputElement): number => {
        return Number(input.value);
      }),
    ).toEqual([90, 80]);
    // Opening it changes nothing.
    expect(mockPost).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    await waitFor(() => {
      expect(onActed).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(posted().path).toMatch(
      /\/admin\/health\/actions\/enable-clickhouse-pruning$/,
    );
    expect(posted().data).toEqual({ triggerPercent: 90, targetPercent: 80 });
    expect(withoutIsolateMarks(String(success.mock.calls[0]?.[0]))).toBe(
      "Automatic pruning is on. Once a ClickHouse disk is 90% full, OneUptime deletes its oldest telemetry until it is 80% full.",
    );
  });

  test("Retry Failed Jobs asks first, naming the queue, and retries them only once confirmed", async () => {
    answerAction({
      kind: "retry-failed-jobs",
      isDone: true,
      words: null,
      values: { queue: "Worker" },
      failedJobs: { queue: "Worker", job: null, action: "retry", count: 4 },
    });
    const onActed: MockFunction = getJestMockFunction();

    await renderIn(
      <FindingRow
        finding={findingWith(
          InstallationHealthFindingId.BackgroundJobsFailing,
          InstallationHealthActionKind.RetryFailedJobs,
          { queue: "Worker" },
        )}
        onActed={onActed}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Retry Failed Jobs" }));
    await flush();

    expect(textOf(screen.getByTestId("confirm-modal-description"))).toBe(
      "Retry the failed jobs the Worker queue keeps? Each runs once more, now. Fix what made them fail first, or they fail again.",
    );
    expect(mockPost).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    await waitFor(() => {
      expect(onActed).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(posted()).toEqual({
      path: expect.stringMatching(
        /\/admin\/health\/actions\/retry-failed-jobs$/,
      ),
      data: { queue: "Worker" },
    });
    expect(withoutIsolateMarks(String(success.mock.calls[0]?.[0]))).toBe(
      "4 failed jobs of the Worker queue run again",
    );
  });

  test("Send Test Email names the address it goes to, and a refused one says why in its dialog without checking again", async () => {
    mockPost.mockResolvedValue(
      new HTTPErrorResponse(
        500,
        { message: "Connection is closed." } as JSONObject,
        {},
      ),
    );
    const onActed: MockFunction = getJestMockFunction();

    await renderIn(
      <FindingRow
        finding={findingWith(
          "setup-email",
          InstallationHealthActionKind.SendTestEmail,
        )}
        onActed={onActed}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Send Test Email" }));
    await flush();

    expect(textOf(screen.getByTestId("confirm-modal-description"))).toBe(
      "Send a test email to admin@example.com? It goes out through this server's email settings, as every email OneUptime sends does.",
    );

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(
      await screen.findByText(/Connection is closed\./, {}, WAIT),
    ).toBeInTheDocument();
    expect(onActed).not.toHaveBeenCalled();
    expect(success).not.toHaveBeenCalled();
  });
});

describe("adopting ENCRYPTION_SECRET (#13026)", () => {
  const ADOPTED: string =
    "ENCRYPTION_SECRET is now the key this database is encrypted with. Take ALLOW_ENCRYPTION_SECRET_MISMATCH out and restart OneUptime: from then on it checks this key at every start.";

  test("runs only once adopt is typed, then lists what still does not decrypt, by column and row, until the dialog is closed", async () => {
    answerAction({
      kind: "adopt-encryption-secret",
      isDone: true,
      words: ADOPTED,
      values: { seconds: "20" },
      adoption: {
        isWritten: true,
        isComplete: false,
        undecryptable: [
          {
            table: "ProjectSMTPConfig",
            column: "password",
            count: 3,
            rows: [
              { id: "a1", name: "Mail relay", projectId: "p1" },
              { id: "a2", projectId: "p2" },
            ],
          },
          {
            table: "GlobalConfig",
            column: "twilioAuthToken",
            count: 1,
            rows: [{ id: "g1" }],
          },
        ],
      },
    });
    const onActed: MockFunction = getJestMockFunction();

    await renderIn(
      <FindingRow
        finding={findingWith(
          InstallationHealthFindingId.EncryptionSecretMismatch,
          InstallationHealthActionKind.AdoptEncryptionSecret,
        )}
        onActed={onActed}
      />,
    );

    fireEvent.click(
      screen.getByRole("button", { name: "Adopt ENCRYPTION_SECRET" }),
    );
    await flush();

    expect(textOf(screen.getByTestId("confirm-modal-description"))).toBe(
      "Make the ENCRYPTION_SECRET this server runs with the key this database is encrypted with? Do this only when the key the data was written with is lost for good: what that key encrypted stays unreadable, and is listed once this is done, for you to enter again. If you can still find that key, set ENCRYPTION_SECRET back to it instead.",
    );

    const submit: HTMLElement = screen.getByTestId(
      "modal-footer-submit-button",
    );

    expect(submit).toBeDisabled();

    fireEvent.change(
      screen.getByTestId("delete-confirmation-type-to-confirm-input"),
      { target: { value: "adop" } },
    );
    expect(submit).toBeDisabled();

    fireEvent.change(
      screen.getByTestId("delete-confirmation-type-to-confirm-input"),
      { target: { value: "adopt" } },
    );
    expect(submit).not.toBeDisabled();
    expect(mockPost).not.toHaveBeenCalled();

    fireEvent.click(submit);
    await flush();

    const done: HTMLElement = await screen.findByTestId(
      "encryption-secret-adoption-done",
      {},
      WAIT,
    );

    expect(textOf(done)).toBe(ADOPTED);
    expect(posted()).toEqual({
      path: expect.stringMatching(
        /\/admin\/health\/actions\/adopt-encryption-secret$/,
      ),
      data: {},
    });

    // Each column, how many of its values, and the first of its rows.
    const columns: Array<HTMLElement> = screen.getAllByTestId(
      "encryption-secret-adoption-column",
    );

    expect(columns).toHaveLength(2);
    expect(textOf(columns[0]!)).toContain("ProjectSMTPConfig.password");
    expect(textOf(columns[0]!)).toContain("3 values");
    expect(textOf(columns[1]!)).toContain("GlobalConfig.twilioAuthToken");
    expect(textOf(columns[1]!)).toContain("1 value");
    expect(
      screen
        .getAllByTestId("encryption-secret-adoption-row")
        .map((row: HTMLElement): string => {
          return textOf(row);
        }),
    ).toEqual(["Mail relayID a1Project ID p1", "ID a2Project ID p2", "ID g1"]);
    expect(textOf(screen.getByTestId("encryption-secret-adoption-more"))).toBe(
      "1 more",
    );

    // Its reading stopped: there may be more, and where to read them all.
    expect(
      textOf(
        screen.getByTestId("encryption-secret-adoption-incomplete"),
      ).replace(/\u00a0/g, " "),
    ).toBe(
      "OneUptime stopped reading after 20 seconds, so there may be more. To list them all, run npm run adopt-encryption-secret on Docker Compose, or node AdoptEncryptionSecret.js in an app pod on Kubernetes: neither changes anything.",
    );
    expect(
      screen.queryByTestId("encryption-secret-adoption-all-decrypt"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId("encryption-secret-adoption-hashed-only"),
    ).toBeInTheDocument();

    // No toast: the list stays until it is closed, then the page checks again.
    expect(success).not.toHaveBeenCalled();
    expect(onActed).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("modal-footer-close-button"));
    await flush();

    expect(onActed).toHaveBeenCalledTimes(1);
    expect(
      screen.queryByTestId("encryption-secret-adoption"),
    ).not.toBeInTheDocument();
  });

  test("a key that already is the database's is said so, with every value decrypting, and nothing listed", async () => {
    answerAction({
      kind: "adopt-encryption-secret",
      isDone: false,
      words:
        "ENCRYPTION_SECRET already is the key this database is encrypted with: nothing was changed.",
      values: { seconds: "20" },
      adoption: { isWritten: false, isComplete: true, undecryptable: [] },
    });

    await renderIn(
      <InstallationHealthActionButton
        action={getInstallationHealthAction(
          InstallationHealthActionKind.AdoptEncryptionSecret,
        )}
      />,
    );

    fireEvent.click(
      screen.getByRole("button", { name: "Adopt ENCRYPTION_SECRET" }),
    );
    await flush();
    fireEvent.change(
      screen.getByTestId("delete-confirmation-type-to-confirm-input"),
      { target: { value: "adopt" } },
    );
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    expect(
      textOf(
        await screen.findByTestId("encryption-secret-adoption-done", {}, WAIT),
      ),
    ).toBe(
      "ENCRYPTION_SECRET already is the key this database is encrypted with: nothing was changed.",
    );
    expect(
      textOf(screen.getByTestId("encryption-secret-adoption-all-decrypt")),
    ).toBe("Every stored value decrypts with it.");
    expect(
      screen.queryByTestId("encryption-secret-adoption-column"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("encryption-secret-adoption-incomplete"),
    ).not.toBeInTheDocument();
  });

  /*
   * #13405: the standalone quickstart has no config.env, npm run
   * adopt-encryption-secret or app pod. Its settings are in the .env
   * beside compose.quickstart.yml, and its commands are
   * compose.quickstart.yml's.
   */
  test("on the standalone quickstart, what to do next names the .env beside compose.quickstart.yml and its own docker compose commands", async () => {
    answerAction({
      kind: "adopt-encryption-secret",
      isDone: true,
      words: ADOPTED,
      values: { seconds: "20" },
      adoption: { isWritten: true, isComplete: false, undecryptable: [] },
    });
    process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY] =
      ServerInstallKind.DockerComposeQuickstart;

    try {
      await renderIn(
        <InstallationHealthActionButton
          action={getInstallationHealthAction(
            InstallationHealthActionKind.AdoptEncryptionSecret,
          )}
        />,
      );

      fireEvent.click(
        screen.getByRole("button", { name: "Adopt ENCRYPTION_SECRET" }),
      );
      await flush();
      fireEvent.change(
        screen.getByTestId("delete-confirmation-type-to-confirm-input"),
        { target: { value: "adopt" } },
      );
      fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
      await flush();

      const done: string = textOf(
        await screen.findByTestId("encryption-secret-adoption-done", {}, WAIT),
      );
      const incomplete: string = textOf(
        screen.getByTestId("encryption-secret-adoption-incomplete"),
      ).replace(/\u00a0/g, " ");

      expect(done).toBe(
        "ENCRYPTION_SECRET is now the key this database is encrypted with. Take ALLOW_ENCRYPTION_SECRET_MISMATCH out of .env beside compose.quickstart.yml and run docker compose -f compose.quickstart.yml up -d: from then on it checks this key at every start.",
      );
      expect(incomplete).toBe(
        "OneUptime stopped reading after 20 seconds, so there may be more. To list them all, run docker compose -f compose.quickstart.yml exec -e ENCRYPTION_SECRET_FILE=/run/oneuptime-secrets/ENCRYPTION_SECRET -e DATABASE_PASSWORD_FILE=/run/oneuptime-secrets/DATABASE_PASSWORD app node AdoptEncryptionSecret.js beside compose.quickstart.yml: it changes nothing.",
      );

      for (const words of [done, incomplete]) {
        expect(words).not.toMatch(/config\.env|\bnpm\b|\bHelm\b|kubectl|pod/);
      }
    } finally {
      delete process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY];
    }
  });
});

describe("the Enterprise Edition's kill and end", () => {
  test("Kill Mutation runs only once the mutation's ID is typed", async () => {
    answerAction({
      kind: "kill-clickhouse-mutation",
      isDone: true,
      words: "Mutation {{mutation}} of {{database}}.{{table}} killed.",
      values: {
        mutation: "mutation_7.txt",
        database: "oneuptime",
        table: "Log",
      },
    });
    const onActed: MockFunction = getJestMockFunction();

    await renderIn(
      <InstallationHealthActionButton
        action={getInstallationHealthAction(
          InstallationHealthActionKind.KillClickhouseMutation,
          { database: "oneuptime", table: "Log", mutation: "mutation_7.txt" },
        )}
        onActed={onActed}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Kill Mutation" }));
    await flush();

    expect(textOf(screen.getByTestId("confirm-modal-description"))).toBe(
      "Kill mutation mutation_7.txt of oneuptime.Log? ClickHouse stops it for good: the parts it has not changed stay as they are, and the mutations after it on the table can run.",
    );

    const submit: HTMLElement = screen.getByTestId(
      "modal-footer-submit-button",
    );

    expect(submit).toBeDisabled();

    fireEvent.change(
      screen.getByTestId("delete-confirmation-type-to-confirm-input"),
      { target: { value: "mutation_7" } },
    );
    expect(submit).toBeDisabled();

    fireEvent.change(
      screen.getByTestId("delete-confirmation-type-to-confirm-input"),
      { target: { value: "mutation_7.txt" } },
    );
    expect(submit).not.toBeDisabled();
    expect(mockPost).not.toHaveBeenCalled();

    fireEvent.click(submit);
    await flush();

    await waitFor(() => {
      expect(onActed).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(posted()).toEqual({
      path: expect.stringMatching(
        /\/admin\/health\/actions\/kill-clickhouse-mutation$/,
      ),
      data: { database: "oneuptime", table: "Log", mutation: "mutation_7.txt" },
    });
    expect(withoutIsolateMarks(String(success.mock.calls[0]?.[0]))).toBe(
      "Mutation mutation_7.txt of oneuptime.Log killed.",
    );
  });

  test("the ClickHouse page offers Kill Mutation on failed mutations on the Enterprise Edition only", async () => {
    const answer: ClickhouseMutationsAnswer = {
      checked: true,
      unfinished: 2,
      failed: 1,
      mutations: [
        {
          database: "oneuptime",
          table: "Log",
          mutationId: "mutation_7.txt",
          partsToDo: 3,
          createdAt: "2026-12-04T10:00:00.000Z",
          failedAt: "2026-12-04T10:05:00.000Z",
          failReason: "Memory limit exceeded",
        },
        {
          database: "oneuptime",
          table: "Span",
          mutationId: "mutation_8.txt",
          partsToDo: 1,
          createdAt: "2026-12-04T10:00:00.000Z",
          failedAt: null,
          failReason: null,
        },
      ],
      activeMerges: 0,
      settings: [],
    };

    await renderIn(<ClickhouseMutationsBody answer={answer} canKill={false} />);

    expect(
      screen.queryByTestId("clickhouse-mutation-kill-button"),
    ).not.toBeInTheDocument();

    cleanup();

    await renderIn(<ClickhouseMutationsBody answer={answer} canKill={true} />);

    expect(
      screen.getAllByTestId("clickhouse-mutation-kill-button"),
    ).toHaveLength(1);
  });

  test("the PostgreSQL page offers End Blocking Query on the Enterprise Edition only, for the process that holds the lock", async () => {
    answerAction({
      kind: "terminate-postgres-backend",
      isDone: true,
      words: "PostgreSQL process {{pid}} ended.",
      values: { pid: "4242" },
    });
    const answer: PostgresLockWaitsAnswer = {
      checked: true,
      waits: [
        {
          waitingPid: 1717,
          waitingSeconds: 40,
          waitEvent: "Lock: transactionid",
          waitingQuery: "UPDATE ...",
          blockingPid: 4242,
          blockingState: "idle in transaction",
          blockingSeconds: 600,
          blockingQuery: "SELECT ...",
        },
      ],
    };
    const onActed: MockFunction = getJestMockFunction();

    await renderIn(<PostgresLockWaitsBody answer={answer} canEnd={false} />);

    expect(
      screen.queryByTestId("postgres-lock-wait-end-button"),
    ).not.toBeInTheDocument();

    cleanup();

    await renderIn(
      <PostgresLockWaitsBody answer={answer} canEnd={true} onActed={onActed} />,
    );

    fireEvent.click(screen.getByTestId("postgres-lock-wait-end-button"));
    await flush();

    expect(
      screen.getByTestId("delete-confirmation-type-to-confirm-name"),
    ).toHaveTextContent("4242");
    expect(screen.getByTestId("modal-footer-submit-button")).toBeDisabled();

    fireEvent.change(
      screen.getByTestId("delete-confirmation-type-to-confirm-input"),
      { target: { value: "4242" } },
    );
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    await waitFor(() => {
      expect(onActed).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(posted().data).toEqual({ pid: "4242" });
  });
});

describe("the queues of the card that says why jobs failed", () => {
  test("a queue that keeps failed jobs retries them at once, and asks before it discards them", async () => {
    const onActed: MockFunction = getJestMockFunction();

    await renderIn(
      <QueueFailuresBody
        answer={{
          checked: true,
          queues: [
            { queueName: "Worker", failed: 3, waiting: 0, reasons: [] },
            { queueName: "Telemetry", failed: 0, waiting: 12, reasons: [] },
          ],
          unreadQueues: [],
        }}
        onActed={onActed}
      />,
    );

    // Only the queue that keeps failed jobs.
    expect(screen.getAllByTestId("queue-failed-jobs-actions")).toHaveLength(1);

    answerAction({ queue: "Worker", job: null, action: "retry", count: 3 });
    fireEvent.click(screen.getByTestId("queue-failed-jobs-retry"));
    await flush();

    await waitFor(() => {
      expect(onActed).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(posted()).toEqual({
      path: expect.stringMatching(
        /\/admin\/health\/queues\/Worker\/failed-jobs\/retry$/,
      ),
      data: {},
    });

    answerAction({ queue: "Worker", job: null, action: "discard", count: 3 });
    fireEvent.click(screen.getByTestId("queue-failed-jobs-discard"));
    await flush();

    expect(textOf(screen.getByTestId("confirm-modal-description"))).toBe(
      "Discard the 3 failed jobs the Worker queue keeps? They are removed with their data, and never run.",
    );
    expect(mockPost).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    await waitFor(() => {
      expect(onActed).toHaveBeenCalledTimes(2);
    }, WAIT);

    expect(posted(1).path).toMatch(
      /\/admin\/health\/queues\/Worker\/failed-jobs\/discard$/,
    );
  });
});
