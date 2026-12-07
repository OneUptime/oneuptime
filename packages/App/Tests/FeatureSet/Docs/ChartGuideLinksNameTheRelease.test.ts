import { RELEASE_GIT_REF_PLACEHOLDER } from "../../../FeatureSet/Docs/Utils/Placeholders";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The docs' links to the Helm chart's own guides open those of the release
 * the OneUptime serving them runs (#13234).
 *
 * Each OneUptime serves the docs of its own release, but their links to the
 * chart's installation and configuration guides, its sizing, databases and
 * disaster recovery guides, opened GitHub's main branch: values, defaults
 * and steps an older chart may not have, and a section renamed on main -
 * the Self-Hosting Guide's "Use your own certificate", new in #12994 -
 * broke the link for every release already out. They now name
 * {{RELEASE_GIT_REF}}, which the docs fill in with the release's tag on
 * GitHub (main for a development build, Placeholders.getReleaseGitRef).
 *
 * This fails when a page, in any language, links to a branch's copy of the
 * chart, or to a file of the chart this release does not have.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

// A link to the chart in the repository on GitHub, and the ref it names.
const CHART_ON_GITHUB: RegExp =
  /github\.com\/OneUptime\/oneuptime\/(?:blob|tree)\/([^/\s)]+)\/(HelmChart\/[^\s)#]*)/gi;

function markdownFilesIn(dir: string): Array<string> {
  const found: Array<string> = [];

  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full: string = path.join(dir, entry.name);

    if (entry.isDirectory()) {
      found.push(...markdownFilesIn(full));
    } else if (full.endsWith(".md")) {
      found.push(full);
    }
  }

  return found;
}

interface ChartLink {
  page: string;
  ref: string;
  target: string;
}

const LINKS: Array<ChartLink> = markdownFilesIn(CONTENT_DIR).flatMap(
  (file: string): Array<ChartLink> => {
    const page: string = path.relative(CONTENT_DIR, file);

    return [...fs.readFileSync(file, "utf8").matchAll(CHART_ON_GITHUB)].map(
      (match: RegExpMatchArray): ChartLink => {
        return { page, ref: match[1]!, target: match[2]! };
      },
    );
  },
);

describe("the docs' links to the Helm chart's guides name the release OneUptime runs (#13234)", () => {
  it("the docs link to the chart's guides, in every language", () => {
    // 25 links on 13 English pages when this was written, in each of 17 languages.
    expect(LINKS.length).toBeGreaterThan(300);
  });

  it("no page links to a branch's copy of the chart", () => {
    expect(
      LINKS.filter((link: ChartLink): boolean => {
        return link.ref !== RELEASE_GIT_REF_PLACEHOLDER;
      }),
    ).toEqual([]);
  });

  it("each link opens a file of the chart this release has", () => {
    expect(
      LINKS.filter((link: ChartLink): boolean => {
        return !fs.existsSync(path.join(REPO_ROOT, link.target));
      }),
    ).toEqual([]);
  });

  it("the Self-Hosting Guide's Kubernetes tab links the chart's installation guide and Use your own certificate of the release, in every language", () => {
    const base: string = `https://github.com/OneUptime/oneuptime/blob/${RELEASE_GIT_REF_PLACEHOLDER}/HelmChart/Public/oneuptime/docs`;
    const languages: Array<string> = fs
      .readdirSync(CONTENT_DIR)
      .filter((language: string): boolean => {
        return fs.existsSync(
          path.join(
            CONTENT_DIR,
            language,
            "installation/self-hosting-guide.md",
          ),
        );
      });

    expect(languages.length).toBeGreaterThan(1);

    for (const language of languages) {
      const guide: string = fs.readFileSync(
        path.join(CONTENT_DIR, language, "installation/self-hosting-guide.md"),
        "utf8",
      );

      expect({
        language,
        installation: guide.includes(`(${base}/installation.md)`),
        certificate: guide.includes(
          `(${base}/configuration.md#use-your-own-certificate)`,
        ),
      }).toEqual({ language, installation: true, certificate: true });
    }
  });
});
