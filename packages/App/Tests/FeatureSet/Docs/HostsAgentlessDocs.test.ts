import DocsNav, {
  LocalizedNavGroup,
  LocalizedNavLink,
  NavGroup,
  NavLink,
} from "../../../FeatureSet/Docs/Utils/Nav";
import {
  SUPPORTED_DOCS_LANGUAGE_CODES,
  getLocalizedNav,
  localizeDocsUrl,
} from "../../../FeatureSet/Docs/Utils/I18n";
import {
  DOCS_CORPUS,
  DocsCorpus,
  DocsReader,
  DocsRuleFailure,
  DocsRuleId,
  ruleById,
} from "./DocsContentRules";
import { readPage } from "./DocsContentSupport";
import HostCollectionErrorCode from "Common/Types/HostCollection/HostCollectionErrorCode";
import {
  HOST_CONNECTION_TEST_PICKUP_TIMEOUT_IN_SECONDS,
  HOST_CONNECTION_TEST_RUN_TIMEOUT_IN_SECONDS,
  MAX_ACTIVE_HOST_CONNECTION_TESTS_PER_PROJECT,
} from "Common/Types/HostCollection/HostConnectionTestStatus";
import {
  HOST_COLLECTION_MAX_PAYLOAD_BYTES,
  HOST_PROBE_COLLECTION_CONCURRENCY,
  HOST_PROBE_WORK_POLL_INTERVAL_IN_SECONDS,
} from "Common/Types/HostCollection/HostProbeCollection";
import { MAX_BULK_IMPORT_HOSTS } from "Common/Utils/HostCollection/HostBulkCsvParser";
import {
  DEFAULT_HOST_COLLECTION_INTERVAL_IN_MINUTES,
  DEFAULT_MAX_COLLECTED_PROCESSES,
  MAX_COLLECTED_PROCESSES,
  MAX_HOST_COLLECTION_INTERVAL_IN_MINUTES,
} from "Common/Utils/HostCollection/HostCollectionSettings";
import { describe, expect, it } from "@jest/globals";

/*
 * telemetry/hosts-agentless.md across all 17 docs languages, pinned to the
 * real Agentless Host Monitoring constants, error codes, navigation entry,
 * cross-links, and every DocsContentRules check (shape, translation, links,
 * components, rendering, anchors).
 */

const PAGE: string = "telemetry/hosts-agentless";
const PAGE_URL: string = `/docs/${PAGE}`;
const LANGUAGES: Array<string> = [...SUPPORTED_DOCS_LANGUAGE_CODES];
const TRANSLATED_LANGUAGES: Array<string> = LANGUAGES.filter(
  (lang: string): boolean => {
    return lang !== "en";
  },
);

const SINGLE_PAGE_CORPUS: DocsCorpus = {
  ...DOCS_CORPUS,
  listPages: (): Array<string> => {
    return [PAGE];
  },
};

const SINGLE_PAGE_READER: DocsReader = new DocsReader(SINGLE_PAGE_CORPUS);

describe("telemetry/hosts-agentless docs (#13577)", () => {
  it("is listed in Infrastructure Agents right after Hosts across all 17 locales", () => {
    const group: NavGroup | undefined = DocsNav.find(
      (candidate: NavGroup): boolean => {
        return candidate.links.some((link: NavLink): boolean => {
          return link.url === PAGE_URL;
        });
      },
    );

    expect(group?.title).toBe("Infrastructure Agents");

    const urls: Array<string> = (group?.links || []).map(
      (link: NavLink): string => {
        return link.url;
      },
    );
    const hostsIdx: number = urls.indexOf("/docs/telemetry/hosts");
    const agentlessIdx: number = urls.indexOf(PAGE_URL);
    expect(hostsIdx).toBeGreaterThanOrEqual(0);
    expect(agentlessIdx).toBe(hostsIdx + 1);

    for (const lang of LANGUAGES) {
      const localizedNav: Array<LocalizedNavGroup> = getLocalizedNav(lang);
      const found: LocalizedNavLink | undefined = localizedNav
        .flatMap((g: LocalizedNavGroup): Array<LocalizedNavLink> => {
          return g.links;
        })
        .find((link: LocalizedNavLink): boolean => {
          // localizeDocsUrl prefixes every language, the default one included.
          return link.url === localizeDocsUrl(PAGE_URL, lang);
        });

      expect(found).toBeDefined();
      const firstLine: string = readPage(lang, PAGE).split("\n")[0] || "";
      expect(firstLine).toBe(`# ${found!.title}`);
    }
  });

  it("matches all agentless host limits, protocols, and error codes in English", () => {
    const page: string = readPage("en", PAGE);
    const maxPayloadMiB: number = HOST_COLLECTION_MAX_PAYLOAD_BYTES / 1048576;

    // Protocols & least-privilege setup
    expect(page).toContain("Linux (SSH)");
    expect(page).toContain("Windows (WinRM)");
    expect(page).toContain("SNMP");
    expect(page).toContain("Bare-Metal BMC (Redfish)");

    // Real product constants
    expect(page).toContain(
      `${HOST_PROBE_WORK_POLL_INTERVAL_IN_SECONDS} seconds`,
    );
    expect(page).toContain(
      `${DEFAULT_HOST_COLLECTION_INTERVAL_IN_MINUTES} minute`,
    );
    expect(page).toContain(`to ${MAX_HOST_COLLECTION_INTERVAL_IN_MINUTES}`);
    expect(page).toContain(`| ${HOST_PROBE_COLLECTION_CONCURRENCY} |`);
    expect(page).toContain(`${maxPayloadMiB} MiB`);
    expect(page).toContain(
      `${HOST_CONNECTION_TEST_PICKUP_TIMEOUT_IN_SECONDS} seconds`,
    );
    expect(page).toContain(
      `${HOST_CONNECTION_TEST_RUN_TIMEOUT_IN_SECONDS} seconds`,
    );
    expect(page).toContain(
      `Up to ${MAX_ACTIVE_HOST_CONNECTION_TESTS_PER_PROJECT} active tests`,
    );
    expect(page).toContain(`| ${DEFAULT_MAX_COLLECTED_PROCESSES} |`);
    expect(page).toContain(`up to ${MAX_COLLECTED_PROCESSES}`);
    expect(page).toContain(`${MAX_BULK_IMPORT_HOSTS} hosts`);

    // Key error codes referenced in security & troubleshooting
    for (const code of [
      HostCollectionErrorCode.HostKeyUntrusted,
      HostCollectionErrorCode.HostKeyChanged,
      HostCollectionErrorCode.CertificateUntrusted,
      HostCollectionErrorCode.CertificateChanged,
      HostCollectionErrorCode.AuthenticationFailed,
    ]) {
      expect(page).toContain(`\`${code}\``);
    }
  });

  it("is cross-linked from hosts, host-otel-collector, and host-monitor in all 17 languages", () => {
    const linkedFrom: Array<string> = [
      "telemetry/hosts",
      "telemetry/host-otel-collector",
      "monitor/host-monitor",
    ];

    for (const sourcePage of linkedFrom) {
      for (const lang of LANGUAGES) {
        const content: string = readPage(lang, sourcePage);
        expect({
          lang,
          sourcePage,
          hasLink: content.includes(`](${PAGE_URL})`),
        }).toEqual({
          lang,
          sourcePage,
          hasLink: true,
        });
      }
    }
  });

  it("passes all DocsContentRules checks across all 17 languages", async () => {
    const everyLangRules: Array<DocsRuleId> = [
      "title",
      "components",
      "codeClosed",
      "pageLinks",
      "inPageAnchors",
      "noRelativeLinks",
      "rendered",
      "emphasisClosed",
      "placeholderLinks",
      "uniqueHeadings",
    ];

    for (const ruleId of everyLangRules) {
      for (const lang of LANGUAGES) {
        const failures: Array<DocsRuleFailure> = await ruleById(ruleId).check(
          SINGLE_PAGE_READER,
          lang,
        );
        const ownFailures: Array<DocsRuleFailure> = failures.filter(
          (f: DocsRuleFailure): boolean => {
            return f.page === PAGE;
          },
        );
        expect({ ruleId, lang, ownFailures }).toEqual({
          ruleId,
          lang,
          ownFailures: [],
        });
      }
    }

    for (const ruleId of [
      "codeLanguage",
      "headingLevels",
    ] as Array<DocsRuleId>) {
      const failures: Array<DocsRuleFailure> = await ruleById(ruleId).check(
        SINGLE_PAGE_READER,
        "en",
      );
      expect({ ruleId, failures }).toEqual({ ruleId, failures: [] });
    }

    for (const ruleId of ["translated", "sameShape"] as Array<DocsRuleId>) {
      for (const lang of TRANSLATED_LANGUAGES) {
        const failures: Array<DocsRuleFailure> = await ruleById(ruleId).check(
          SINGLE_PAGE_READER,
          lang,
        );
        const ownFailures: Array<DocsRuleFailure> = failures.filter(
          (f: DocsRuleFailure): boolean => {
            return f.page === PAGE;
          },
        );
        expect({ ruleId, lang, ownFailures }).toEqual({
          ruleId,
          lang,
          ownFailures: [],
        });
      }
    }
  });
});
