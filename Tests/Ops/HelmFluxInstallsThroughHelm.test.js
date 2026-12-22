"use strict";

/**
 * Flux installs the oneuptime chart through Helm, never with `helm template`
 * (#13048).
 *
 * Flux's helm-controller runs Helm's own install and upgrade: `lookup` reads
 * the cluster, `.Release.Revision` counts up, Helm's hooks run, and the keys
 * the chart generated are read back and kept, as with `helm upgrade`. Argo
 * CD renders the chart with `helm template`, where none of that holds, which
 * is what `gitops: argocd` exists for. The chart said both of Flux: most of
 * it put Flux with `helm upgrade`, and a few comments, docs and one refusal
 * put it with `helm template` ("Argo CD, Flux", "Flux's templating"). A Flux
 * user following those pinned keys and set operator values by hand against
 * a churn that does not happen to them.
 *
 * This reads the chart's values, schema, templates, docs and tests, the
 * Helm guides in HelmChart/Docs and the English docs, sentence by sentence:
 * a sentence that names both Flux and `helm template` says that Flux
 * installs through Helm.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

// Where the chart and its guides describe how it is installed.
const SCANNED = [
  "HelmChart/Public/oneuptime/values.yaml",
  "HelmChart/Public/oneuptime/values.schema.json",
  "HelmChart/Public/oneuptime/README.md",
  "HelmChart/Public/oneuptime/templates",
  "HelmChart/Public/oneuptime/docs",
  "HelmChart/Public/oneuptime/tests",
  "HelmChart/Docs",
  "packages/App/FeatureSet/Docs/Content/en",
];

const TEXT_FILE = /\.(?:md|ya?ml|tpl|txt|json)$/;

// What a sentence that puts Flux beside `helm template` says of Flux.
const INSTALLS_THROUGH_HELM = /\bFlux\b[^.;]*\bthrough Helm\b/;

function filesUnder(relativePath) {
  const absolute = path.join(REPO_ROOT, relativePath);
  if (fs.statSync(absolute).isFile()) {
    return [relativePath];
  }
  return fs
    .readdirSync(absolute, { withFileTypes: true })
    .flatMap((entry) => {
      const child = `${relativePath}/${entry.name}`;
      if (entry.isDirectory()) {
        return filesUnder(child);
      }
      return TEXT_FILE.test(entry.name) ? [child] : [];
    })
    .sort();
}

/*
 * The prose of a file, as sections of paragraphs: comment markers dropped,
 * the lines of a paragraph joined, a blank line ending a paragraph, and a
 * Markdown heading starting a section.
 */
function sectionsOf(file, text) {
  const markdown = file.endsWith(".md");
  const sections = [{ heading: "", paragraphs: [[]] }];

  for (const raw of text.split("\n")) {
    const line = raw
      .replace(/^\s*(?:#+|\/\/+|\*|\{\{-?\s*\/\*|-\s)?\s*/, "")
      .replace(/\*\/\s*-?\}\}\s*$/, "")
      .trim();

    if (markdown && /^#{1,6} /.test(raw)) {
      sections.push({ heading: line, paragraphs: [[]] });
      continue;
    }

    const paragraphs = sections[sections.length - 1].paragraphs;
    if (line === "") {
      paragraphs.push([]);
      continue;
    }
    paragraphs[paragraphs.length - 1].push(line);
  }

  return sections.map((section) => {
    return {
      heading: section.heading,
      paragraphs: section.paragraphs
        .map((lines) => {
          return lines.join(" ");
        })
        .filter(Boolean),
    };
  });
}

function sentencesOf(paragraph) {
  return paragraph.split(/(?<=[.;!?])\s+/).filter(Boolean);
}

// Names Flux and `helm template`, and not that Flux installs through Helm.
function putsFluxBesideHelmTemplate(text) {
  return (
    /\bFlux\b/.test(text) &&
    /helm template/i.test(text) &&
    !INSTALLS_THROUGH_HELM.test(text)
  );
}

/*
 * What puts Flux beside `helm template` without saying it installs through
 * Helm: a sentence, and in Markdown also a paragraph, or a section whose
 * heading names Flux.
 */
function fluxBesideHelmTemplate(file, text) {
  const markdown = file.endsWith(".md");
  const found = [];

  for (const { heading, paragraphs } of sectionsOf(file, text)) {
    if (
      /\bFlux\b/.test(heading) &&
      putsFluxBesideHelmTemplate([heading, ...paragraphs].join(" "))
    ) {
      found.push(`the section "${heading}"`);
      continue;
    }
    for (const paragraph of paragraphs) {
      const sentences = sentencesOf(paragraph).filter((sentence) => {
        return (
          /\bFlux's templating\b/.test(sentence) ||
          putsFluxBesideHelmTemplate(sentence)
        );
      });
      if (sentences.length > 0) {
        found.push(...sentences);
      } else if (markdown && putsFluxBesideHelmTemplate(paragraph)) {
        found.push(paragraph);
      }
    }
  }

  return found;
}

describe("Flux, beside helm template", () => {
  test("is found the way the chart writes it", () => {
    const wrong = [
      [
        "values.yaml",
        "    # does not recognise. `helm template` (Argo CD, Flux) always takes the chart's\n    # install-mode randAlphaNum branch.",
      ],
      [
        "values.yaml",
        "  # GitOps-safe Job naming (for Argo CD / Flux, where `.Release.Revision` is\n  # always 1 under `helm template`).",
      ],
      [
        "x.tpl",
        "  cluster. Under `helm template` (Argo CD, Flux's templating, a pipe into\n  kubectl) lookup cannot reach the cluster.",
      ],
      [
        "x.md",
        "### GitOps (Argo CD, Flux)\n\nThe steps are values, so `helm template` renders them the same: Argo CD runs it.",
      ],
      [
        "x.md",
        "**Under `helm template`** (Argo CD, Flux), the chart cannot look at the cluster",
      ],
      [
        "x.md",
        "With Argo CD or Flux, turn off automated sync first.\nUnder `helm template` the chart cannot look at the cluster.",
      ],
    ];
    for (const [file, text] of wrong) {
      expect({
        text,
        found: fluxBesideHelmTemplate(file, text).length,
      }).toEqual({ text, found: 1 });
    }

    const right = [
      [
        "NOTES.txt",
        "helm install and helm upgrade keep them, and so does Flux, which installs through Helm. `helm template`, which Argo CD renders the chart with, cannot read them back.",
      ],
      [
        "values.yaml",
        '# empty for helm install / helm upgrade, and for Flux, which installs through\n# Helm itself and keeps the keys as helm upgrade does. See "Argo CD and helm\n# template" in docs/configuration.md.',
      ],
      [
        "x.md",
        "`helm template` (Argo CD, a pipe into kubectl) cannot; Flux installs through Helm, which can.",
      ],
      [
        "x.md",
        "### Argo CD\n\nThe steps are values, so `helm template` renders them the same.\n\nFlux installs the chart through Helm, so the steps run as they do with `helm upgrade`.",
      ],
    ];
    for (const [file, text] of right) {
      expect({ text, found: fluxBesideHelmTemplate(file, text) }).toEqual({
        text,
        found: [],
      });
    }
  });

  test("is never said to render the chart with helm template: Flux installs through Helm", () => {
    const found = [];

    for (const scanned of SCANNED) {
      for (const file of filesUnder(scanned)) {
        const text = fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
        for (const sentence of fluxBesideHelmTemplate(file, text)) {
          found.push(`${file}: ${sentence}`);
        }
      }
    }

    expect(found).toEqual([]);
  });
});
