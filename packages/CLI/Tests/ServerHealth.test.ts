import {
  ServerHealthVerdict,
  serverHealthLinesOf,
  serverHealthVerdictOf,
} from "../Utils/ServerHealth";

/*
 * `oneuptime doctor`'s server-health check reads the server's own answer
 * to GET /api/admin/health/doctor (#12810): what it found, at what level,
 * and which checks could not run. These are the answers a server, of any
 * version, or a proxy in front of it, can give.
 */
describe("serverHealthVerdictOf", () => {
  const API_URL: string = "https://oneuptime.example.com:8443/";

  it("leaves out what is not a finding, and links the Admin Dashboard on the server's own address", () => {
    const verdict: ServerHealthVerdict = serverHealthVerdictOf(
      {
        findings: [
          null,
          "valkey",
          { id: "note-only", level: "note", sentence: "Not a level." },
          { id: "no-words", level: "fix", title: "Valkey" },
          {
            id: "setup-email",
            level: "fix",
            title: "Email",
            sentence: "Not set up yet: OneUptime cannot send invitations.",
            fixSentence: null,
            adminPath: "/admin/settings/smtp",
            guidePath: null,
          },
        ],
        checked: ["postgres"],
      },
      API_URL,
    );

    expect(verdict).toEqual({
      status: "fail",
      detail: "The server reports 1 finding to fix.",
      findings: [
        {
          id: "setup-email",
          level: "fix",
          title: "Email",
          sentence: "Not set up yet: OneUptime cannot send invitations.",
          fix: null,
          link: "https://oneuptime.example.com:8443/admin/settings/smtp",
        },
      ],
      unchecked: [],
    });
    expect(serverHealthLinesOf(verdict.findings, verdict.unchecked)).toEqual([
      "    To fix: Email: Not set up yet: OneUptime cannot send invitations.",
      "      Fix: https://oneuptime.example.com:8443/admin/settings/smtp",
    ]);
  });

  it("does not name twice a check that could not run and is a finding of its own", () => {
    const verdict: ServerHealthVerdict = serverHealthVerdictOf(
      {
        findings: [
          {
            id: "unchecked-clickhouse-disk",
            level: "warn",
            title: "ClickHouse disk",
            sentence: "Could not be checked: the query ran into its limit.",
            fixSentence: null,
            adminPath: "/admin/health/clickhouse",
          },
        ],
        checked: ["postgres", "clickhouse"],
        unchecked: [
          {
            check: "clickhouse-disk",
            title: "ClickHouse disk",
            sentence: "Could not be checked: the query ran into its limit.",
          },
          {
            check: "valkey-health",
            title: "Valkey health",
            sentence:
              "Could not be checked, as Valkey does not list its connections.",
          },
        ],
      },
      API_URL,
    );

    expect(verdict.status).toBe("warn");
    expect(verdict.detail).toBe(
      "The server reports 1 finding worth a look; 1 check could not run.",
    );
    expect(verdict.unchecked).toEqual([
      {
        check: "valkey-health",
        title: "Valkey health",
        sentence:
          "Could not be checked, as Valkey does not list its connections.",
      },
    ]);
  });

  it.each([
    ["no body", undefined],
    ["a page", "<html>Bad gateway</html>"],
    ["a list", []],
    ["an answer without findings", { status: "healthy" }],
  ])("warns, and passes nothing, on %s", (_name: string, data: unknown) => {
    const verdict: ServerHealthVerdict = serverHealthVerdictOf(data, API_URL);

    expect(verdict.status).toBe("warn");
    expect(verdict.findings).toEqual([]);
  });

  it("passes when the server found nothing wrong, and says so for an answer older than its list of checks", () => {
    expect(serverHealthVerdictOf({ findings: [] }, API_URL)).toEqual({
      status: "pass",
      detail: "The server found nothing wrong.",
      findings: [],
      unchecked: [],
    });
  });
});
