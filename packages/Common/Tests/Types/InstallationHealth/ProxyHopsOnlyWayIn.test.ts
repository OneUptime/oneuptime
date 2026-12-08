import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  ONEUPTIME_HEALTH_GUIDES,
  VISITOR_ADDRESSES_GUIDE_ON_DOCKER_COMPOSE,
} from "../../../Types/InstallationHealth/InstallationHealthGuides";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * TRUSTED_PROXY_HOPS IS NEVER NAMED WITHOUT THE STEP THAT MAKES IT SAFE
 * (#12792).
 *
 * TRUSTED_PROXY_HOPS (trustedProxyHops in the Helm chart) has OneUptime take
 * each visitor's address from what the proxies in front of it write. That
 * is the visitor's own address only while those proxies are the only way
 * in: a visitor who reaches OneUptime around them writes it themselves, and
 * chooses the address the sign-in limits and the IP allowlists see.
 *
 * So wherever the Admin Dashboard tells an admin to set it - a finding's
 * fix, a card, the capacity page - it says first to make the proxy the only
 * way in. This reads every text that could name it: the catalogue's words
 * for each install, every string in the Health, capacity and server setup
 * types and in the Admin Dashboard's code, and the Admin Dashboard's English
 * words. It fails on one that names the setting without "the only way in"
 * (or "the one way in") before it. A setting drawn into a sentence, as a
 * slot of TranslatedSentence, is read in the sentence it fills.
 */

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>/packages
const PACKAGES: string = path.resolve(__dirname, "../../../..");

// Where the words the Admin Dashboard shows are written.
const SCANNED_FOLDERS: Array<string> = [
  "Common/Types/InstallationHealth",
  "Common/Types/InstanceCapacity",
  "Common/Types/ServerSetup",
  "App/FeatureSet/AdminDashboard/src",
];

const ADMIN_DASHBOARD_ENGLISH: string = path.join(
  PACKAGES,
  "App/FeatureSet/AdminDashboard/src/Locales/en.json",
);

const SETTING: RegExp = /TRUSTED_PROXY_HOPS|trustedProxyHops/;
const ONLY_WAY_IN: RegExp = /\b(?:only|one) way in\b/i;

// A source file to read, and a text with a space in it: a sentence.
const SOURCE_FILE: RegExp = /\.tsx?$/;
const SPACE: RegExp = /\s/;

/*
 * Whether a text that names the setting says, before it, to make the proxy
 * the only way in. A text that does not name it has nothing to say.
 */
const saysOnlyWayInFirst: (text: string) => boolean = (
  text: string,
): boolean => {
  const named: number = text.search(SETTING);
  const onlyWayIn: number = text.search(ONLY_WAY_IN);

  return named === -1 || (onlyWayIn !== -1 && onlyWayIn < named);
};

interface NamingText {
  // Where it is written: a file and line, or a catalogue entry.
  where: string;
  text: string;
}

const filesIn: (folder: string) => Array<string> = (
  folder: string,
): Array<string> => {
  return fs
    .readdirSync(folder, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const full: string = path.join(folder, entry.name);

      if (entry.isDirectory()) {
        return filesIn(full);
      }

      return SOURCE_FILE.test(entry.name) && !entry.name.endsWith(".d.ts")
        ? [full]
        : [];
    });
};

// The text of a string the code writes, its substitutions as {{…}}.
const textOf: (node: ts.Node) => string | null = (
  node: ts.Node,
): string | null => {
  if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
    return node.text;
  }

  if (ts.isTemplateExpression(node)) {
    return [
      node.head.text,
      ...node.templateSpans.map((span: ts.TemplateSpan): string => {
        return `{{…}}${span.literal.text}`;
      }),
    ].join("");
  }

  if (ts.isJsxText(node)) {
    return node.text;
  }

  return null;
};

// A file's top-level `const NAME = { ... }` or `const NAME = "..."`.
const declarationOf: (
  file: ts.SourceFile,
  name: string,
) => ts.Expression | null = (
  file: ts.SourceFile,
  name: string,
): ts.Expression | null => {
  for (const statement of file.statements) {
    if (!ts.isVariableStatement(statement)) {
      continue;
    }

    for (const declaration of statement.declarationList.declarations) {
      if (
        ts.isIdentifier(declaration.name) &&
        declaration.name.text === name &&
        declaration.initializer
      ) {
        return declaration.initializer;
      }
    }
  }

  return null;
};

/*
 * The English sentence a template attribute names: written in place, a
 * constant of the file, or a property of one (VISITOR_ADDRESSES_COPY.x).
 */
const sentenceOf: (
  file: ts.SourceFile,
  expression: ts.Expression,
) => string | null = (
  file: ts.SourceFile,
  expression: ts.Expression,
): string | null => {
  const written: string | null = textOf(expression);

  if (written !== null) {
    return written;
  }

  if (ts.isIdentifier(expression)) {
    const value: ts.Expression | null = declarationOf(file, expression.text);

    return value ? sentenceOf(file, value) : null;
  }

  if (ts.isPropertyAccessExpression(expression)) {
    const owner: ts.Expression | null = ts.isIdentifier(expression.expression)
      ? declarationOf(file, expression.expression.text)
      : null;

    if (!owner || !ts.isObjectLiteralExpression(owner)) {
      return null;
    }

    for (const property of owner.properties) {
      if (
        ts.isPropertyAssignment(property) &&
        ts.isIdentifier(property.name) &&
        property.name.text === expression.name.text
      ) {
        return sentenceOf(file, property.initializer);
      }
    }
  }

  return null;
};

/*
 * The sentence a setting is drawn into: the TranslatedSentence whose slot
 * it is, with the setting in its place. Null when it is drawn on its own.
 */
const filledSentenceOf: (
  file: ts.SourceFile,
  node: ts.Node,
  setting: string,
) => string | null = (
  file: ts.SourceFile,
  node: ts.Node,
  setting: string,
): string | null => {
  let slot: string | null = null;

  for (let at: ts.Node = node; at.parent; at = at.parent) {
    if (
      ts.isPropertyAssignment(at) &&
      ts.isIdentifier(at.name) &&
      slot === null
    ) {
      slot = at.name.text;
    }

    if (ts.isJsxAttribute(at) && at.name.getText(file) === "slots") {
      const element: ts.Node = at.parent.parent;
      const attributes: ts.JsxAttributes = at.parent;
      const template: ts.JsxAttributeLike | undefined =
        attributes.properties.find(
          (attribute: ts.JsxAttributeLike): boolean => {
            return (
              ts.isJsxAttribute(attribute) &&
              attribute.name.getText(file) === "template"
            );
          },
        );

      if (
        !slot ||
        !template ||
        !ts.isJsxAttribute(template) ||
        !template.initializer ||
        !(
          ts.isJsxOpeningElement(element) || ts.isJsxSelfClosingElement(element)
        ) ||
        element.tagName.getText(file) !== "TranslatedSentence"
      ) {
        return null;
      }

      const expression: ts.Expression | undefined = ts.isJsxExpression(
        template.initializer,
      )
        ? template.initializer.expression
        : (template.initializer as ts.Expression);
      const sentence: string | null = expression
        ? sentenceOf(file, expression)
        : null;

      return sentence === null
        ? null
        : sentence.split(`{{${slot}}}`).join(setting);
    }
  }

  return null;
};

const isInJsx: (node: ts.Node) => boolean = (node: ts.Node): boolean => {
  for (let at: ts.Node = node; at.parent; at = at.parent) {
    if (
      ts.isJsxElement(at) ||
      ts.isJsxSelfClosingElement(at) ||
      ts.isJsxFragment(at)
    ) {
      return true;
    }
  }

  return false;
};

/*
 * Every text in the code that names the setting. A sentence is read as
 * written. A setting on its own (no spaces) that the page draws is read in
 * the sentence it fills; one the code only reads, such as a key, is no
 * text anybody sees.
 */
const textsInCode: () => Array<NamingText> = (): Array<NamingText> => {
  const found: Array<NamingText> = [];

  for (const folder of SCANNED_FOLDERS) {
    for (const fileName of filesIn(path.join(PACKAGES, folder))) {
      const source: string = fs.readFileSync(fileName, "utf8");

      if (!SETTING.test(source)) {
        continue;
      }

      const file: ts.SourceFile = ts.createSourceFile(
        fileName,
        source,
        ts.ScriptTarget.Latest,
        true,
        fileName.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
      );

      const visit: (node: ts.Node) => void = (node: ts.Node): void => {
        const text: string | null = textOf(node);

        if (text !== null && SETTING.test(text)) {
          const where: string = `${path.relative(PACKAGES, fileName)}:${
            file.getLineAndCharacterOfPosition(node.getStart(file)).line + 1
          }`;

          if (SPACE.test(text.trim())) {
            found.push({ where, text });
          } else if (isInJsx(node)) {
            found.push({
              where,
              text:
                filledSentenceOf(file, node, text.trim()) ??
                `${text.trim()} (drawn outside a sentence)`,
            });
          }
        }

        ts.forEachChild(node, visit);
      };

      visit(file);
    }
  }

  return found;
};

// Each catalogue entry's words, and its fix for each install.
const textsInCatalogue: () => Array<NamingText> = (): Array<NamingText> => {
  return Object.values(InstallationHealthFindingId).flatMap(
    (id: InstallationHealthFindingId): Array<NamingText> => {
      const entry: {
        title: string;
        words: string;
        fix: string;
        fixOn?: Record<string, string>;
      } = INSTALLATION_HEALTH_WORDS[id];

      return [
        { where: `${id} title`, text: entry.title },
        { where: `${id} words`, text: entry.words },
        { where: `${id} fix`, text: entry.fix },
        ...Object.entries(entry.fixOn || {}).map(
          ([installKind, fix]: [string, string]): NamingText => {
            return { where: `${id} fix on ${installKind}`, text: fix };
          },
        ),
      ].filter((named: NamingText): boolean => {
        return SETTING.test(named.text);
      });
    },
  );
};

const textsInEnglish: () => Array<NamingText> = (): Array<NamingText> => {
  const english: Record<string, string> = JSON.parse(
    fs.readFileSync(ADMIN_DASHBOARD_ENGLISH, "utf8"),
  ) as Record<string, string>;

  return Object.entries(english)
    .filter(([, value]: [string, string]): boolean => {
      return SETTING.test(value);
    })
    .map(([key, value]: [string, string]): NamingText => {
      return { where: `Admin Dashboard en.json: ${key}`, text: value };
    });
};

const withoutOnlyWayInFirst: (texts: Array<NamingText>) => Array<NamingText> = (
  texts: Array<NamingText>,
): Array<NamingText> => {
  return texts.filter((named: NamingText): boolean => {
    return !saysOnlyWayInFirst(named.text);
  });
};

describe("a text that names TRUSTED_PROXY_HOPS", () => {
  test("passes only when it says first to make the proxy the only way in", () => {
    for (const text of [
      // The shared visitor address's fix before #12792.
      "Set TRUSTED_PROXY_HOPS to match your proxy chain and preserve client IPs on ingress (externalTrafficPolicy: Local on Kubernetes).",
      "Set trustedProxyHops in your Helm values to match your proxy chain.",
      "Set TRUSTED_PROXY_HOPS=2, then make the proxy the only way in.",
    ]) {
      expect({ text, passes: saysOnlyWayInFirst(text) }).toEqual({
        text,
        passes: false,
      });
    }

    for (const text of [
      "Make the proxy the only way in, then set TRUSTED_PROXY_HOPS=2.",
      "Let the controller be the one way in, then set trustedProxyHops.",
      "Raise the gateway's replicas.",
    ]) {
      expect({ text, passes: saysOnlyWayInFirst(text) }).toEqual({
        text,
        passes: true,
      });
    }
  });

  test("in OneUptime Health's catalogue, for every install, says first to make the proxy the only way in", () => {
    const texts: Array<NamingText> = textsInCatalogue();

    // The shared visitor address's fix for both, and for Docker Compose.
    expect(
      texts.map((named: NamingText): string => {
        return named.where;
      }),
    ).toEqual(
      expect.arrayContaining([
        `${InstallationHealthFindingId.SharedVisitorAddresses} fix`,
        `${InstallationHealthFindingId.SharedVisitorAddresses} fix on ${ServerInstallKind.DockerCompose}`,
      ]),
    );
    expect(withoutOnlyWayInFirst(texts)).toEqual([]);
  });

  test("in the Health, capacity and server setup types and the Admin Dashboard's code, says first to make the proxy the only way in", () => {
    const texts: Array<NamingText> = textsInCode();

    // The catalogue's fixes, and the card's setting in its sentence.
    expect(texts.length).toBeGreaterThanOrEqual(3);
    expect(
      texts.some((named: NamingText): boolean => {
        return (
          named.where.includes("VisitorAddressesSummary.tsx") &&
          named.text.includes("then set TRUSTED_PROXY_HOPS=2")
        );
      }),
    ).toBe(true);
    expect(withoutOnlyWayInFirst(texts)).toEqual([]);
  });

  test("in the Admin Dashboard's English words, says first to make the proxy the only way in", () => {
    const texts: Array<NamingText> = textsInEnglish();

    expect(texts.length).toBeGreaterThanOrEqual(2);
    expect(withoutOnlyWayInFirst(texts)).toEqual([]);
  });
});

const facts: (
  installKind: ServerInstallKind | undefined,
) => InstallationHealthFacts = (
  installKind: ServerInstallKind | undefined,
): InstallationHealthFacts => {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "18.4.0",
      latest: "18.4.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    sharedVisitorAddresses: [{ address: "10.0.0.1", people: 6 }],
    installKind: installKind,
  };
};

const sharedAddressOn: (
  installKind: ServerInstallKind | undefined,
) => InstallationHealthFinding = (
  installKind: ServerInstallKind | undefined,
): InstallationHealthFinding => {
  const finding: InstallationHealthFinding | undefined =
    InstallationHealthUtil.evaluate(facts(installKind)).find(
      (candidate: InstallationHealthFinding): boolean => {
        return (
          candidate.id === InstallationHealthFindingId.SharedVisitorAddresses
        );
      },
    );

  if (!finding) {
    throw new Error("No shared visitor address finding");
  }

  return finding;
};

describe("the shared visitor address's fix", () => {
  test("on Docker Compose, makes the proxy the only way in, then sets TRUSTED_PROXY_HOPS in config.env, or turns on IPv6 without a proxy", () => {
    const finding: InstallationHealthFinding = sharedAddressOn(
      ServerInstallKind.DockerCompose,
    );
    const fix: string = finding.fixSentence || "";

    expect(saysOnlyWayInFirst(fix)).toBe(true);
    expect(fix).toContain("TRUSTED_PROXY_HOPS=2 in config.env");
    expect(fix).toContain("127.0.0.1");
    expect(fix).toContain("npm start");
    expect(fix).toContain("IPv6");
    expect(fix).not.toMatch(/Helm|helm |kubectl|trustedProxyHops/);
    // The guide the Health page's card links for Docker Compose.
    expect(finding.guidePath).toBe(VISITOR_ADDRESSES_GUIDE_ON_DOCKER_COMPOSE);
  });

  test("on Kubernetes, names the Helm values, and the ingress controller's own Service behind one", () => {
    const finding: InstallationHealthFinding = sharedAddressOn(
      ServerInstallKind.Kubernetes,
    );
    const fix: string = finding.fixSentence || "";

    expect(fix).toContain(
      "nginx.service.externalTrafficPolicy: Local in your Helm values",
    );
    expect(fix).toContain("helm upgrade");
    // Not the gateway's: the chart makes it internal behind a controller.
    expect(fix).toContain("on the controller's own Service");
    expect(fix).not.toMatch(/config\.env|npm (run|start)|TRUSTED_PROXY_HOPS/);
    expect(saysOnlyWayInFirst(fix)).toBe(true);
    expect(finding.guidePath).toBe(
      ONEUPTIME_HEALTH_GUIDES.sharedVisitorAddress,
    );
  });

  test("on a server that cannot tell how it was installed, names both, each with its own step first", () => {
    const finding: InstallationHealthFinding = sharedAddressOn(undefined);
    const fix: string = finding.fixSentence || "";

    expect(saysOnlyWayInFirst(fix)).toBe(true);
    expect(fix).toContain("Docker Compose");
    expect(fix).toContain("TRUSTED_PROXY_HOPS=2");
    expect(fix).toContain("Kubernetes");
    expect(fix).toContain("nginx.service.externalTrafficPolicy: Local");
    expect(fix).toContain("the controller's own Service");
    expect(finding.guidePath).toBe(
      ONEUPTIME_HEALTH_GUIDES.sharedVisitorAddress,
    );
  });

  test("never tells the admin to raise trustedProxyHops on Kubernetes", () => {
    const fixOn: Readonly<Partial<Record<ServerInstallKind, string>>> =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.SharedVisitorAddresses
      ].fixOn!;

    expect(fixOn[ServerInstallKind.Kubernetes]).not.toContain(
      "trustedProxyHops",
    );
  });
});
