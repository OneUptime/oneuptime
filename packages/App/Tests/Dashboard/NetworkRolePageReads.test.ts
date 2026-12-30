import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Permission from "Common/Types/Permission";
import fs from "fs";
import path from "path";
import ts from "typescript";
import {
  EXCLUDED_COLUMN_NAMES,
  REPO_ROOT,
  SelectedColumnSite,
  collectSelectedColumnSites,
} from "./RelationSelectScan";

/*
 * A PERSON WITH A NETWORK ROLE ALONE OPENS EVERY PAGE OF NETWORK (#22103).
 *
 * Network Viewer, Member and Admin read Network's own records and no other
 * product's (Types/Product/ProductLevels). Its pages name other records all
 * the same: the status a site is in is one of the project's monitor
 * statuses, and the probe that polls a device is the project's. The server
 * refuses a page such a read, and the page shows an error in place of the
 * network. Nobody who builds the page sees it, because they own the project.
 *
 * So every record that a file of the Network pages reads is one the three
 * roles may read, with each column the file selects of it - or it is in
 * NOT_FOR_NETWORK_ROLES below, with what the page does for who may not.
 *
 * What the server reads for a page is asked for by the server's own test:
 * a_person_with_a_network_role_alone_opens_every_network_page
 * (rust/crates/ou-domain-core/tests/integration/network_pages_pg.rs).
 */

const NETWORK_ROLES: ReadonlyArray<Permission> = [
  Permission.NetworkViewer,
  Permission.NetworkMember,
  Permission.NetworkAdmin,
];

const DASHBOARD_SOURCES: string = path.join(
  REPO_ROOT,
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
);

const NETWORK_DIRECTORIES: ReadonlyArray<string> = ["Pages", "Components"]
  .flatMap((parent: string): Array<string> => {
    return fs
      .readdirSync(path.join(DASHBOARD_SOURCES, parent), {
        withFileTypes: true,
      })
      .filter((entry: fs.Dirent): boolean => {
        return entry.isDirectory() && entry.name.startsWith("Network");
      })
      .map((entry: fs.Dirent): string => {
        return path.join(DASHBOARD_SOURCES, parent, entry.name);
      });
  })
  .sort();

/*
 * What every member of a project holds beside their roles: a label, what a
 * monitor status is called and the project's own name are read with it.
 */
const HELD_BY_EVERY_MEMBER: ReadonlyArray<Permission> = [
  Permission.Public,
  Permission.CurrentUser,
  Permission.ProjectUser,
];

/*
 * The records of other products that a Network page reads and a Network role
 * may not, each with what the page does without it. A record added here is a
 * decision. A page that cannot be drawn without the record asks the server
 * for what it shows of it: with the roles on the record's own list, a team
 * that blocks one of them would lose the record everywhere (#22213,
 * LEVELS_ON_OTHER_TABLES in Common's ProductLevels.test.ts).
 */
const NOT_FOR_NETWORK_ROLES: Readonly<Record<string, string>> = {
  "DatabaseModels/Monitor":
    "A device's and a site's Monitors page says that it takes a role that reads monitors, a list of devices leaves their monitors out, and the server leaves the monitors out of what it says of a site.",
  "DatabaseModels/Probe":
    "Who may add a device is told what the project's probes are called, to pick the one that polls it (ProbeUtil.getProjectProbes), who only looks is told of none, and a device's own page shows its probe with the device.",
  "DatabaseModels/MonitorTemplate":
    "A template is picked by who may pick one (PermissionGate.canPickRelation); an import asks for none.",
  "DatabaseModels/IncidentSeverity":
    "Read to set up a new monitor, by who may create one.",
  "DatabaseModels/AlertSeverity":
    "Read to set up a new monitor, by who may create one, and offered in a site's settings, where the list stays empty and the project's most severe is used.",
  "DatabaseModels/Incident":
    "A device's menu leaves the number of open incidents out.",
  "DatabaseModels/Alert":
    "A device's menu leaves the number of open alerts out.",
  "DatabaseModels/ScheduledMaintenance":
    "A site's menu leaves the number of ongoing events out.",
  "DatabaseModels/GlobalProbeSnmpTrapReport":
    "Asked for only by who reads what a probe reports (PermissionGate.canReadColumn).",
  "AnalyticsModels/Log":
    "Network events are logs. A product's role reads its records and not its telemetry, which the Telemetry roles give.",
};

// The same for a column of a record that the Network roles do read.
const COLUMNS_NOT_FOR_NETWORK_ROLES: Readonly<Record<string, string>> = {
  "MonitorStatus.isOperationalState":
    "Read to set up new monitors, by who may create them: an import of devices offers no monitor template to who may not.",
  "MonitorStatus.isOfflineState":
    "Read to set up new monitors, by who may create them: an import of devices offers no monitor template to who may not.",
};

const SOURCE_FILE: RegExp = /\.tsx?$/;
const MODEL_IMPORT: RegExp =
  /Common\/Models\/(DatabaseModels|AnalyticsModels)\/(\w+)$/;

interface RecordRead {
  // The model's file: "DatabaseModels/MonitorStatus".
  model: string;
  // The file that reads it, from the Dashboard's sources.
  file: string;
}

function sourceFilesUnder(directory: string): Array<string> {
  return fs
    .readdirSync(directory, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const entryPath: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        return sourceFilesUnder(entryPath);
      }

      return SOURCE_FILE.test(entry.name) ? [entryPath] : [];
    });
}

/*
 * The records a file reads: each model it imports and hands on by its name
 * (`modelType: Probe`, `<ModelTable modelType={Incident}>`,
 * `dropdownModal: { type: Label }`). A model that is only a type, or only
 * made with `new` - for a gate to ask about, or to be filled in - reads
 * nothing.
 */
function recordsReadBy(filePath: string): Array<RecordRead> {
  const source: ts.SourceFile = ts.createSourceFile(
    filePath,
    fs.readFileSync(filePath, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    filePath.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  const models: Map<string, string> = new Map();
  const read: Set<string> = new Set();

  for (const statement of source.statements) {
    if (
      ts.isImportDeclaration(statement) &&
      ts.isStringLiteral(statement.moduleSpecifier) &&
      statement.importClause?.name
    ) {
      const model: RegExpMatchArray | null =
        statement.moduleSpecifier.text.match(MODEL_IMPORT);

      if (model) {
        models.set(statement.importClause.name.text, `${model[1]}/${model[2]}`);
      }
    }
  }

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isIdentifier(node) &&
      models.has(node.text) &&
      !ts.isImportClause(node.parent) &&
      !ts.isTypeNode(node.parent) &&
      !ts.isNewExpression(node.parent)
    ) {
      read.add(models.get(node.text)!);
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return Array.from(read).map((model: string): RecordRead => {
    return { model, file: path.relative(DASHBOARD_SOURCES, filePath) };
  });
}

interface ModelLists {
  read: ReadonlyArray<Permission>;
  columns: Readonly<Record<string, ReadonlyArray<Permission>>>;
}

const listsOfModels: Map<string, ModelLists> = new Map();

async function listsOf(model: string): Promise<ModelLists> {
  const known: ModelLists | undefined = listsOfModels.get(model);

  if (known) {
    return known;
  }

  const imported: { default: { new (): BaseModel | AnalyticsBaseModel } } =
    await import(`Common/Models/${model}`);
  const instance: BaseModel | AnalyticsBaseModel = new imported.default();
  const columns: Record<string, ReadonlyArray<Permission>> = {};

  for (const [column, lists] of Object.entries(
    instance.getColumnAccessControlForAllColumns(),
  )) {
    columns[column] = lists?.read || [];
  }

  const lists: ModelLists = {
    read: instance.getReadPermissions() || [],
    columns: columns,
  };

  listsOfModels.set(model, lists);

  return lists;
}

// Whether each of the three roles may read by this list.
function isReadByNetworkRoles(list: ReadonlyArray<Permission>): boolean {
  return NETWORK_ROLES.every((role: Permission): boolean => {
    return [role, ...HELD_BY_EVERY_MEMBER].some((held: Permission): boolean => {
      return list.includes(held);
    });
  });
}

const READS: ReadonlyArray<RecordRead> =
  NETWORK_DIRECTORIES.flatMap(sourceFilesUnder).flatMap(recordsReadBy);

describe("a person with a Network role alone", () => {
  test("the Network pages' reads are found", () => {
    const models: Set<string> = new Set(
      READS.map((read: RecordRead): string => {
        return read.model;
      }),
    );

    expect(
      NETWORK_DIRECTORIES.map((directory: string): string => {
        return path.relative(DASHBOARD_SOURCES, directory);
      }),
    ).toEqual(
      expect.arrayContaining([
        path.join("Components", "NetworkSite"),
        path.join("Pages", "NetworkDevice"),
        path.join("Pages", "NetworkSite"),
      ]),
    );
    expect(READS.length).toBeGreaterThan(150);
    // One read in each way a page names a record.
    expect(models).toContain("DatabaseModels/MonitorStatus");
    expect(models).toContain("DatabaseModels/NetworkDeviceNamingRule");
    expect(models).toContain("DatabaseModels/Label");
    expect(models).toContain("AnalyticsModels/Log");
    // Made with `new` for a gate, or only a type: no read.
    expect(models).not.toContain("DatabaseModels/NetworkTopologySuppression");
    expect(models).not.toContain("DatabaseModels/IncidentState");
  });

  test("reads every record a Network page reads, but the ones the page does without", async () => {
    const refused: Map<string, Array<string>> = new Map();

    for (const read of READS) {
      if (!isReadByNetworkRoles((await listsOf(read.model)).read)) {
        refused.set(read.model, [
          ...(refused.get(read.model) || []),
          read.file,
        ]);
      }
    }

    // Each that is not listed, with the files that read it.
    expect(
      Array.from(refused.entries()).filter(
        ([model]: [string, Array<string>]): boolean => {
          return !NOT_FOR_NETWORK_ROLES[model];
        },
      ),
    ).toEqual([]);

    // And none is listed that no page reads any more, or that the roles read.
    expect(Object.keys(NOT_FOR_NETWORK_ROLES).sort()).toEqual(
      Array.from(refused.keys()).sort(),
    );
  });

  test("reads every column a Network page selects of them", async () => {
    const selected: Array<SelectedColumnSite> = collectSelectedColumnSites([
      ...NETWORK_DIRECTORIES,
    ]);
    const refused: Map<string, Array<string>> = new Map();

    expect(selected.length).toBeGreaterThan(300);

    for (const site of selected) {
      const lists: ModelLists = await listsOf(
        `DatabaseModels/${site.modelName}`,
      );

      if (
        EXCLUDED_COLUMN_NAMES.includes(site.column) ||
        !isReadByNetworkRoles(lists.read) ||
        isReadByNetworkRoles(lists.columns[site.column] || [])
      ) {
        continue;
      }

      const column: string = `${site.modelName}.${site.column}`;

      refused.set(column, [
        ...(refused.get(column) || []),
        `${site.file}:${site.line}`,
      ]);
    }

    expect(
      Array.from(refused.entries()).filter(
        ([column]: [string, Array<string>]): boolean => {
          return !COLUMNS_NOT_FOR_NETWORK_ROLES[column];
        },
      ),
    ).toEqual([]);
    expect(Object.keys(COLUMNS_NOT_FOR_NETWORK_ROLES).sort()).toEqual(
      Array.from(refused.keys()).sort(),
    );
  });
});
