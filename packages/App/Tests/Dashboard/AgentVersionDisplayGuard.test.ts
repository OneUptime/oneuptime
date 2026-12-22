// UX rule: Docs/ux/README.md#a-records-overview
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * "If the agent version is outdated, can you please show the sign beside the
 * agent version and also, when I click on it, show how to upgrade the agent?
 * Please do this for all the resources like Hosts / docker / etc etc."
 *
 * Every page that shows an agent version draws it with the shared
 * AgentVersion component (Components/AgentVersion), naming the kind of agent
 * that reported it - the component decides whether the version is outdated
 * and opens the upgrade dialog. This guard keeps it that way: a page that
 * draws `agentVersion` any other way would show an outdated agent with no
 * sign, and nothing else would notice. It fails on:
 *
 *   1. a front-end file that mentions agentVersion and is in neither list
 *      below - every new one is a page to wire, or a reason to write down;
 *   2. a page in DISPLAYS that does not draw AgentVersion with exactly the
 *      agent kinds listed for it;
 *   3. agentVersion read anywhere but as the `version` of an AgentVersion, a
 *      yes/no check (Boolean(x), !x), or the plain `value` of a details row
 *      whose `element` is an AgentVersion - so a JSX child, a String(), a
 *      template or a translated chip label all fail;
 *   4. a details field or table column on agentVersion (`field: {
 *      agentVersion: true }`, `key: "agentVersion"`) without a getElement
 *      that draws AgentVersion: a FieldType.Text field shows the bare value;
 *   5. the hero's "Agent {{version}}" chip anywhere but the component;
 *   6. a stale entry in either list;
 *   7. an AgentVersion for a kind whose upgrade has a step only the setup
 *      guide can fill in (a key picked there) without the guide's route,
 *      which would leave the dialog naming a guide it cannot link to;
 *   8. a list's table column on agentVersion that is not hidden by default:
 *      the version is a detail of one resource, read on its own page, and a
 *      list offers it only through Customize Columns ("We dont need to show
 *      these column in vmware" - All vCenters' Agent Version).
 *
 * Rendering is tested in Common/Tests/App/Dashboard/AgentVersion.test.tsx.
 */

const PACKAGES_DIR: string = path.resolve(__dirname, "..", "..", "..");
const REPOSITORY_DIR: string = path.resolve(PACKAGES_DIR, "..");
const DASHBOARD_SRC: string = path.join(
  PACKAGES_DIR,
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
);

const SCAN_DIRS: Array<string> = [
  DASHBOARD_SRC,
  path.join(PACKAGES_DIR, "App", "FeatureSet", "AdminDashboard", "src"),
  path.join(PACKAGES_DIR, "Common", "UI"),
  path.join(REPOSITORY_DIR, "ee", "Dashboard"),
  path.join(REPOSITORY_DIR, "ee", "AdminDashboard"),
];

const SKIPPED_DIRECTORIES: Array<string> = [
  "node_modules",
  "build",
  "dist",
  "Tests",
  "Locales",
];

// The component itself, which is where the version is drawn.
const COMPONENT_DIR: string = path.join(
  DASHBOARD_SRC,
  "Components",
  "AgentVersion",
);

function relative(file: string): string {
  return path.relative(REPOSITORY_DIR, file).split(path.sep).join("/");
}

/*
 * Every page that shows an agent version, and the agent kind(s) it draws
 * (AgentKind member names).
 */
const DISPLAYS: Record<string, Array<string>> = {
  "packages/App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/Index.tsx": [
    "KubernetesAgent",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/Docker/View/Overview.tsx": [
    "DockerAgent",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/Podman/View/Overview.tsx": [
    "PodmanAgent",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/DockerSwarm/View/Index.tsx": [
    "DockerSwarmAgent",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/Database/View/Overview.tsx": [
    "DatabaseAgent",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/Runbook/Runners/RunnerView.tsx":
    ["KubernetesAgent", "Runner"],
  "packages/App/FeatureSet/Dashboard/src/Pages/Host/View/Overview.tsx": [
    "AndroidAgent",
    "HostCollector",
  ],
  // A managed host's Collector page: its collector release.
  "packages/App/FeatureSet/Dashboard/src/Components/HostCollector/HostCollectorCard.tsx":
    ["HostCollector"],
  // A legacy Server / VM monitor's summary: the Infrastructure Agent.
  "packages/App/FeatureSet/Dashboard/src/Components/Monitor/SummaryView/ServerMonitorView.tsx":
    ["InfrastructureAgent"],
  "packages/App/FeatureSet/Dashboard/src/Pages/Proxmox/View/Index.tsx": [
    "ProxmoxAgent",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/OpenStack/View/Index.tsx": [
    "OpenStackAgent",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/Ceph/View/Index.tsx": [
    "CephAgent",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/VMware/View/Index.tsx": [
    "VMwareAgent",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/VMware/VCenters.tsx": [
    "VMwareAgent",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/StorageArray/View/Index.tsx": [
    "StorageArrayAgent",
  ],
  /*
   * An XCP-ng pool's Settings: the agent beside the Xen Orchestra it is read
   * from, among where the pool is read from.
   */
  "packages/App/FeatureSet/Dashboard/src/Pages/XcpNg/View/Settings.tsx": [
    "XcpNgAgent",
  ],
  /*
   * An XCP-ng pool's Overview: in its hero, where the pool is read from,
   * and in its Pool Details.
   */
  "packages/App/FeatureSet/Dashboard/src/Pages/XcpNg/View/Index.tsx": [
    "XcpNgAgent",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/IoT/View/Index.tsx": [
    "IoTExporter",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/Serverless/View/Overview.tsx": [
    "ServerlessSdk",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/Rum/View/Overview.tsx": [
    "RumSdk",
  ],
  // A managed device's Esper card, on its Inventory page: Esper's agent.
  "packages/App/FeatureSet/Dashboard/src/Components/DeviceManagement/ManagedDeviceCard.tsx":
    ["EsperAgent"],
  // The cluster's AI agent page: the Kubernetes AI agent ships in the chart.
  "packages/App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/AI/Agent.tsx": [
    "KubernetesAgent",
  ],
  // Every other resource's AI agent page.
  "packages/App/FeatureSet/Dashboard/src/Components/ResourceAiAgent/ResourceAiAgentPage.tsx":
    ["ResourceAiAgent"],
  // The Overviews' AI agent cards: a cluster's, and every other resource's.
  "packages/App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesAiAgentStatusSummaryCard.tsx":
    ["KubernetesAgent"],
  "packages/App/FeatureSet/Dashboard/src/Components/ResourceAiAgent/ResourceAiAgentStatusSummaryCard.tsx":
    ["ResourceAiAgent"],
};

/*
 * The kinds whose upgrade dialog has a step that needs the setup guide: the
 * Docker and Podman CLI runs (the docker run command with a key), the
 * Database agent's Kubernetes Deployment, and a host's config.yaml (it
 * holds the ingestion key). Common/Tests/App/Dashboard/
 * AgentUpgradeGuides.test.ts holds the dialog to the same list: change both
 * together.
 */
const KINDS_NEEDING_SETUP_GUIDE: Array<string> = [
  "DockerAgent",
  "PodmanAgent",
  "DatabaseAgent",
  "HostCollector",
];

/*
 * Files that read agentVersion without drawing it as a version on a
 * resource, each with the reason.
 */
const NOT_DRAWN: Record<string, string> = {
  "packages/App/FeatureSet/Dashboard/src/Components/SessionReplay/RumInstrumentation.ts":
    "Reads the SDK version only to tell whether the RUM SDK ever reported; it draws nothing.",
  "packages/App/FeatureSet/Dashboard/src/Components/Rum/SetupCheck/RumSignalFacts.ts":
    "Selects the SDK version only for RumInstrumentation's replay-only check, which tells the setup check whether only Session Replay reports; it draws nothing.",
  "packages/App/FeatureSet/AdminDashboard/src/Pages/Settings/GlobalRunners/Index.tsx":
    "Reads a global Runner's release to tell whether it takes AI code fixes (Common/Types/Runner/RunnerCodeFixes), and draws it as a line of words under its status, against this server's own release rather than the newest (Common/Types/Runner/GlobalRunnerRelease, #12963): AgentVersion is the Dashboard's own component, which the Admin Dashboard does not share, and it compares with the newest release.",
  "packages/App/FeatureSet/Dashboard/src/Components/Fleet/FleetDataLoader.ts":
    "Reads agentVersion from each runtime model to feed FleetConsoleView, which draws every agent version through AgentVersion.",
};

const AGENT_KIND_SOURCE: string = fs.readFileSync(
  path.join(COMPONENT_DIR, "AgentKind.ts"),
  "utf8",
);

// The members of the AgentKind enum, read from its source.
function agentKindMembers(): Array<string> {
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    "AgentKind.ts",
    AGENT_KIND_SOURCE,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const members: Array<string> = [];
  sourceFile.forEachChild((node: ts.Node): void => {
    if (ts.isEnumDeclaration(node) && node.name.text === "AgentKind") {
      for (const member of node.members) {
        members.push(member.name.getText(sourceFile));
      }
    }
  });
  return members;
}

const TS_SOURCE: RegExp = /\.tsx?$/;

const AGENT_VERSION_IMPORT: RegExp =
  /^import AgentVersion from "[./]+\/Components\/AgentVersion\/AgentVersion";$/;

const AGENT_KIND_IMPORT: RegExp =
  /^import \{ AgentKind \} from "[./]+\/Components\/AgentVersion\/AgentKind";$/;

function walkFiles(dir: string, found: Array<string>): void {
  if (!fs.existsSync(dir)) {
    return;
  }
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full: string = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (!SKIPPED_DIRECTORIES.includes(entry.name)) {
        walkFiles(full, found);
      }
      continue;
    }
    if (TS_SOURCE.test(entry.name) && !entry.name.endsWith(".d.ts")) {
      found.push(full);
    }
  }
}

function filesMentioningAgentVersion(): Array<string> {
  const files: Array<string> = [];
  for (const dir of SCAN_DIRS) {
    walkFiles(dir, files);
  }
  return files.filter((file: string): boolean => {
    return (
      !file.startsWith(COMPONENT_DIR + path.sep) &&
      fs.readFileSync(file, "utf8").includes("agentVersion")
    );
  });
}

function parse(file: string): ts.SourceFile {
  return ts.createSourceFile(
    file,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
}

function visit(node: ts.Node, callback: (node: ts.Node) => void): void {
  callback(node);
  node.forEachChild((child: ts.Node): void => {
    visit(child, callback);
  });
}

function jsxTagName(node: ts.Node): string | null {
  if (ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) {
    return node.tagName.getText();
  }
  return null;
}

function isAgentVersionElement(node: ts.Node): boolean {
  return jsxTagName(node) === "AgentVersion";
}

function containsAgentVersionElement(node: ts.Node): boolean {
  let found: boolean = false;
  visit(node, (child: ts.Node): void => {
    if (isAgentVersionElement(child)) {
      found = true;
    }
  });
  return found;
}

function attributeOf(
  element: ts.JsxSelfClosingElement | ts.JsxOpeningElement,
  name: string,
): ts.JsxAttribute | undefined {
  return element.attributes.properties.find(
    (property: ts.JsxAttributeLike): property is ts.JsxAttribute => {
      return ts.isJsxAttribute(property) && property.name.getText() === name;
    },
  );
}

function isAgentVersionRead(node: ts.Node): boolean {
  if (ts.isPropertyAccessExpression(node)) {
    return node.name.text === "agentVersion";
  }
  if (ts.isElementAccessExpression(node)) {
    return (
      ts.isStringLiteral(node.argumentExpression) &&
      node.argumentExpression.text === "agentVersion"
    );
  }
  return false;
}

function skipParentheses(node: ts.Node): ts.Node {
  let current: ts.Node = node.parent;
  while (current && ts.isParenthesizedExpression(current)) {
    current = current.parent;
  }
  return current;
}

function propertyNameOf(node: ts.PropertyAssignment): string {
  return node.name.getText().replace(/^["']|["']$/g, "");
}

/*
 * Whether a read of agentVersion is one of the three allowed: the version an
 * AgentVersion draws, a yes/no check, or a details row's plain value beside
 * an AgentVersion element.
 */
function isAllowedRead(read: ts.Node): boolean {
  // 1. Inside the `version` attribute of an <AgentVersion>.
  let ancestor: ts.Node | undefined = read.parent;
  while (ancestor) {
    if (ts.isJsxAttribute(ancestor)) {
      const element: ts.Node = ancestor.parent.parent;
      return (
        ancestor.name.getText() === "version" && isAgentVersionElement(element)
      );
    }
    if (ts.isFunctionLike(ancestor) || ts.isSourceFile(ancestor)) {
      break;
    }
    ancestor = ancestor.parent;
  }

  const parent: ts.Node = skipParentheses(read);

  // 2. A yes/no check: Boolean(x.agentVersion), !x.agentVersion, if (x.agentVersion).
  if (
    ts.isCallExpression(parent) &&
    parent.expression.getText() === "Boolean"
  ) {
    return true;
  }
  if (
    ts.isPrefixUnaryExpression(parent) &&
    parent.operator === ts.SyntaxKind.ExclamationToken
  ) {
    return true;
  }
  if (
    ts.isIfStatement(parent) &&
    parent.expression === skipToExpression(read)
  ) {
    return true;
  }

  // 3. A details row's `value`, whose `element` draws it with AgentVersion.
  if (ts.isPropertyAssignment(parent) && propertyNameOf(parent) === "value") {
    const row: ts.Node = parent.parent;
    if (ts.isObjectLiteralExpression(row)) {
      return row.properties.some((property: ts.ObjectLiteralElementLike) => {
        return (
          ts.isPropertyAssignment(property) &&
          propertyNameOf(property) === "element" &&
          containsAgentVersionElement(property.initializer)
        );
      });
    }
  }

  return false;
}

function skipToExpression(node: ts.Node): ts.Node {
  let current: ts.Node = node;
  while (current.parent && ts.isParenthesizedExpression(current.parent)) {
    current = current.parent;
  }
  return current;
}

// `field: { agentVersion: true }` or `key: "agentVersion"`.
function isAgentVersionFieldDescriptor(
  object: ts.ObjectLiteralExpression,
): boolean {
  return object.properties.some((property: ts.ObjectLiteralElementLike) => {
    if (!ts.isPropertyAssignment(property)) {
      return false;
    }
    const name: string = propertyNameOf(property);
    if (name === "key") {
      return (
        ts.isStringLiteral(property.initializer) &&
        property.initializer.text === "agentVersion"
      );
    }
    if (
      name === "field" &&
      ts.isObjectLiteralExpression(property.initializer)
    ) {
      return property.initializer.properties.some(
        (inner: ts.ObjectLiteralElementLike) => {
          return (
            ts.isPropertyAssignment(inner) &&
            propertyNameOf(inner) === "agentVersion"
          );
        },
      );
    }
    return false;
  });
}

function lineOf(sourceFile: ts.SourceFile, node: ts.Node): number {
  return sourceFile.getLineAndCharacterOfPosition(node.getStart()).line + 1;
}

// A declared type that is a table column or a set of them.
const COLUMN_TYPE: RegExp = /\bColumns?</;

function isDeclaredAsColumn(node: ts.Node): boolean {
  return (
    ts.isVariableDeclaration(node) &&
    node.type !== undefined &&
    COLUMN_TYPE.test(node.type.getText())
  );
}

/*
 * A table column: an object written into a table's `columns` -
 * `columns={[...]}` on a JSX element or `columns: [...]` in an object - or
 * into a constant typed as columns (`const column: Column<Monitor> = {...}`,
 * `const columns: Columns<Host> = [...]`). Not a details card's `fields`.
 */
function isTableColumn(object: ts.ObjectLiteralExpression): boolean {
  const parent: ts.Node = object.parent;
  if (isDeclaredAsColumn(parent)) {
    return true;
  }
  if (!ts.isArrayLiteralExpression(parent)) {
    return false;
  }
  const holder: ts.Node = parent.parent;
  if (isDeclaredAsColumn(holder)) {
    return true;
  }
  if (ts.isJsxExpression(holder) && ts.isJsxAttribute(holder.parent)) {
    return holder.parent.name.getText() === "columns";
  }
  return (
    ts.isPropertyAssignment(holder) && propertyNameOf(holder) === "columns"
  );
}

// `isHiddenByDefault: true`, written as a literal.
function isHiddenByDefault(object: ts.ObjectLiteralExpression): boolean {
  return object.properties.some((property: ts.ObjectLiteralElementLike) => {
    return (
      ts.isPropertyAssignment(property) &&
      propertyNameOf(property) === "isHiddenByDefault" &&
      property.initializer.kind === ts.SyntaxKind.TrueKeyword
    );
  });
}

// Every table column on agentVersion in a file, hidden or not.
function agentVersionTableColumns(
  sourceFile: ts.SourceFile,
): Array<ts.ObjectLiteralExpression> {
  const columns: Array<ts.ObjectLiteralExpression> = [];
  visit(sourceFile, (node: ts.Node): void => {
    if (
      ts.isObjectLiteralExpression(node) &&
      isAgentVersionFieldDescriptor(node) &&
      isTableColumn(node)
    ) {
      columns.push(node);
    }
  });
  return columns;
}

const MENTIONING: Array<string> = filesMentioningAgentVersion().map(relative);

describe("every front-end file that mentions agentVersion is accounted for", () => {
  test("each one is a page that draws it with AgentVersion, or has a reason not to", () => {
    const unlisted: Array<string> = MENTIONING.filter((file: string) => {
      return !(file in DISPLAYS) && !(file in NOT_DRAWN);
    });
    expect(unlisted).toEqual([]);
  });

  test("no entry is stale: every listed file still mentions agentVersion", () => {
    const stale: Array<string> = [
      ...Object.keys(DISPLAYS),
      ...Object.keys(NOT_DRAWN),
    ].filter((file: string) => {
      return !MENTIONING.includes(file);
    });
    expect(stale).toEqual([]);
  });

  test("the kinds named here are AgentKind's members", () => {
    const members: Array<string> = agentKindMembers();
    expect(members.length).toBeGreaterThan(0);
    for (const kinds of Object.values(DISPLAYS)) {
      for (const kind of kinds) {
        expect(members).toContain(kind);
      }
    }
  });

  test("the kinds needing the setup guide are AgentKind's members", () => {
    const members: Array<string> = agentKindMembers();
    for (const kind of KINDS_NEEDING_SETUP_GUIDE) {
      expect(members).toContain(kind);
    }
  });

  test("every agent kind is drawn somewhere", () => {
    const drawn: Set<string> = new Set(Object.values(DISPLAYS).flat());
    expect(
      agentKindMembers().filter((kind: string) => {
        return !drawn.has(kind);
      }),
    ).toEqual([]);
  });
});

describe.each(Object.entries(DISPLAYS))(
  "%s",
  (file: string, expectedKinds: Array<string>) => {
    const sourceFile: ts.SourceFile = parse(path.join(REPOSITORY_DIR, file));

    test("imports the shared AgentVersion component and AgentKind", () => {
      const imports: Array<string> = [];
      sourceFile.forEachChild((node: ts.Node): void => {
        if (
          ts.isImportDeclaration(node) &&
          ts.isStringLiteral(node.moduleSpecifier)
        ) {
          imports.push(node.getText(sourceFile));
        }
      });
      expect(
        imports.some((statement: string): boolean => {
          return AGENT_VERSION_IMPORT.test(statement);
        }),
      ).toBe(true);
      expect(
        imports.some((statement: string): boolean => {
          return AGENT_KIND_IMPORT.test(statement);
        }),
      ).toBe(true);
    });

    test(`draws AgentVersion with exactly ${expectedKinds.join(" and ")}, from the agentVersion it read`, () => {
      const kinds: Set<string> = new Set();
      let elements: number = 0;

      visit(sourceFile, (node: ts.Node): void => {
        if (
          !(ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) ||
          !isAgentVersionElement(node)
        ) {
          return;
        }
        elements++;

        const kind: ts.JsxAttribute | undefined = attributeOf(node, "kind");
        expect(kind).toBeDefined();
        visit(kind as ts.Node, (inner: ts.Node): void => {
          if (
            ts.isPropertyAccessExpression(inner) &&
            inner.expression.getText() === "AgentKind"
          ) {
            kinds.add(inner.name.text);
          }
        });

        const version: ts.JsxAttribute | undefined = attributeOf(
          node,
          "version",
        );
        expect(version?.getText()).toMatch(/agentVersion/);
      });

      expect(elements).toBeGreaterThan(0);
      expect([...kinds].sort()).toEqual([...expectedKinds].sort());
    });

    test("reads agentVersion only as an AgentVersion's version, a yes/no check, or a row's plain value", () => {
      const violations: Array<string> = [];
      visit(sourceFile, (node: ts.Node): void => {
        if (isAgentVersionRead(node) && !isAllowedRead(node)) {
          violations.push(
            `${file}:${lineOf(sourceFile, node)} ${node.parent.getText()}`,
          );
        }
      });
      expect(violations).toEqual([]);
    });

    test("passes the setup guide's route wherever the kind's upgrade needs it", () => {
      const missing: Array<string> = [];
      visit(sourceFile, (node: ts.Node): void => {
        if (
          !(ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) ||
          !isAgentVersionElement(node)
        ) {
          return;
        }
        let needsGuide: boolean = false;
        visit(attributeOf(node, "kind") as ts.Node, (inner: ts.Node): void => {
          if (
            ts.isPropertyAccessExpression(inner) &&
            inner.expression.getText() === "AgentKind" &&
            KINDS_NEEDING_SETUP_GUIDE.includes(inner.name.text)
          ) {
            needsGuide = true;
          }
        });
        if (needsGuide && !attributeOf(node, "setupGuideRoute")) {
          missing.push(`${file}:${lineOf(sourceFile, node)}`);
        }
      });
      expect(missing).toEqual([]);
    });

    test("every details field or table column on agentVersion draws it with AgentVersion", () => {
      const fields: Array<string> = [];
      const bare: Array<string> = [];
      visit(sourceFile, (node: ts.Node): void => {
        if (
          !ts.isObjectLiteralExpression(node) ||
          !isAgentVersionFieldDescriptor(node)
        ) {
          return;
        }
        const where: string = `${file}:${lineOf(sourceFile, node)}`;
        fields.push(where);
        const getElement: ts.ObjectLiteralElementLike | undefined =
          node.properties.find((property: ts.ObjectLiteralElementLike) => {
            return property.name?.getText() === "getElement";
          });
        if (!getElement || !containsAgentVersionElement(getElement)) {
          bare.push(where);
        }
      });
      expect(bare).toEqual([]);
    });

    test("a list's column on agentVersion starts hidden: Customize Columns turns it on", () => {
      const shown: Array<string> = agentVersionTableColumns(sourceFile)
        .filter((column: ts.ObjectLiteralExpression): boolean => {
          return !isHiddenByDefault(column);
        })
        .map((column: ts.ObjectLiteralExpression): string => {
          return `${file}:${lineOf(sourceFile, column)}`;
        });
      expect(shown).toEqual([]);
    });
  },
);

describe("a list offers the agent version, it does not open on it", () => {
  /*
   * The rule above proves an absence, so prove it sees the one list that
   * offers the column: All vCenters, whose Agent Version starts hidden.
   */
  test("All vCenters' Agent Version is a table column the rule reads, and it starts hidden", () => {
    const columns: Array<ts.ObjectLiteralExpression> = agentVersionTableColumns(
      parse(path.join(DASHBOARD_SRC, "Pages", "VMware", "VCenters.tsx")),
    );
    expect(columns).toHaveLength(1);
    expect(isHiddenByDefault(columns[0]!)).toBe(true);
  });

  function snippet(source: string): ts.SourceFile {
    return ts.createSourceFile(
      "Snippet.tsx",
      source,
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TSX,
    );
  }

  // A resource's Overview draws it in a details card, which the rule leaves be.
  test("a details card's Agent Version field is not a table column", () => {
    expect(
      agentVersionTableColumns(
        snippet(
          '<CardModelDetail modelDetailProps={{ fields: [{ field: { agentVersion: true }, title: "Agent Version" }] }} />;',
        ),
      ),
    ).toEqual([]);
  });

  test("a column written in a typed constant, or a typed array, is a table column", () => {
    const shown: Array<ts.ObjectLiteralExpression> = agentVersionTableColumns(
      snippet(
        [
          'const agentVersionColumn: Column<Host> = { field: { agentVersion: true }, title: "Agent Version" };',
          'const columns: Columns<Host> = [{ field: { agentVersion: true }, title: "Agent Version", isHiddenByDefault: true }];',
          '<ResourceTable columns={[{ title: "Agent Version", key: "agentVersion" }]} />;',
        ].join("\n"),
      ),
    );

    expect(
      shown.map((column: ts.ObjectLiteralExpression): boolean => {
        return isHiddenByDefault(column);
      }),
    ).toEqual([false, true, false]);
  });
});

describe("the hero's agent chip lives in the component only", () => {
  test('no page builds its own "Agent {{version}}" chip', () => {
    const files: Array<string> = [];
    walkFiles(DASHBOARD_SRC, files);
    const builders: Array<string> = files
      .filter((file: string): boolean => {
        return fs.readFileSync(file, "utf8").includes('"Agent {{version}}"');
      })
      .map(relative);
    expect(builders).toEqual([
      "packages/App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentVersion.tsx",
    ]);
  });
});

describe("the details row draws the element it is given", () => {
  test("ResourceOverview shows a row's element in place of its plain value, and no row without a value", () => {
    const source: string = fs
      .readFileSync(
        path.join(
          DASHBOARD_SRC,
          "Components",
          "TelemetryResource",
          "ResourceOverview.tsx",
        ),
        "utf8",
      )
      .replace(/\s+/g, " ");
    expect(source).toContain("element?: ReactElement | undefined;");
    /*
     * Only the rows with a value are drawn (ResourceOverviewDetails), so an
     * agent version's element - its upgrade sign - is drawn only beside a
     * version the agent reported; a row it never reported is not drawn.
     */
    expect(source).toContain(
      "getReportedResourceOverviewDetailRows(props.detailRows)",
    );
    /*
     * A plain value is drawn through BreakableName, so a long one wraps after
     * its own dots and slashes (#5298's UI review); an element as it is.
     */
    expect(source).toContain(
      '{row.element || ( <BreakableName text={row.value || ""} /> )}',
    );
    expect(source).not.toContain(': "—"}');
  });
});
