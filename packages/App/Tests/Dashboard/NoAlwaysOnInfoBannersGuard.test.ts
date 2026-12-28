// UX rule: Docs/ux/README.md#cards-and-the-look-of-a-page
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * Banners are for exceptions the user must act on, never for the default
 * state.
 *
 * Four pages opened on a blue info banner that said, on every visit, what was
 * already true:
 *
 *   - RUM > Settings > Session Replay: "Looking for the installation test,
 *     recording health or targeted capture?", which the roster card below it
 *     already answers;
 *   - every RUM application's Replay Policy: "Recording must also be allowed
 *     for the project", although the project's switch is on unless someone
 *     turned it off - and when it is off, the health card right below says
 *     "Session replay is switched off for this project" with a "Turn it on"
 *     action;
 *   - Inventory > Archived: "These are hidden, not gone", which every other
 *     Archived page says in its card's description;
 *   - a database's Settings: "Which telemetry this covers.", now said in the
 *     retention card's own description.
 *
 * Each is gone, and this keeps it so for every page of every app (Dashboard,
 * Admin Dashboard, Status Page, Accounts, Public Dashboard), and for the
 * master page each app draws its pages in. It reads each page's TypeScript
 * and fails on an info banner the page renders no matter what:
 *
 *   - an <Alert> (Common/UI/Components/Alerts/Alert) whose type is
 *     AlertType.INFO, or left out - INFO is the component's default;
 *   - an <AlertBanner> (Common/UI/Components/AlertBanner/AlertBanner) of
 *     type AlertBannerType.Info;
 *   - a <TopAlert> (Common/UI/Components/TopAlert/TopAlert) whose alertType
 *     is TopAlertType.INFO, or left out. Every Admin Dashboard page opened
 *     on one that said "OneUptime Admin Dashboard - You can perform your
 *     OneUptime server related tasks on this dashboard." (#9041); the
 *     header's "Admin Dashboard" label says it now;
 *   - a hand-built one: a plain element (a <div>) tinted like an info Alert
 *     (bg-blue-50, or the sky, indigo or cyan 50 next to it) that holds the
 *     info glyph (<Icon icon={IconProp.Info}> or InformationCircle). The
 *     Kubernetes Control Plane and Service Mesh pages each opened on one of
 *     these, a Helm setup hint above charts that worked; they now say it in
 *     place of the charts, only when the charts come back empty. A tinted
 *     tile holding another icon, and a grey or amber note, are not info
 *     banners.
 *
 * A banner is fine when the page shows it under a condition: `cond && …`,
 * `cond ? … : …`, `??` or `||`, a branch of an `if` or a `switch`, a loop or
 * a catch. An early `return` for loading or an error does not count: what
 * the page's main render shows is its default state. A banner inside a
 * function the page hands to something else (a `.map` callback, a table
 * cell's getElement, a plugin's renderUpsell) or a lower-case helper is left
 * alone, because when that runs is decided where it is called.
 *
 * Whatever a page wants to say every time belongs in a card's description
 * (or a field's), where the reader looks when deciding. A banner that has to
 * stay goes under the condition it is about.
 *
 * The banners that are exceptions the reader must act on, and so belong:
 *
 *   - "Email is not set up" / "Email is failing" / "No global probe is
 *     reporting" / "OneUptime Health: 3 things need fixing"
 *     (Common/UI/Components/ServerSending/ServerSendingTopAlert, #6825,
 *     #12790): a warning at the top of the Dashboard and the Admin
 *     Dashboard, for master admins only, drawn only while the server cannot
 *     send email, its global probes are silent or OneUptime Health's latest
 *     check found something to fix, and gone by itself once they work and
 *     it is fixed.
 *     Its suite (Common/Tests/UI/Components/ServerSendingTopAlert) holds it
 *     to drawing nothing otherwise.
 *   - "OneUptime is behind on storing telemetry since 14:05. New logs,
 *     traces and metrics may appear late. Your server's admin has been
 *     told." (Dashboard/src/Components/ServerImpact/ServerImpactBanner,
 *     #12798), and its like for notifications and monitors: a quiet line
 *     at the top of the pages it is about - Logs, Metrics, Traces,
 *     Profiles and Exceptions; Incidents, Alerts and On-Call; Monitors -
 *     for every member of the project, drawn only while the server is
 *     behind on what the page shows, and gone within seconds once it is
 *     not. A member cannot fix the server, but it changes what they do:
 *     they stop debugging their own collector, and know a page may come
 *     late. Never on OneUptime Cloud. Its suite (Common/Tests/App/
 *     Dashboard/ServerImpactBanner) holds it to drawing nothing otherwise.
 */

const FEATURE_SET_DIR: string = path.resolve(
  __dirname,
  "..",
  "..",
  "FeatureSet",
);

const APPS: Array<string> = [
  "Dashboard",
  "AdminDashboard",
  "StatusPage",
  "Accounts",
  "PublicDashboard",
];

const ALERT_MODULE_SUFFIX: string = "/Components/Alerts/Alert";
const ALERT_BANNER_MODULE_SUFFIX: string =
  "/Components/AlertBanner/AlertBanner";
const TOP_ALERT_MODULE_SUFFIX: string = "/Components/TopAlert/TopAlert";
const ICON_MODULE_SUFFIX: string = "/Components/Icon/Icon";

/*
 * Cheap first pass: only files that import one of the two components, or
 * that hold both an info glyph and an info tint, are parsed.
 */
const MENTIONS_A_BANNER: RegExp =
  /Alerts\/Alert"|AlertBanner\/AlertBanner"|TopAlert\/TopAlert"/;
const MENTIONS_INFO_GLYPH: RegExp = /\bIconProp\.(Info|InformationCircle)\b/;
const MENTIONS_INFO_TINT: RegExp = /\bbg-(blue|sky|indigo|cyan)-50\b/;

const INFO_ALERT_TYPE: RegExp = /\bAlertType\.INFO\b/;
const INFO_BANNER_TYPE: RegExp = /\bAlertBannerType\.Info\b/;
const INFO_TOP_ALERT_TYPE: RegExp = /\bTopAlertType\.INFO\b/;
/*
 * The surface of an info Alert (border-blue-200 bg-blue-50) and its near
 * neighbours, opacity variants included (bg-indigo-50/60). A hover: or
 * dark: variant is not the box's own colour.
 */
const INFO_TINT_CLASS: RegExp =
  /(^|[\s"'`{(])bg-(blue|sky|indigo|cyan)-50(\/\d+)?(?=$|[\s"'`})])/;
const INFO_GLYPH: RegExp = /\bIconProp\.(Info|InformationCircle)\b/;
const INTRINSIC_TAG: RegExp = /^[a-z]/;
const COMPONENT_NAME: RegExp = /^[A-Z]/;
const WHITESPACE: RegExp = /\s+/g;
const BLOCK_COMMENT: RegExp = /\/\*[\s\S]*?\*\//g;
const LINE_COMMENT: RegExp = /(^|[^:])\/\/[^\n]*/g;

// Code only: a comment may say what a removed banner used to say.
function stripComments(text: string): string {
  return text.replace(BLOCK_COMMENT, " ").replace(LINE_COMMENT, "$1");
}

// "HandBuilt": a tinted plain element holding the info glyph.
type BannerComponent = "Alert" | "AlertBanner" | "TopAlert" | "HandBuilt";

/*
 * When the banner shows: under a condition, decided wherever the function
 * holding it is called, or every time the page renders.
 */
type ShownWhen = "condition" | "elsewhere" | "always";

interface InfoBanner {
  // Relative to packages/App/FeatureSet, with forward slashes.
  file: string;
  line: number;
  component: BannerComponent;
  shownWhen: ShownWhen;
  // The opening tag, on one line.
  tag: string;
}

function isFunctionLike(node: ts.Node): boolean {
  return (
    ts.isArrowFunction(node) ||
    ts.isFunctionExpression(node) ||
    ts.isFunctionDeclaration(node) ||
    ts.isMethodDeclaration(node) ||
    ts.isGetAccessorDeclaration(node) ||
    ts.isSetAccessorDeclaration(node) ||
    ts.isConstructorDeclaration(node)
  );
}

function skipWrappers(node: ts.Node): ts.Node {
  let current: ts.Node = node;

  while (
    current.parent &&
    (ts.isParenthesizedExpression(current.parent) ||
      ts.isAsExpression(current.parent) ||
      ts.isSatisfiesExpression(current.parent) ||
      ts.isNonNullExpression(current.parent))
  ) {
    current = current.parent;
  }

  return current;
}

/*
 * A React component declared at the top of the module: a capitalised
 * function declaration, or a capitalised const whose value is the function
 * (`const Page: FunctionComponent<…> = (): ReactElement => { … }`).
 */
function isModuleLevelComponent(fn: ts.Node): boolean {
  if (ts.isFunctionDeclaration(fn)) {
    return (
      ts.isSourceFile(fn.parent) &&
      Boolean(fn.name && COMPONENT_NAME.test(fn.name.text))
    );
  }

  if (!ts.isArrowFunction(fn) && !ts.isFunctionExpression(fn)) {
    return false;
  }

  const holder: ts.Node = skipWrappers(fn).parent;

  if (
    !holder ||
    !ts.isVariableDeclaration(holder) ||
    !ts.isIdentifier(holder.name) ||
    !COMPONENT_NAME.test(holder.name.text)
  ) {
    return false;
  }

  const statement: ts.Node | undefined = holder.parent?.parent;

  return Boolean(
    statement &&
      ts.isVariableStatement(statement) &&
      ts.isSourceFile(statement.parent),
  );
}

const SHORT_CIRCUIT_OPERATORS: Array<ts.SyntaxKind> = [
  ts.SyntaxKind.AmpersandAmpersandToken,
  ts.SyntaxKind.BarBarToken,
  ts.SyntaxKind.QuestionQuestionToken,
];

// Whether `parent` shows `child` only some of the time.
function isConditionFor(parent: ts.Node, child: ts.Node): boolean {
  if (ts.isConditionalExpression(parent)) {
    return child !== parent.condition;
  }

  if (ts.isBinaryExpression(parent)) {
    return (
      SHORT_CIRCUIT_OPERATORS.includes(parent.operatorToken.kind) &&
      child === parent.right
    );
  }

  if (ts.isIfStatement(parent)) {
    return child !== parent.expression;
  }

  if (
    ts.isCaseClause(parent) ||
    ts.isDefaultClause(parent) ||
    ts.isCatchClause(parent)
  ) {
    return true;
  }

  if (
    ts.isForStatement(parent) ||
    ts.isForOfStatement(parent) ||
    ts.isForInStatement(parent) ||
    ts.isWhileStatement(parent) ||
    ts.isDoStatement(parent)
  ) {
    return child === parent.statement;
  }

  return false;
}

function getShownWhen(element: ts.Node): ShownWhen {
  let child: ts.Node = element;
  let parent: ts.Node | undefined = element.parent;

  while (parent) {
    if (isConditionFor(parent, child)) {
      return "condition";
    }

    if (isFunctionLike(parent)) {
      return isModuleLevelComponent(parent) ? "always" : "elsewhere";
    }

    child = parent;
    parent = parent.parent;
  }

  // A module-level value: where it shows is decided where it is used.
  return "elsewhere";
}

// The names this file gives the two banner components' default exports.
function getBannerImports(source: ts.SourceFile): Map<string, BannerComponent> {
  const names: Map<string, BannerComponent> = new Map();

  for (const statement of source.statements) {
    if (
      !ts.isImportDeclaration(statement) ||
      !ts.isStringLiteral(statement.moduleSpecifier) ||
      !statement.importClause?.name
    ) {
      continue;
    }

    const specifier: string = statement.moduleSpecifier.text;
    const localName: string = statement.importClause.name.text;

    if (specifier.endsWith(ALERT_MODULE_SUFFIX)) {
      names.set(localName, "Alert");
    } else if (specifier.endsWith(ALERT_BANNER_MODULE_SUFFIX)) {
      names.set(localName, "AlertBanner");
    } else if (specifier.endsWith(TOP_ALERT_MODULE_SUFFIX)) {
      names.set(localName, "TopAlert");
    }
  }

  return names;
}

function getTypeAttribute(
  attributes: ts.JsxAttributes,
): ts.JsxAttribute | undefined {
  return getAttribute(attributes, "type");
}

function hasSpreadAttribute(attributes: ts.JsxAttributes): boolean {
  return attributes.properties.some(
    (attribute: ts.JsxAttributeLike): boolean => {
      return ts.isJsxSpreadAttribute(attribute);
    },
  );
}

// Whether this banner can be the info kind.
function isInfo(
  component: BannerComponent,
  attributes: ts.JsxAttributes,
  source: ts.SourceFile,
): boolean {
  const type: ts.JsxAttribute | undefined =
    component === "TopAlert"
      ? getAttribute(attributes, "alertType")
      : getTypeAttribute(attributes);

  if (!type) {
    /*
     * An <Alert> or <TopAlert> without a type is the info kind; spread props
     * could say otherwise.
     */
    return component !== "AlertBanner" && !hasSpreadAttribute(attributes);
  }

  const text: string = type.initializer ? type.initializer.getText(source) : "";

  if (component === "TopAlert") {
    return INFO_TOP_ALERT_TYPE.test(text);
  }

  return component === "Alert"
    ? INFO_ALERT_TYPE.test(text)
    : INFO_BANNER_TYPE.test(text);
}

// The names this file gives the Icon component's default export.
function getIconImports(source: ts.SourceFile): Set<string> {
  const names: Set<string> = new Set();

  for (const statement of source.statements) {
    if (
      ts.isImportDeclaration(statement) &&
      ts.isStringLiteral(statement.moduleSpecifier) &&
      statement.moduleSpecifier.text.endsWith(ICON_MODULE_SUFFIX) &&
      statement.importClause?.name
    ) {
      names.add(statement.importClause.name.text);
    }
  }

  return names;
}

function getAttribute(
  attributes: ts.JsxAttributes,
  name: string,
): ts.JsxAttribute | undefined {
  return attributes.properties.find(
    (attribute: ts.JsxAttributeLike): attribute is ts.JsxAttribute => {
      return ts.isJsxAttribute(attribute) && attribute.name.getText() === name;
    },
  );
}

// Whether `element` holds an <Icon> drawing the info glyph, at any depth.
function holdsInfoGlyph(
  element: ts.JsxElement,
  iconNames: Set<string>,
  source: ts.SourceFile,
): boolean {
  let found: boolean = false;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (found) {
      return;
    }

    if (
      (ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) &&
      iconNames.has(node.tagName.getText(source))
    ) {
      const icon: ts.JsxAttribute | undefined = getAttribute(
        node.attributes,
        "icon",
      );

      if (
        icon?.initializer &&
        INFO_GLYPH.test(icon.initializer.getText(source))
      ) {
        found = true;
        return;
      }
    }

    ts.forEachChild(node, visit);
  };

  for (const child of element.children) {
    visit(child);
  }

  return found;
}

/*
 * A plain element tinted like an info Alert that holds the info glyph: an
 * info banner built by hand. A class that can be the tint (one side of a
 * ternary) counts, as a type that can be INFO does for <Alert>.
 */
function isHandBuiltInfoBox(
  element: ts.JsxElement,
  iconNames: Set<string>,
  source: ts.SourceFile,
): boolean {
  if (
    iconNames.size === 0 ||
    !INTRINSIC_TAG.test(element.openingElement.tagName.getText(source))
  ) {
    return false;
  }

  const className: ts.JsxAttribute | undefined = getAttribute(
    element.openingElement.attributes,
    "className",
  );

  if (
    !className?.initializer ||
    !INFO_TINT_CLASS.test(className.initializer.getText(source))
  ) {
    return false;
  }

  return holdsInfoGlyph(element, iconNames, source);
}

function findInfoBanners(file: string, text: string): Array<InfoBanner> {
  const source: ts.SourceFile = ts.createSourceFile(
    file,
    text,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TSX,
  );
  const bannerNames: Map<string, BannerComponent> = getBannerImports(source);
  const iconNames: Set<string> = getIconImports(source);
  const banners: Array<InfoBanner> = [];

  if (bannerNames.size === 0 && iconNames.size === 0) {
    return banners;
  }

  const record: (
    node: ts.Node,
    opening: ts.JsxOpeningElement | ts.JsxSelfClosingElement,
    component: BannerComponent,
  ) => void = (
    node: ts.Node,
    opening: ts.JsxOpeningElement | ts.JsxSelfClosingElement,
    component: BannerComponent,
  ): void => {
    banners.push({
      file: file,
      line:
        source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1,
      component: component,
      shownWhen: getShownWhen(node),
      tag: opening.getText(source).replace(WHITESPACE, " ").slice(0, 160),
    });
  };

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    let opening: ts.JsxOpeningElement | ts.JsxSelfClosingElement | null = null;

    if (ts.isJsxSelfClosingElement(node)) {
      opening = node;
    } else if (ts.isJsxElement(node)) {
      opening = node.openingElement;
    }

    const component: BannerComponent | undefined = opening
      ? bannerNames.get(opening.tagName.getText(source))
      : undefined;

    if (opening && component && isInfo(component, opening.attributes, source)) {
      record(node, opening, component);
    } else if (
      ts.isJsxElement(node) &&
      isHandBuiltInfoBox(node, iconNames, source)
    ) {
      record(node, node.openingElement, "HandBuilt");
      // Everything inside it is the same banner.
      return;
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return banners;
}

function listPageFiles(directory: string): Array<string> {
  const files: Array<string> = [];

  if (!fs.existsSync(directory)) {
    return files;
  }

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const fullPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...listPageFiles(fullPath));
    } else if (entry.name.endsWith(".tsx")) {
      files.push(fullPath);
    }
  }

  return files;
}

function relative(file: string): string {
  return path.relative(FEATURE_SET_DIR, file).split(path.sep).join("/");
}

/*
 * Each app's master page too: the frame every page is drawn in. The Admin
 * Dashboard's opened every page on a purple <TopAlert> that said what the
 * dashboard was (#9041), unseen by a scan of the Pages alone.
 */
const MASTER_PAGE_FILES: Array<string> = APPS.flatMap(
  (app: string): Array<string> => {
    return listPageFiles(
      path.join(FEATURE_SET_DIR, app, "src", "Components", "MasterPage"),
    );
  },
);

const PAGE_FILES: Array<string> = [
  ...APPS.flatMap((app: string): Array<string> => {
    return listPageFiles(path.join(FEATURE_SET_DIR, app, "src", "Pages"));
  }),
  ...MASTER_PAGE_FILES,
];

const BANNERS: Array<InfoBanner> = PAGE_FILES.flatMap(
  (file: string): Array<InfoBanner> => {
    const text: string = fs.readFileSync(file, "utf8");

    const mightHoldABanner: boolean =
      MENTIONS_A_BANNER.test(text) ||
      (MENTIONS_INFO_GLYPH.test(text) && MENTIONS_INFO_TINT.test(text));

    return mightHoldABanner ? findInfoBanners(relative(file), text) : [];
  },
);

function describeBanner(banner: InfoBanner): string {
  return `${banner.file}:${banner.line} ${banner.tag}`;
}

function bannersIn(file: string): Array<InfoBanner> {
  return BANNERS.filter((banner: InfoBanner): boolean => {
    return banner.file === file;
  });
}

// A page module with the Alert component imported, wrapped around `body`.
function pageWith(body: string, imports?: string): string {
  return `
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
${imports || ""}
import React, { Fragment, FunctionComponent, ReactElement } from "react";

const Page: FunctionComponent<PageComponentProps> = (): ReactElement => {
${body}
};

export default Page;
`;
}

function shownWhenIn(text: string): Array<ShownWhen> {
  return findInfoBanners("Synthetic.tsx", text).map(
    (banner: InfoBanner): ShownWhen => {
      return banner.shownWhen;
    },
  );
}

describe("the rule, on small pages", () => {
  test("an info banner the page always renders is always on", () => {
    expect(
      shownWhenIn(
        pageWith(`
  return (
    <Fragment>
      <Alert type={AlertType.INFO} title="Good to know." />
      <Card title="Settings" />
    </Fragment>
  );`),
      ),
    ).toEqual(["always"]);
  });

  test("an <Alert> without a type is an info banner: INFO is its default", () => {
    expect(
      shownWhenIn(
        pageWith(`
  return <Alert title="Good to know." />;`),
      ),
    ).toEqual(["always"]);
  });

  test("an early return for loading or an error does not make the main render's banner conditional", () => {
    expect(
      shownWhenIn(
        pageWith(`
  if (isLoading) {
    return <PageLoader isVisible={true} />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  return (
    <Fragment>
      <Alert type={AlertType.INFO} strongTitle="Heads up" title="Always here." />
    </Fragment>
  );`),
      ),
    ).toEqual(["always"]);
  });

  test("a banner under &&, ||, ??, a ternary, an if, a switch or a loop is conditional", () => {
    expect(
      shownWhenIn(
        pageWith(`
  if (isEmpty) {
    return <Alert title="Nothing to show yet." />;
  }

  switch (mode) {
    case "read-only":
      return <Alert type={AlertType.INFO} title="Read-only." />;
    default:
      break;
  }

  for (const notice of notices) {
    rendered.push(<Alert title={notice} />);
  }

  return (
    <Fragment>
      {isOff && <Alert type={AlertType.INFO} title="Off." />}
      {isReady ? null : <Alert type={AlertType.INFO} title="Not ready." />}
      {isOn ? <Card /> : <Alert type={AlertType.INFO} title="Off." />}
      {customNotice || <Alert title="Default notice." />}
      {customNotice ?? <Alert title="Default notice." />}
      {scanToEdit && (
        <ModelFormModal footer={<Alert type={AlertType.INFO} title="Saving re-runs the scan." />} />
      )}
    </Fragment>
  );`),
      ),
    ).toEqual([
      // if, switch, for
      "condition",
      "condition",
      "condition",
      // &&, the two ternaries, ||, ??
      "condition",
      "condition",
      "condition",
      "condition",
      "condition",
      // a dialog's footer, while the dialog is open
      "condition",
    ]);
  });

  test("a banner in a callback or a lower-case helper is judged where that runs, not here", () => {
    expect(
      shownWhenIn(
        `
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";

const renderNotice = (): ReactElement => {
  return <Alert type={AlertType.INFO} title="Shown when the caller decides." />;
};

const NOTICE: ReactElement = <Alert title="A value, used somewhere." />;

const Page: FunctionComponent<PageComponentProps> = (): ReactElement => {
  return (
    <Fragment>
      {notices.map((notice: string): ReactElement => {
        return <Alert type={AlertType.INFO} title={notice} />;
      })}
      <ModelTable
        columns={[
          {
            getElement: (): ReactElement => {
              return <Alert title="In a cell." />;
            },
          },
        ]}
      />
    </Fragment>
  );
};
`,
      ),
    ).toEqual(["elsewhere", "elsewhere", "elsewhere", "elsewhere"]);
  });

  test("warnings, errors and successes are not info banners", () => {
    expect(
      shownWhenIn(
        pageWith(`
  return (
    <Fragment>
      <Alert type={AlertType.WARNING} title="Careful." />
      <Alert type={AlertType.DANGER} title="Broken." />
      <Alert type={AlertType.SUCCESS} title="Done." />
    </Fragment>
  );`),
      ),
    ).toEqual([]);
  });

  test("a type that can be INFO counts as INFO", () => {
    expect(
      shownWhenIn(
        pageWith(`
  return (
    <Alert type={isOnRoster ? AlertType.INFO : AlertType.DANGER} title="Roster." />
  );`),
      ),
    ).toEqual(["always"]);
  });

  test("the component is found by its import, under any name, and the Alert model is not it", () => {
    expect(
      shownWhenIn(`
import AlertBanner, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Alert from "Common/Models/DatabaseModels/Alert";

const Page: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const query: Query<Alert> = {};

  return (
    <Fragment>
      <CountModelSideMenuItem<Alert> modelType={Alert} />
      <AlertBanner type={AlertType.INFO} title="Renamed, still a banner." />
    </Fragment>
  );
};
`),
    ).toEqual(["always"]);
  });

  test("an info <AlertBanner> counts; a danger or warning one does not", () => {
    expect(
      shownWhenIn(`
import AlertBanner, {
  AlertBannerType,
} from "Common/UI/Components/AlertBanner/AlertBanner";

function Page(): ReactElement {
  return (
    <Fragment>
      <AlertBanner type={AlertBannerType.Info} title="Good to know." />
      <AlertBanner type={AlertBannerType.Danger} title="Node pressure." />
      <AlertBanner type={AlertBannerType.Warning} title="Careful." />
    </Fragment>
  );
}
`),
    ).toEqual(["always"]);
  });

  test("an info <TopAlert> counts, its type left out too; a danger or warning one does not", () => {
    expect(
      shownWhenIn(`
import TopAlert, { TopAlertType } from "Common/UI/Components/TopAlert/TopAlert";

const MasterPage: FunctionComponent<ComponentProps> = (): ReactElement => {
  return (
    <Fragment>
      <TopAlert title="This dashboard" description="is a dashboard." />
      <TopAlert alertType={TopAlertType.INFO} title="Good" description="to know." />
      <TopAlert alertType={TopAlertType.DANGER} title="Unpaid" description="invoices." />
      <TopAlert alertType={TopAlertType.WARNING} title="Careful" description="now." />
      {isOverdue && <TopAlert title="Overdue" description="invoices." />}
    </Fragment>
  );
};
`),
    ).toEqual(["always", "always", "condition"]);
  });

  test("a file without either component has nothing to judge", () => {
    expect(
      shownWhenIn(`
const Page: FunctionComponent<PageComponentProps> = (): ReactElement => {
  return <Alert title="Some other Alert." />;
};
`),
    ).toEqual([]);
  });
});

// A page module with the Icon component imported, wrapped around `body`.
function pageWithIcon(body: string): string {
  return `
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import React, { Fragment, FunctionComponent, ReactElement } from "react";

const Page: FunctionComponent<PageComponentProps> = (): ReactElement => {
${body}
};

export default Page;
`;
}

function bannersOf(text: string): Array<[BannerComponent, ShownWhen]> {
  return findInfoBanners("Synthetic.tsx", text).map(
    (banner: InfoBanner): [BannerComponent, ShownWhen] => {
      return [banner.component, banner.shownWhen];
    },
  );
}

describe("the rule, on info banners built by hand", () => {
  test("a blue box holding the info glyph is an info banner, and always on when the page always draws it", () => {
    // The box the Kubernetes Control Plane page opened on, every time.
    expect(
      bannersOf(
        pageWithIcon(`
  return (
    <Fragment>
      <div className="mb-5 flex items-start gap-3 p-4 bg-blue-50 border border-blue-200 rounded-xl">
        <div className="flex-shrink-0 mt-0.5">
          <Icon icon={IconProp.Info} className="h-5 w-5 text-blue-500" />
        </div>
        <p className="text-sm text-blue-800">Set a Helm value.</p>
      </div>
      <Tabs tabs={tabs} />
    </Fragment>
  );`),
      ),
    ).toEqual([["HandBuilt", "always"]]);
  });

  test("shown only when the list is empty, it is conditional", () => {
    // Ceph's Cluster Log page: the hint shows while no rows have arrived.
    expect(
      bannersOf(
        pageWithIcon(`
  return (
    <Fragment>
      {rows.length === 0 && !hasActiveFilters && (
        <div className="mb-5 flex items-start gap-3 p-4 bg-blue-50 border border-blue-200 rounded-xl">
          <Icon icon={IconProp.Info} className="h-5 w-5 text-blue-500" />
          <p>Nothing logged yet.</p>
        </div>
      )}
    </Fragment>
  );`),
      ),
    ).toEqual([["HandBuilt", "condition"]]);
  });

  test("the sky, indigo and cyan tints, an opacity variant, a template class and InformationCircle count too", () => {
    expect(
      bannersOf(
        pageWithIcon(`
  return (
    <Fragment>
      <div className="rounded-lg bg-sky-50 p-3"><Icon icon={IconProp.Info} /></div>
      <section className="rounded-xl border border-indigo-100 bg-indigo-50/60 px-4 py-3"><Icon icon={IconProp.InformationCircle} /></section>
      <div className={\`rounded p-2 \${spacing} bg-cyan-50\`}><span><Icon icon={IconProp.Info} /></span></div>
      <div className={isOn ? "bg-blue-50 p-2" : "bg-gray-50 p-2"}><Icon icon={IconProp.Info} /></div>
    </Fragment>
  );`),
      ),
    ).toEqual([
      ["HandBuilt", "always"],
      ["HandBuilt", "always"],
      ["HandBuilt", "always"],
      ["HandBuilt", "always"],
    ]);
  });

  test("a box inside an info box is the same banner, counted once", () => {
    expect(
      bannersOf(
        pageWithIcon(`
  return (
    <div className="bg-blue-50 p-4">
      <div className="bg-blue-50/50 rounded p-1">
        <Icon icon={IconProp.Info} />
      </div>
    </div>
  );`),
      ),
    ).toEqual([["HandBuilt", "always"]]);
  });

  test("a tinted icon tile, a grey or amber note and a hover tint are not info banners", () => {
    expect(
      bannersOf(
        pageWithIcon(`
  return (
    <Fragment>
      <div className="w-8 h-8 rounded-lg bg-blue-50 flex items-center justify-center">
        <Icon icon={IconProp.Kubernetes} className="h-4 w-4 text-blue-600" />
      </div>
      <div className="rounded-lg border border-gray-200 bg-gray-50/50 p-3">
        <Icon icon={IconProp.InformationCircle} />
        Flame graph: wider bars took longer.
      </div>
      <div className="rounded-lg border border-amber-200 bg-amber-50 px-4 py-3">
        <Icon icon={IconProp.Info} />
      </div>
      <button className="rounded bg-white hover:bg-blue-50">
        <Icon icon={IconProp.Info} />
      </button>
      <Card className="bg-blue-50">
        <Icon icon={IconProp.Info} />
      </Card>
    </Fragment>
  );`),
      ),
    ).toEqual([]);
  });

  test("the Icon is found by its import, under any name; without the import there is nothing to judge", () => {
    expect(
      bannersOf(`
import Glyph from "Common/UI/Components/Icon/Icon";

const Page: FunctionComponent<PageComponentProps> = (): ReactElement => {
  return (
    <div className="bg-blue-50 p-4">
      <Glyph icon={IconProp.Info} />
    </div>
  );
};
`),
    ).toEqual([["HandBuilt", "always"]]);

    expect(
      bannersOf(`
const Page: FunctionComponent<PageComponentProps> = (): ReactElement => {
  return (
    <div className="bg-blue-50 p-4">
      <Icon icon={IconProp.Info} />
    </div>
  );
};
`),
    ).toEqual([]);
  });

  test("a hand-built box in a callback or a lower-case helper is judged where that runs", () => {
    expect(
      bannersOf(`
import Icon from "Common/UI/Components/Icon/Icon";

const renderHint = (): ReactElement => {
  return (
    <div className="bg-blue-50 p-4"><Icon icon={IconProp.Info} /></div>
  );
};

const Page: FunctionComponent<PageComponentProps> = (): ReactElement => {
  return (
    <Fragment>
      {hints.map((hint: string): ReactElement => {
        return <div className="bg-blue-50 p-4"><Icon icon={IconProp.Info} />{hint}</div>;
      })}
    </Fragment>
  );
};
`),
    ).toEqual([
      ["HandBuilt", "elsewhere"],
      ["HandBuilt", "elsewhere"],
    ]);
  });
});

describe("every page of every app", () => {
  test("the scan reads the pages", () => {
    // About 1,100 Dashboard pages and 100 more in the other apps.
    expect(PAGE_FILES.length).toBeGreaterThan(1000);
    // And the frame each app draws its pages in.
    expect(MASTER_PAGE_FILES.map(relative)).toEqual(
      expect.arrayContaining([
        "AdminDashboard/src/Components/MasterPage/MasterPage.tsx",
        "Dashboard/src/Components/MasterPage/MasterPage.tsx",
        "StatusPage/src/Components/MasterPage/MasterPage.tsx",
      ]),
    );
    expect(BANNERS.length).toBeGreaterThan(10);
  });

  test("no page renders an info banner every time it renders", () => {
    const alwaysOn: Array<string> = BANNERS.filter(
      (banner: InfoBanner): boolean => {
        return banner.shownWhen === "always";
      },
    ).map(describeBanner);

    /*
     * Say it in the card's description instead, or show the banner only in
     * the case it is about: {isOff && <Alert … />}.
     */
    expect(alwaysOn).toEqual([]);
  });

  test("conditional notices stay: the scan sees them as conditional", () => {
    for (const file of [
      "Dashboard/src/Pages/Rum/View/Overview.tsx",
      "Dashboard/src/Pages/Inventory/View/Settings.tsx",
      "Dashboard/src/Pages/NetworkDevice/Discovery.tsx",
      "Dashboard/src/Pages/Slo/View/Monitors.tsx",
      "AdminDashboard/src/Pages/Projects/View/Support.tsx",
      // Hand-built: shown while the log is empty and unfiltered.
      "Dashboard/src/Pages/Ceph/View/ClusterLog.tsx",
    ]) {
      const banners: Array<InfoBanner> = bannersIn(file);

      expect({ file, found: banners.length > 0 }).toEqual({
        file,
        found: true,
      });

      for (const banner of banners) {
        expect({
          banner: describeBanner(banner),
          shownWhen: banner.shownWhen,
        }).toEqual({
          banner: describeBanner(banner),
          shownWhen: "condition",
        });
      }
    }
  });
});

describe("the four pages this rule came from", () => {
  test.each([
    "Dashboard/src/Pages/Rum/Settings/SessionReplay.tsx",
    "Dashboard/src/Pages/Rum/View/SessionReplaySettings.tsx",
    "Dashboard/src/Pages/Inventory/Archived.tsx",
    "Dashboard/src/Pages/Database/View/Settings.tsx",
  ])("%s has no info banner at all", (file: string): void => {
    const text: string = fs.readFileSync(
      path.join(FEATURE_SET_DIR, file),
      "utf8",
    );

    expect(findInfoBanners(file, text).map(describeBanner)).toEqual([]);
    expect(text).not.toContain("AlertType.INFO");
  });

  test("their banners' sentences are not on the pages any more", () => {
    const read: (file: string) => string = (file: string): string => {
      return stripComments(
        fs.readFileSync(
          path.join(FEATURE_SET_DIR, "Dashboard/src/Pages", file),
          "utf8",
        ),
      );
    };

    expect(read("Rum/Settings/SessionReplay.tsx")).not.toContain(
      "Looking for the installation test",
    );
    expect(read("Rum/View/SessionReplaySettings.tsx")).not.toContain(
      "Recording must also be allowed for the project",
    );
    expect(read("Inventory/Archived.tsx")).not.toContain(
      "These are hidden, not gone",
    );
    expect(read("Database/View/Settings.tsx")).not.toContain(
      "Which telemetry this covers.",
    );
  });
});

describe("the Kubernetes pages whose setup hints were hand-built banners", () => {
  const PAGES: Array<string> = [
    "Dashboard/src/Pages/Kubernetes/View/ControlPlane.tsx",
    "Dashboard/src/Pages/Kubernetes/View/ServiceMesh.tsx",
  ];

  test.each(PAGES)("%s has no info banner at all", (file: string): void => {
    const text: string = fs.readFileSync(
      path.join(FEATURE_SET_DIR, file),
      "utf8",
    );

    expect(findInfoBanners(file, text).map(describeBanner)).toEqual([]);
    expect(stripComments(text)).not.toMatch(INFO_TINT_CLASS);
    expect(stripComments(text)).not.toMatch(INFO_GLYPH);
  });

  test.each(PAGES)(
    "%s says how its metrics are collected in place of empty charts, not above them",
    (file: string): void => {
      const text: string = stripComments(
        fs.readFileSync(path.join(FEATURE_SET_DIR, file), "utf8"),
      );

      expect(text).toContain("<EmbeddedMetricCardGroup");
      expect(text).toContain("renderEmptyState=");
      expect(text).toContain("<KubernetesMetricsSetupEmptyState");
    },
  );

  test("their banners' sentences are not on the pages any more", () => {
    const controlPlane: string = stripComments(
      fs.readFileSync(path.join(FEATURE_SET_DIR, PAGES[0]!), "utf8"),
    );
    const serviceMesh: string = stripComments(
      fs.readFileSync(path.join(FEATURE_SET_DIR, PAGES[1]!), "utf8"),
    );

    expect(controlPlane).not.toContain("Control Plane Metrics Configuration");
    expect(controlPlane).not.toContain(
      "CoreDNS metrics are available on all clusters",
    );
    expect(serviceMesh).not.toContain("Service Mesh Metrics Configuration");
    expect(serviceMesh).not.toContain(
      "Select the tab matching your provider below",
    );
  });
});
