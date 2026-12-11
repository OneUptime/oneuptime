import DocsNav, { NavGroup, NavLink } from "../../../FeatureSet/Docs/Utils/Nav";
import { findDocsNavGroupForUrl } from "../../../FeatureSet/Docs/Utils/Render";
import { getSentences } from "../../../FeatureSet/Docs/Utils/Translations";
import {
  DOCS_LANGUAGES,
  DocsFence,
  DocsHeading,
  ScannedPage,
  TRANSLATED_LANGUAGES,
  anchorsOf,
  hasPage,
  parseDocsLink,
  readPage,
  scanMarkdown,
} from "./DocsContentSupport";
import {
  anchorProblems,
  cardLines,
  cardTargets,
  comparableFence,
  inlineCode,
  listItemCount,
  navTitle,
  strayMarkers,
} from "./DocsTranslationChecks";
import {
  getServerSetupBackupGuides,
  SERVER_SETUP_GUIDES,
  ServerInstallKind,
} from "Common/Types/ServerSetup/ServerSetupChecklist";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE KUBERNETES AND HELM PAGE, SERVED BY THE SERVER ITSELF (#9438).
 *
 * On a Kubernetes install, Server Setup's Backups item opened the Helm
 * chart's production checklist on GitHub's main branch: an air-gapped
 * server's admin could not open it, and it could describe a newer chart
 * than the one installed. It opens this page now, which every OneUptime
 * serves from its own docs, at the heading its link names - in English,
 * which /docs/<category>/<page> opens, and in every docs language, each
 * in the English page's shape.
 */

const PAGE: string = "installation/kubernetes";
const NAV_TITLE: string = "Kubernetes and Helm";
const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");

const ENGLISH: string = readPage("en", PAGE);
const ENGLISH_SCANNED: ScannedPage = scanMarkdown(ENGLISH);

const repoFile: (relativePath: string) => string = (
  relativePath: string,
): string => {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
};

const h2: (scanned: ScannedPage) => Array<DocsHeading> = (
  scanned: ScannedPage,
): Array<DocsHeading> => {
  return scanned.headings.filter((heading: DocsHeading) => {
    return heading.level === 2;
  });
};

// The text between one h2 and the next.
const sectionAt: (markdown: string, index: number) => string = (
  markdown: string,
  index: number,
): string => {
  return markdown.split(/\n## /)[index + 1]!.split(/\n## /)[0]!;
};

// The text between one h3 under a section and the next h3 or h2.
const subsectionAt: (markdown: string, headingLine: string) => string = (
  markdown: string,
  headingLine: string,
): string => {
  const after: string = markdown.split(`\n${headingLine}\n`)[1] || "";

  return after.split(/\n##+ /)[0]!;
};

const ENV_ASSIGNMENT: RegExp = /\b(ONEUPTIME_[A-Z0-9_]+)=([^\s\\]+)/g;
const ALLOWED_SCRIPTS: RegExp = /^\s*allowed="([^"]*)"\s*$/m;
const CONFIGURE_DOWNLOAD: RegExp = /^curl -fsSLO (\S+)$/m;

describe("the Kubernetes backup steps Server Setup opens", () => {
  it("are a page this server serves, at a heading the page has", () => {
    const guide: string = SERVER_SETUP_GUIDES.backupsOnKubernetes;

    expect(guide).toBe("/docs/installation/kubernetes#back-up-your-data");

    // The same guide, wherever the server picks it.
    expect(
      getServerSetupBackupGuides(ServerInstallKind.Kubernetes)[0]!.path,
    ).toBe(guide);

    const link: { page: string; anchor: string } | null = parseDocsLink(
      guide,
    ) as { page: string; anchor: string } | null;

    expect(link).toEqual({ page: PAGE, anchor: "back-up-your-data" });
    expect(hasPage("en", PAGE)).toBe(true);
    expect(anchorsOf("en", PAGE).has("back-up-your-data")).toBe(true);
  });

  it("are listed in the docs' nav, so the docs serve them, in the Installation group", () => {
    expect(findDocsNavGroupForUrl(`/docs/${PAGE}`)?.title).toBe("Installation");

    const links: Array<NavLink> = DocsNav.flatMap((group: NavGroup) => {
      return group.links;
    });
    const link: NavLink | undefined = links.find((candidate: NavLink) => {
      return candidate.title === NAV_TITLE;
    });

    // The nav's Kubernetes and Helm opens this server's page, not Artifact Hub's.
    expect(link?.url).toBe(`/docs/${PAGE}`);
  });

  it("never send a reader off the server for the steps themselves", () => {
    expect(ENGLISH).not.toContain("github.com/OneUptime/oneuptime/blob/main");

    // Artifact Hub is named once, for the chart's every value - never a step.
    expect(ENGLISH.match(/artifacthub\.io/g)).toHaveLength(1);
  });

  it("say how to back up on Kubernetes, never with npm run backup", () => {
    const section: string = sectionAt(ENGLISH, 1);

    expect(h2(ENGLISH_SCANNED)[1]!.slug).toBe("back-up-your-data");
    expect(section).toContain("PostgreSQL");
    expect(section).toContain("ClickHouse");
    expect(section).toContain("/docs/installation/backups");
    expect(section).toContain("CloudNativePG");
    expect(section).toContain("**This server is backed up**");
    expect(section).not.toContain("npm run backup");
  });
});

/*
 * How to check the install, and what to read when something does not work
 * (#12817, #12811): diagnose.sh, downloaded from the server itself as every
 * OneUptime serves the one of its own release, and the errors each pod
 * logged, with the script or with kubectl alone.
 */
describe("the Kubernetes check and troubleshooting", () => {
  it("download diagnose.sh from the server itself, or from OneUptime Cloud while it does not answer", () => {
    expect(ENGLISH).toContain("\n### Check your installation\n");
    expect(ENGLISH).toContain(
      "\ncurl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh\nbash diagnose.sh\n",
    );
    expect(ENGLISH).toContain("`https://oneuptime.com/install/diagnose`");
  });

  it("have a troubleshooting section that names diagnose.sh and the logs command", () => {
    const index: number = h2(ENGLISH_SCANNED).findIndex(
      (heading: DocsHeading) => {
        return heading.slug === "troubleshooting";
      },
    );
    const section: string = sectionAt(ENGLISH, index);

    expect(index).toBeGreaterThan(1);
    expect(section).toContain("](#check-your-installation)");
    expect(section).toContain("\nbash diagnose.sh --logs\n");
    expect(section).toContain(
      "\nkubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors",
    );
  });
});

/*
 * configure.sh on the Kubernetes and Helm page (#13087): HelmChart/Public/configure.sh
 * reads the cluster with kubectl get, asks the install questions and writes a
 * commented values.yaml checked against the chart with helm template. The
 * product docs' Kubernetes page names it under "Install the chart", with its
 * published URL, read-only behavior, outputs and non-interactive variables
 * held to configure.sh, the chart's own docs and release.yml.
 */
describe("configure.sh on the Kubernetes and Helm page", () => {
  const configureScript: string = repoFile("HelmChart/Public/configure.sh");
  const chartInstallDocs: string = repoFile(
    "HelmChart/Public/oneuptime/docs/installation.md",
  );
  const chartReadme: string = repoFile("HelmChart/Public/oneuptime/README.md");
  const releaseWorkflow: string = repoFile(".github/workflows/release.yml");
  const installSection: string = sectionAt(ENGLISH, 0);
  const configureSection: string = subsectionAt(
    ENGLISH,
    "### Or have configure.sh write it",
  );
  const configureFences: Array<DocsFence> =
    scanMarkdown(configureSection).fences;

  it("sits under Install the chart before Create the admin account, and is linked from Install the chart", () => {
    expect(h2(ENGLISH_SCANNED)[0]!.slug).toBe("install-the-chart");
    expect(installSection).toContain(
      "[Or have configure.sh write it](#or-have-configuresh-write-it)",
    );
    expect(anchorsOf("en", PAGE).has("or-have-configuresh-write-it")).toBe(
      true,
    );

    const configureIndex: number = installSection.indexOf(
      "\n### Or have configure.sh write it\n",
    );
    const adminIndex: number = installSection.indexOf(
      "\n### Create the admin account\n",
    );

    expect(configureIndex).toBeGreaterThan(-1);
    expect(adminIndex).toBeGreaterThan(configureIndex);
  });

  it("gives the published configure.sh URL and two commands matching the chart docs and release.yml", () => {
    const allowedMatch: RegExpExecArray | null =
      ALLOWED_SCRIPTS.exec(releaseWorkflow);
    const allowed: Array<string> = allowedMatch
      ? allowedMatch[1]!.split(/\s+/).filter(Boolean)
      : [];

    expect(allowed).toContain("configure.sh");
    expect(configureFences).toHaveLength(2);
    expect(configureFences[0]!.lang).toBe("bash");

    const downloadCommands: string =
      "curl -fsSLO https://helm-chart.oneuptime.com/configure.sh\nbash configure.sh";

    expect(configureFences[0]!.code).toBe(downloadCommands);
    expect(chartInstallDocs).toContain(downloadCommands);
    for (const line of downloadCommands.split("\n")) {
      expect(chartReadme).toContain(line);
    }

    const urlMatch: RegExpExecArray | null = CONFIGURE_DOWNLOAD.exec(
      configureFences[0]!.code,
    );

    expect(urlMatch).not.toBeNull();

    const parsed: URL = new URL(urlMatch![1]!);

    expect(parsed.origin).toBe("https://helm-chart.oneuptime.com");
    expect(parsed.pathname).toBe("/configure.sh");
    expect(configureScript).toContain(parsed.toString());
  });

  it("accurately describes what configure.sh reads without modifying the cluster", () => {
    expect(configureSection).toContain("`kubectl get`");
    expect(configureSection).toContain("changes nothing there");
    expect(configureSection).toContain("`scale: auto`");
    expect(configureSection).toContain("`LoadBalancer`");
    expect(configureSection).toContain("MetalLB");
    expect(configureSection).toContain("Cilium");
    expect(configureSection).toContain("ClusterIssuers");
    expect(configureSection).toContain("StorageClasses");
    expect(configureSection).toContain("Pod Security");
    expect(configureSection).toContain("OpenShift");
    expect(configureSection).toContain("GKE Autopilot");
    expect(configureSection).toContain("KEDA");
    expect(configureSection).toContain("CloudNativePG");

    // Every cluster check listed in the docs exists in configure.sh.
    for (const marker of [
      "kc get",
      "read_nodes()",
      "auto_choice()",
      "read_load_balancers()",
      "ipaddresspools.metallb.io",
      "ciliumloadbalancerippools.cilium.io",
      "ingressclasses",
      "gateways.gateway.networking.k8s.io",
      "clusterissuers.cert-manager.io",
      "read_storage_classes()",
      "pod-security\\.kubernetes\\.io/enforce",
      "security.openshift.io",
      "AUTOPILOT=",
      "scaledobjects.keda.sh",
      "clusters.postgresql.cnpg.io",
      "check_dns()",
    ]) {
      expect(configureScript).toContain(marker);
    }
  });

  it("matches every output, flag, requirement and ONEUPTIME_* variable in configure.sh", () => {
    expect(configureSection).toContain("`exposure`");
    expect(configureSection).toContain("`tls`");
    expect(configureSection).toContain("`helm template`");
    expect(configureSection).toContain("`helm upgrade --install`");
    expect(configureSection).toContain("`oneuptime-secrets.sh`");
    expect(configureSection).toContain("`kubectl create secret`");
    expect(configureSection).toContain("`ONEUPTIME_HOST`");
    expect(configureSection).toContain("`bash configure.sh --help`");
    expect(configureSection).toContain("`kubectl`");
    expect(configureSection).toContain("`helm`");
    expect(configureSection).toContain("bash 3.2");
    expect(configureSection).toContain("`/bin/bash`");

    for (const marker of [
      "exposure: %s",
      "tls: %s",
      "helm upgrade --install",
      "oneuptime-secrets.sh",
      "create secret generic",
      "-h | --help)",
      "$HELM_COMMAND template",
      "Bash 3.2 or later",
      "the values follow your answers alone.",
    ]) {
      expect(configureScript).toContain(marker);
    }

    // Every ONEUPTIME_* variable and choice in the non-interactive example is read by configure.sh.
    expect(configureFences[1]!.lang).toBe("bash");
    const assignments: Array<RegExpMatchArray> = Array.from(
      configureFences[1]!.code.matchAll(ENV_ASSIGNMENT),
    );

    expect(assignments.length).toBeGreaterThanOrEqual(4);
    for (const match of assignments) {
      const name: string = match[1]!;

      expect(configureScript).toContain(name);
    }
    expect(configureScript).toContain("ingress | ingress-controller)");
    expect(configureScript).toContain("external | ingress | proxy | gateway)");
    expect(configureScript).toContain(
      "small | medium | large | petabyte | auto)",
    );
  });
});

describe.each(TRANSLATED_LANGUAGES)("the page in %s", (language: string) => {
  const markdown: string = readPage(language, PAGE);
  const scanned: ScannedPage = scanMarkdown(markdown);
  const englishLines: Array<string> = ENGLISH.split("\n");
  const translatedLines: Array<string> = markdown.split("\n");
  const configureStartLine: number = englishLines.indexOf(
    "### Or have configure.sh write it",
  );
  const adminStartLine: number = englishLines.indexOf(
    "### Create the admin account",
  );

  it("is there, titled as its nav link is", () => {
    expect(hasPage(language, PAGE)).toBe(true);
    expect(markdown.split("\n")[0]).toBe(`# ${navTitle(language, NAV_TITLE)}`);
  });

  it("has the English page's sections, cards, lists and code", () => {
    expect(h2(scanned)).toHaveLength(h2(ENGLISH_SCANNED).length);
    expect(listItemCount(markdown)).toBe(listItemCount(ENGLISH));
    expect(
      scanned.fences.map((fence: DocsFence) => {
        return comparableFence(fence);
      }),
    ).toEqual(
      ENGLISH_SCANNED.fences.map((fence: DocsFence) => {
        return comparableFence(fence);
      }),
    );
    expect(inlineCode(markdown).sort()).toEqual(inlineCode(ENGLISH).sort());

    // Cards open the same pages, and the same sections of this one.
    expect(cardTargets(cardLines(markdown))).toEqual(
      cardTargets(cardLines(ENGLISH)),
    );
  });

  it("stays line-for-line aligned with the English page, with the configure.sh section translated", async () => {
    expect(translatedLines).toHaveLength(englishLines.length);
    expect(
      scanned.headings.map((heading: DocsHeading) => {
        return { level: heading.level, line: heading.line };
      }),
    ).toEqual(
      ENGLISH_SCANNED.headings.map((heading: DocsHeading) => {
        return { level: heading.level, line: heading.line };
      }),
    );
    expect(
      scanned.fences.map((fence: DocsFence) => {
        return { lang: fence.lang, line: fence.line };
      }),
    ).toEqual(
      ENGLISH_SCANNED.fences.map((fence: DocsFence) => {
        return { lang: fence.lang, line: fence.line };
      }),
    );

    const englishConfigureSlice: string = englishLines
      .slice(configureStartLine, adminStartLine)
      .join("\n");
    const translatedConfigureSlice: string = translatedLines
      .slice(configureStartLine, adminStartLine)
      .join("\n");
    const englishSentences: Set<string> = new Set(
      getSentences(englishConfigureSlice),
    );
    const translatedSentences: Array<string> = getSentences(
      translatedConfigureSlice,
    );

    expect(translatedConfigureSlice).not.toContain("TODO(i18n)");
    expect(translatedSentences.length).toBeGreaterThan(0);
    expect(
      translatedSentences.filter((sentence: string): boolean => {
        return englishSentences.has(sentence);
      }),
    ).toEqual([]);
    expect(await strayMarkers(markdown, language)).toEqual([]);
  });

  it("keeps the backup steps in the English page's second section", () => {
    const section: string = sectionAt(markdown, 1);

    expect(section).toContain("CloudNativePG");
    expect(section).toContain("](/docs/installation/backups)");
    expect(section).toContain('schedule: "0 0 3 * * *"');
  });

  it("links only to headings and pages that are there", () => {
    expect(anchorProblems(language, PAGE)).toEqual([]);
  });
});

describe("the docs languages", () => {
  it("are every language the docs speak, English first", () => {
    expect(DOCS_LANGUAGES[0]).toBe("en");
    expect(TRANSLATED_LANGUAGES).toHaveLength(DOCS_LANGUAGES.length - 1);
  });
});
