import slugify from "Common/Utils/MarkdownSlugify";
import {
  WorkflowTemplate,
  WorkflowTemplateCategory,
  buildGraphForTemplate,
  getWorkflowTemplatesByCategory,
} from "Common/Types/Workflow/Templates";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * What the integration pages say, held to the product in every language.
 *
 * People look a troubleshooting entry up with the words of Last Error, set
 * the constants a page's table names, and plan for as many incidents as it
 * promises. Markdown is not compiled, so these tests are what notices when a
 * page and the server or a template part ways.
 */

const PACKAGES_ROOT: string = path.resolve(__dirname, "../../../..");
const CONTENT_DIR: string = path.join(
  PACKAGES_ROOT,
  "App/FeatureSet/Docs/Content",
);
const LANGUAGES: Array<string> = [...SUPPORTED_DOCS_LANGUAGE_CODES];

const PAGES: Array<string> = [
  "integrations/aws-security-hub",
  "integrations/crowdsec",
  "integrations/crowdstrike-falcon",
  "integrations/google-secops",
  "integrations/google-workspace",
  "integrations/grafana",
  "integrations/huntress",
  "integrations/index",
  "integrations/jira",
  "integrations/microsoft-defender-xdr",
  "integrations/microsoft-dynamics-365",
  "integrations/microsoft-entra-id",
  "integrations/microsoft-sentinel",
  "integrations/neuvector",
  "integrations/okta",
  "integrations/prometheus-alertmanager",
  "monitor/incoming-request-monitor",
];

function readPage(language: string, page: string): string {
  return fs.readFileSync(
    path.join(CONTENT_DIR, language, `${page}.md`),
    "utf8",
  );
}

function readRust(relativePath: string): string {
  return readRustModuleSource(
    path.resolve(PACKAGES_ROOT, "../rust/crates", relativePath),
  );
}

// Why a connection could not sign in to AWS (#14913), in the page's order.
const AWS_SIGN_IN_ERRORS: Array<string> = [
  "AWS did not let the access key sign in to the role",
  "AWS did not let OneUptime sign in to the role",
  "The role lets OneUptime sign in without your project's external ID",
  "AWS did not accept the access key",
  "This OneUptime does not let connections sign in as its own AWS identity",
  "This server has no AWS credentials of its own that work",
  "AWS did not accept this server's own AWS credentials",
  "AWS did not answer while OneUptime signed in to the role",
];

// The check a connection with a role has, as the server names it.
const AWS_ROLE_CHECK: string = "Sign in to the IAM role";

const AWS_IDENTITY_SETTING: { name: string; helm: string } = {
  name: "SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY",
  helm: "securityEventConnections.allowServerAwsIdentity",
};

function linesWith(text: string, part: string): Array<string> {
  return text.split("\n").filter((line: string): boolean => {
    return line.includes(part);
  });
}

// The scripts and settings of the templates of a category, as they are saved.
function templatesOf(category: WorkflowTemplateCategory): string {
  return getWorkflowTemplatesByCategory(category)
    .map((template: WorkflowTemplate): string => {
      return JSON.stringify(
        buildGraphForTemplate(template.id, (): string => {
          return "id";
        }),
      );
    })
    .join("\n");
}

describe("what the server and the templates do", () => {
  test("no template asks whether a record is private: no workflow starts on one", () => {
    for (const category of Object.values(WorkflowTemplateCategory)) {
      expect(templatesOf(category)).not.toMatch(/SYNC_PRIVATE|isPrivate/);
    }
  });

  test("the Jira template for edits says that a save without a change posts nothing", () => {
    const description: string = getWorkflowTemplatesByCategory(
      WorkflowTemplateCategory.Jira,
    )
      .map((template: WorkflowTemplate): string => {
        return template.workflowDescription;
      })
      .join("\n");

    expect(description).toContain(
      "A save that changes none of them posts nothing.",
    );
  });

  test("the server writes the errors the pages quote", () => {
    const connectors: string = readRust("ou-security-connectors/src");

    for (const said of [
      "AWS Security Hub findings request",
      "did not complete: ",
      "timed out after {} seconds with no response.",
      "Falcon rate limited the request, X-RateLimit-RetryAfter: {after}",
      "it asked to retry after {} seconds",
      '"cloud", &format!("must be one of: {}."',
    ]) {
      expect(connectors).toContain(said);
    }
  });

  test("the server writes what the Security Hub page quotes of signing in to AWS", () => {
    const platform: string = readRust(
      "ou-domain-platform/src/security_connections",
    );
    const connectors: string = readRust("ou-security-connectors/src");

    for (const said of AWS_SIGN_IN_ERRORS) {
      expect(platform).toContain(said);
    }

    expect(connectors).toContain(`"${AWS_ROLE_CHECK}"`);
    expect(platform).toContain(`"${AWS_IDENTITY_SETTING.name}"`);
    // The hosts of AWS STS that "Before you begin" lets through.
    expect(connectors).toContain("sts.{home}.amazonaws.com{china}");
    expect(readRust("ou-http-kit/src/aws_partition.rs")).toMatch(
      /"cn-north-1"[\s\S]*"us-gov-west-1"[\s\S]*"us-east-1"/,
    );
  });

  test("the server opens as many incidents of their own as the pages say", () => {
    expect(readRust("ou-monitor/src/records")).toContain(
      "const MAX_SERIES_RECORDS_PER_EVALUATION: usize = 50;",
    );
  });
});

describe.each(LANGUAGES)(
  "the integration pages in %s",
  (language: string): void => {
    test("have a line for each line of the English page", () => {
      for (const page of PAGES) {
        expect(`${page} ${readPage(language, page).split("\n").length}`).toBe(
          `${page} ${readPage("en", page).split("\n").length}`,
        );
      }
    });

    test.each([
      ["integrations/jira", WorkflowTemplateCategory.Jira],
      [
        "integrations/microsoft-dynamics-365",
        WorkflowTemplateCategory.Dynamics365,
      ],
    ])(
      "%s names only constants its templates' scripts have",
      (page: string, category: WorkflowTemplateCategory): void => {
        const scripts: string = templatesOf(category);
        const constants: Array<string> = linesWith(
          readPage(language, page),
          "| `",
        ).flatMap((line: string): Array<string> => {
          return (line.split("|")[1]!.match(/`[A-Z]+(?:_[A-Z]+)*`/g) || []).map(
            (name: string): string => {
              return name.slice(1, -1);
            },
          );
        });

        expect(constants.length).toBeGreaterThan(2);

        for (const constant of constants) {
          expect(scripts).toContain(`const ${constant} =`);
        }
      },
    );

    test("say how many of a request's alerts get an incident of their own", () => {
      const fifty: string = language === "fa" ? "۵۰" : "50";

      for (const page of [
        "integrations/grafana",
        "integrations/prometheus-alertmanager",
        "monitor/incoming-request-monitor",
      ]) {
        // The line on how large a body may be says its 50 MB twice, too.
        const lines: Array<string> = readPage(language, page)
          .split("\n")
          .filter((line: string): boolean => {
            return line.split(fifty).length === 3 && !line.includes("gzip");
          });

        expect(`${page} ${lines.length}`).toBe(`${page} 1`);
      }
    });

    test("say which event of a Huntress report a comment is", () => {
      const row: string | undefined = linesWith(
        readPage(language, "integrations/huntress"),
        "`comment-added`",
      ).find((line: string): boolean => {
        return line.startsWith("| **") && line.includes("`created`");
      });

      expect(row?.match(/`comment-added`/g)).toHaveLength(2);
      expect(row?.match(/`closed`/g)).toHaveLength(2);
    });

    test("give both severities of a site collection administrator's change", () => {
      const severities: Array<string | undefined> = linesWith(
        readPage(language, "integrations/microsoft-entra-id"),
        "User Access Management (`3005`) |",
      ).map((row: string): string | undefined => {
        return row.split("|")[3];
      });

      // A mailbox permission given, then the administrator added or removed.
      expect(severities).toEqual([
        " Low ",
        expect.stringMatching(/Low.*Informational/),
      ]);
    });

    test("say of each connection that changes something at the other product that it goes both ways", () => {
      const index: string = readPage(language, "integrations/index");
      const directionOf: (page: string) => string | undefined = (
        page: string,
      ): string | undefined => {
        return linesWith(index, `](/docs/integrations/${page}) |`)[0]?.split(
          "|",
        )[2];
      };
      const both: string | undefined = directionOf("jira");

      expect(both).toBeTruthy();

      for (const page of [
        "cloudflare",
        "crowdsec",
        "crowdstrike-falcon",
        "google-workspace",
        "microsoft-defender-xdr",
        "microsoft-entra-id",
        "neuvector",
        "okta",
      ]) {
        expect(`${page}${directionOf(page)}`).toBe(`${page}${both}`);
      }
    });

    test("say first that playbooks may suspend users, with a link to how", () => {
      const headings: Array<string> = readPage(
        language,
        "telemetry/security-cases",
      )
        .split("\n")
        .filter((line: string): boolean => {
          return line.match(/^#+ /) !== null;
        })
        .map((line: string): string => {
          return slugify(line.replace(/^#+ /, ""));
        });

      for (const page of ["google-workspace", "microsoft-entra-id", "okta"]) {
        const introduction: string = readPage(
          language,
          `integrations/${page}`,
        ).split("\n")[2]!;
        const anchor: string | undefined = introduction.match(
          /\]\(\/docs\/telemetry\/security-cases#([^)]+)\)/,
        )?.[1];

        expect(headings).toContain(anchor);
      }
    });

    test("quote what the server says of a request that got no answer", () => {
      const securityHub: string = readPage(
        language,
        "integrations/aws-security-hub",
      );

      expect(
        linesWith(securityHub, ":::details ").filter((line: string) => {
          return line.includes("`did not complete`");
        }),
      ).toHaveLength(1);
      expect(securityHub).toContain("\n- `did not complete`");
      expect(securityHub).not.toContain("timed out after");

      const sentinel: string = readPage(
        language,
        "integrations/microsoft-sentinel",
      );

      for (const step of ["token request", "incidents list"]) {
        expect(sentinel).toContain(
          `\n- \`Microsoft Sentinel ${step} did not complete: ...\``,
        );
        expect(sentinel).not.toContain(`Microsoft Sentinel ${step} failed:\``);
        expect(sentinel).not.toContain(`Microsoft Sentinel ${step} timed out`);
      }

      // Before the entry for what matches none of the others.
      const secOps: Array<string> = readPage(
        language,
        "integrations/google-secops",
      ).split("\n");
      const noAnswer: number = secOps.findIndex((line: string): boolean => {
        return line.startsWith(
          "- `Google SecOps detections search did not complete: Could not reach data source: ...`",
        );
      });

      expect(secOps[noAnswer - 1]).toContain(
        "- `timed out after 60 seconds with no response`",
      );
      expect(secOps[noAnswer]).toContain("`oauth2.googleapis.com`");
      expect(secOps[noAnswer + 1]).toContain("`Service account JSON`");
    });

    test("quote what the server says of signing in to AWS, and name its setting", () => {
      const lines: Array<string> = readPage(
        language,
        "integrations/aws-security-hub",
      ).split("\n");
      const first: number = lines.findIndex((line: string): boolean => {
        return line.includes(`\`${AWS_SIGN_IN_ERRORS[0]}\``);
      });
      const entry: Array<string> = lines.slice(
        first,
        lines.indexOf(":::", first),
      );

      // One entry has every answer, each with the column's name on its screen.
      expect(lines[first - 1]).toMatch(/^:::details /);
      expect(
        entry.flatMap((line: string): Array<string> => {
          return [...line.matchAll(/`((?:AWS|The|This) [^`]+)`/g)].map(
            (quote: RegExpMatchArray): string => {
              return quote[1]!;
            },
          );
        }),
      ).toEqual(AWS_SIGN_IN_ERRORS);

      expect(
        lines.filter((line: string): boolean => {
          return line.startsWith(`| **${AWS_ROLE_CHECK}** |`);
        }),
      ).toHaveLength(1);
      expect(lines).toContain(`${AWS_IDENTITY_SETTING.name}=true`);

      const [group, key]: Array<string> = AWS_IDENTITY_SETTING.helm.split(".");

      expect(lines[lines.indexOf(`${group}:`) + 1]).toBe(`  ${key}: true`);

      for (const host of [
        "sts.us-east-1.amazonaws.com",
        "sts.us-gov-west-1.amazonaws.com",
        "sts.cn-north-1.amazonaws.com.cn",
      ]) {
        expect(linesWith(lines.join("\n"), `\`${host}\``)).toHaveLength(1);
      }
    });

    test("quote what the server says of a cloud Falcon does not have, and when to ask again", () => {
      const falcon: string = readPage(
        language,
        "integrations/crowdstrike-falcon",
      );
      const defender: string = readPage(
        language,
        "integrations/microsoft-defender-xdr",
      );

      expect(falcon).toContain(
        "`Falcon cloud must be one of: us-1, us-2, eu-1, us-gov-1.`",
      );
      expect(linesWith(falcon, "(HTTP 429)")).toEqual([
        expect.stringContaining("`X-RateLimit-RetryAfter: ...`"),
      ]);
      expect(linesWith(defender, "`TooManyRequests`")).toEqual([
        expect.stringContaining("`it asked to retry after ... seconds`"),
      ]);
    });

    test.each(["crowdsec", "neuvector"])(
      "say that what %s sends is stored in the request, and what it is told when it is not",
      (page: string): void => {
        const text: string = readPage(language, `integrations/${page}`);
        const entry: Array<string> = linesWith(text, "`Retry-After`");

        expect(entry).toHaveLength(1);
        expect(entry[0]).toContain("`503`");
        expect(entry[0]).toContain("**Security event storage**");
        expect(text).not.toContain("DISABLE_QUEUE_WORKERS");
      },
    );
  },
);
