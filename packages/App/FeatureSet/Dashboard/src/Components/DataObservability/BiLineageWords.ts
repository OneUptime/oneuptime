import {
  DataBiLineageProblem,
  DataBiLineageSource,
  DataBiLineageSummary,
} from "Common/Types/DataObservability/DataBiLineage";
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import { errorInSentence } from "Common/UI/Utils/ErrorInSentence";

/*
 * WHY A BI TOOL'S DASHBOARDS ARE, OR ARE NOT, TIED TO WATCHED TABLES, IN
 * WORDS (#9507).
 *
 * Each read keeps a lineage summary on the tool (DataBiLineageSummary):
 * the tables its dashboards read and how many matched, the data sources
 * behind them, and what keeps the rest off a table, worst first. These say
 * it: one line under Tables Matched, the steps the Tables Matched dialog
 * lists - what is wrong, and what to do about it - and each data source's
 * standing. Power BI's own words (its tenant settings, where they are) are
 * values, so every language names them as Power BI's admin portal does.
 */

// Power BI's tenant settings, and where they are, as its admin portal names them.
export const POWER_BI_DETAILED_METADATA_SETTING: string =
  "Enhance admin APIs responses with detailed metadata";
export const POWER_BI_EXPRESSIONS_SETTING: string =
  "Enhance admin APIs responses with DAX and mashup expressions";
export const POWER_BI_SETTINGS_PLACE: string =
  "Tenant settings > Admin API settings";
// What lets a service principal call Power BI's read-only admin APIs, a dataflow's export among them.
export const POWER_BI_READ_ONLY_ADMIN_APIS_SETTING: string =
  "Service principals can access read-only admin APIs";

// A fixed sentence in the reader's language, or in English when it has none.
function translated(translator: Translator, text: string): string {
  return translator.translateText(text) || text;
}

const NO_DATABASES: string = translationKey("No database connected yet");
const NO_TABLES: string = translationKey("Power BI sent no tables");
const NO_QUERIES: string = translationKey("Power BI sent no table queries");
const DATABASES_NOT_CONNECTED: PluralTemplate = {
  one: "{{count}} database not connected",
  other: "{{count}} databases not connected",
};
const TABLES_NOT_WATCHED: PluralTemplate = {
  one: "{{count}} table not watched",
  other: "{{count}} tables not watched",
};
const ENTITY_SETS_UNKNOWN: PluralTemplate = {
  one: "{{count}} Dataverse table not matched yet",
  other: "{{count}} Dataverse tables not matched yet",
};
const DATAFLOWS_UNREAD: PluralTemplate = {
  one: "{{count}} dataset on an unread dataflow",
  other: "{{count}} datasets on unread dataflows",
};
const DATAFLOWS_PENDING: string = translationKey(
  "Reading the datasets' dataflows",
);
const NOT_DESCRIBED: PluralTemplate = {
  one: "{{count}} dataset Power BI cannot describe",
  other: "{{count}} datasets Power BI cannot describe",
};
const NOT_DATABASES: string = translationKey(
  "Some data comes from files and web pages",
);

export interface BiLineageStep {
  title: string;
  text: string;
}

function databasesNotConnected(summary: DataBiLineageSummary): number {
  return summary.sources.filter((source: DataBiLineageSource): boolean => {
    return Boolean(source.engine) && !source.dataStoreId;
  }).length;
}

/*
 * Tables named by a Dataverse entity set their environment keeps no name
 * of yet (#9696): a summary kept before they were told apart has none.
 */
function unknownEntitySets(summary: DataBiLineageSummary): Array<string> {
  return summary.unknownEntitySets || [];
}

// Datasets on a dataflow whose tables could not be read (#9551).
function datasetsOnUnreadDataflows(summary: DataBiLineageSummary): number {
  return summary.datasets?.withUnreadDataflows || 0;
}

/*
 * Datasets on dataflows still being read, within Power BI's limit; a
 * summary kept before they were counted said only that datasets read
 * dataflows, which the next read reads through.
 */
function datasetsOnPendingDataflows(summary: DataBiLineageSummary): number {
  return (
    summary.datasets?.withPendingDataflows ||
    summary.datasets?.readingDataflows ||
    0
  );
}

// The line under Tables Matched: the first thing keeping dashboards off their tables; null when nothing does.
export function getBiLineageReason(
  translator: Translator,
  summary: DataBiLineageSummary,
): string | null {
  const problem: DataBiLineageProblem | undefined = summary.problems[0];

  switch (problem) {
    case DataBiLineageProblem.NoDatabases:
      return translated(translator, NO_DATABASES);
    case DataBiLineageProblem.NoTablesFromTool:
      return translated(translator, NO_TABLES);
    case DataBiLineageProblem.NoQueriesFromTool:
      return translated(translator, NO_QUERIES);
    case DataBiLineageProblem.DatabasesNotConnected:
      return translator.translatePlural(
        DATABASES_NOT_CONNECTED,
        databasesNotConnected(summary),
      );
    case DataBiLineageProblem.TablesNotWatched:
      return translator.translatePlural(
        TABLES_NOT_WATCHED,
        summary.unwatchedTables.length,
      );
    case DataBiLineageProblem.EntitySetsUnknown:
      return translator.translatePlural(
        ENTITY_SETS_UNKNOWN,
        unknownEntitySets(summary).length,
      );
    case DataBiLineageProblem.Dataflows:
      return datasetsOnUnreadDataflows(summary) > 0
        ? translator.translatePlural(
            DATAFLOWS_UNREAD,
            datasetsOnUnreadDataflows(summary),
          )
        : translated(translator, DATAFLOWS_PENDING);
    case DataBiLineageProblem.SchemaErrors:
      return translator.translatePlural(
        NOT_DESCRIBED,
        summary.datasets?.withSchemaError || 0,
      );
    case DataBiLineageProblem.NotDatabases:
      return translated(translator, NOT_DATABASES);
    default:
      return null;
  }
}

const STEP_TITLES: Readonly<Record<DataBiLineageProblem, string>> = {
  [DataBiLineageProblem.NoDatabases]: translationKey("Connect Your Databases"),
  [DataBiLineageProblem.NoTablesFromTool]: translationKey(
    "Let Power BI Describe Its Tables",
  ),
  [DataBiLineageProblem.NoQueriesFromTool]: translationKey(
    "Let Power BI Share Its Queries",
  ),
  [DataBiLineageProblem.DatabasesNotConnected]: translationKey(
    "Connect the Databases Your Dashboards Read",
  ),
  [DataBiLineageProblem.TablesNotWatched]: translationKey(
    "Watch the Tables Your Dashboards Read",
  ),
  [DataBiLineageProblem.EntitySetsUnknown]: translationKey(
    "Dataverse Tables Named by Entity Set",
  ),
  [DataBiLineageProblem.Dataflows]: translationKey("Data From Dataflows"),
  [DataBiLineageProblem.SchemaErrors]: translationKey(
    "Datasets Power BI Cannot Describe",
  ),
  [DataBiLineageProblem.NotDatabases]: translationKey(
    "Data From Files and Web Pages",
  ),
};

const NO_DATABASES_TEXT: string = translationKey(
  "No database is connected to OneUptime yet, so there is no table to tie a dashboard to. Connect the databases your dashboards read, listed below.",
);
const NO_TABLES_TEXT: PluralTemplate = {
  one: "Power BI described {{count}} dataset without its tables. In Power BI's admin portal, under {{place}}, turn on {{detailedMetadata}} and {{expressions}} for the security group that holds this service principal. Power BI then describes a dataset's tables once it is refreshed or republished, and the next read matches them.",
  other:
    "Power BI described {{count}} datasets without their tables. In Power BI's admin portal, under {{place}}, turn on {{detailedMetadata}} and {{expressions}} for the security group that holds this service principal. Power BI then describes a dataset's tables once it is refreshed or republished, and the next read matches them.",
};
const NO_QUERIES_TEXT: string = translationKey(
  "Power BI named the datasets' tables but not the queries that load them, so OneUptime cannot tell which database tables they read. In Power BI's admin portal, under {{place}}, turn on {{expressions}}.",
);
const DATABASES_NOT_CONNECTED_TEXT: PluralTemplate = {
  one: "{{count}} database your dashboards read is not connected to OneUptime. Connect it below: its tables are matched at the first read after they are collected.",
  other:
    "{{count}} databases your dashboards read are not connected to OneUptime. Connect them below: their tables are matched at the first read after they are collected.",
};
/*
 * A Dataverse environment watches its core and own custom tables only, so a
 * dashboard on a Dynamics 365 table (msdyn_workorder) lands here until the
 * table is named on the environment's Settings page (#12552).
 */
const TABLES_NOT_WATCHED_TEXT: string = translationKey(
  "These tables are in databases OneUptime watches, but are not watched: {{tables}}. They may be left out of the database's scan, or not collected yet. A Dataverse table is watched once it is named on its database's Settings.",
);
const ENTITY_SETS_UNKNOWN_TEXT: PluralTemplate = {
  one: "Power BI names {{count}} Dataverse table by its entity set ({{tables}}), and the environment it is in keeps no entity set names yet. Each collection of an environment keeps them, and the next read matches the table. If a probe collects the environment, update the probe: an older one does not send them.",
  other:
    "Power BI names {{count}} Dataverse tables by their entity set ({{tables}}), and the environments they are in keep no entity set names yet. Each collection of an environment keeps them, and the next read matches the tables. If a probe collects an environment, update the probe: an older one does not send them.",
};
const DATAFLOWS_UNREAD_TEXT: PluralTemplate = {
  one: "{{count}} dataset reads a Power BI dataflow whose tables OneUptime could not read: {{reason}} OneUptime reads a dataflow's definition through Power BI's admin API, which the service principal may call while {{setting}} is on for its security group, under {{place}}.",
  other:
    "{{count}} datasets read Power BI dataflows whose tables OneUptime could not read: {{reason}} OneUptime reads a dataflow's definition through Power BI's admin API, which the service principal may call while {{setting}} is on for its security group, under {{place}}.",
};
const DATAFLOWS_PENDING_TEXT: PluralTemplate = {
  one: "{{count}} dataset reads Power BI dataflows whose definitions OneUptime is still reading. It reads a few at a time, within Power BI's limit of 200 an hour, and matches their tables as it reads them.",
  other:
    "{{count}} datasets read Power BI dataflows whose definitions OneUptime is still reading. It reads a few at a time, within Power BI's limit of 200 an hour, and matches their tables as it reads them.",
};
const SCHEMA_ERRORS_TEXT: PluralTemplate = {
  one: "Power BI could not describe {{count}} dataset, and said: {{error}} It does not describe real-time datasets, datasets on a live connection to Analysis Services, Excel workbooks, or datasets over 1 GB on shared capacity.",
  other:
    "Power BI could not describe {{count}} datasets, and said: {{error}} It does not describe real-time datasets, datasets on a live connection to Analysis Services, Excel workbooks, or datasets over 1 GB on shared capacity.",
};
const NOT_DATABASES_TEXT: string = translationKey(
  "Some dashboards read files, SharePoint, web pages or other sources that are not database tables, so there is no table to tie them to. The Lineage Map draws them with the data sources Power BI names.",
);

// A problem as a step: what is wrong, and what to do about it.
export function getBiLineageStep(
  translator: Translator,
  problem: DataBiLineageProblem,
  summary: DataBiLineageSummary,
): BiLineageStep {
  const title: string = translated(translator, STEP_TITLES[problem]);
  const settings: Record<string, string> = {
    place: POWER_BI_SETTINGS_PLACE,
    detailedMetadata: POWER_BI_DETAILED_METADATA_SETTING,
    expressions: POWER_BI_EXPRESSIONS_SETTING,
  };

  switch (problem) {
    case DataBiLineageProblem.NoDatabases:
      return { title, text: translated(translator, NO_DATABASES_TEXT) };
    case DataBiLineageProblem.NoTablesFromTool:
      return {
        title,
        text: translator.translatePlural(
          NO_TABLES_TEXT,
          summary.datasets?.count || 0,
          settings,
        ),
      };
    case DataBiLineageProblem.NoQueriesFromTool:
      return {
        title,
        text: translator.translateTemplate(NO_QUERIES_TEXT, settings),
      };
    case DataBiLineageProblem.DatabasesNotConnected:
      return {
        title,
        text: translator.translatePlural(
          DATABASES_NOT_CONNECTED_TEXT,
          databasesNotConnected(summary),
        ),
      };
    case DataBiLineageProblem.TablesNotWatched:
      return {
        title,
        text: translator.translateTemplate(TABLES_NOT_WATCHED_TEXT, {
          tables: summary.unwatchedTables.join(", "),
        }),
      };
    case DataBiLineageProblem.EntitySetsUnknown:
      return {
        title,
        text: translator.translatePlural(
          ENTITY_SETS_UNKNOWN_TEXT,
          unknownEntitySets(summary).length,
          { tables: unknownEntitySets(summary).join(", ") },
        ),
      };
    case DataBiLineageProblem.Dataflows:
      return datasetsOnUnreadDataflows(summary) > 0
        ? {
            title,
            text: translator.translatePlural(
              DATAFLOWS_UNREAD_TEXT,
              datasetsOnUnreadDataflows(summary),
              {
                reason: summary.datasets?.dataflowError || "",
                setting: POWER_BI_READ_ONLY_ADMIN_APIS_SETTING,
                place: POWER_BI_SETTINGS_PLACE,
              },
            ),
          }
        : {
            title,
            text: translator.translatePlural(
              DATAFLOWS_PENDING_TEXT,
              datasetsOnPendingDataflows(summary),
            ),
          };
    case DataBiLineageProblem.SchemaErrors:
      return {
        title,
        text: translator.translatePlural(
          SCHEMA_ERRORS_TEXT,
          summary.datasets?.withSchemaError || 0,
          {
            // What Power BI said, put in the sentence as every error is (#7307).
            error: errorInSentence(summary.datasets?.schemaError),
          },
        ),
      };
    default:
      return { title, text: translated(translator, NOT_DATABASES_TEXT) };
  }
}

const DASHBOARDS_READ: PluralTemplate = {
  one: "{{count}} dashboard read",
  other: "{{count}} dashboards read",
};
const ON_DATASETS: PluralTemplate = {
  one: "built on {{count}} dataset",
  other: "built on {{count}} datasets",
};
const TABLES_WATCHED: PluralTemplate = {
  one: "{{matched}} of {{count}} table watched",
  other: "{{matched}} of {{count}} tables watched",
};
const NO_TABLES_READ: string = translationKey("no database tables read");

// What the read found, in a line: "783 dashboards read · built on 59 datasets · 0 of 12 tables watched".
export function getBiLineageFacts(
  translator: Translator,
  summary: DataBiLineageSummary,
): Array<string> {
  return [
    translator.translatePlural(DASHBOARDS_READ, summary.dashboardCount),
    ...(summary.datasets
      ? [translator.translatePlural(ON_DATASETS, summary.datasets.count)]
      : []),
    summary.tableCount > 0
      ? translator.translatePlural(TABLES_WATCHED, summary.tableCount, {
          matched: translator.formatNumber(summary.matchedTableCount),
        })
      : translated(translator, NO_TABLES_READ),
  ];
}

export enum BiSourceStanding {
  Watched = "Watched",
  NotConnected = "NotConnected",
  Elsewhere = "Elsewhere",
}

/*
 * A key of its own (#9658): the bare "Watched" is the session replay
 * audit's column of time spent watching a replay, worded as watching time
 * in every language ("Durée de visionnage", "مدة المشاهدة"). A source
 * OneUptime watches is worded as each language's Tables Watched.
 */
const WATCHED: string = translationKey("Watched by OneUptime");
const NOT_CONNECTED: string = translationKey("Not connected");
const NOT_WATCHABLE: string = translationKey("Not a database OneUptime reads");
const DATASETS: PluralTemplate = {
  one: "{{count}} dataset",
  other: "{{count}} datasets",
};
const DASHBOARDS: PluralTemplate = {
  one: "{{count}} dashboard",
  other: "{{count}} dashboards",
};

// Whether OneUptime watches a source, can, or cannot: and in words.
export function getBiSourceStanding(
  translator: Translator,
  source: DataBiLineageSource,
): { standing: BiSourceStanding; text: string } {
  if (source.dataStoreId) {
    return {
      standing: BiSourceStanding.Watched,
      text: translated(translator, WATCHED),
    };
  }

  if (source.engine) {
    return {
      standing: BiSourceStanding.NotConnected,
      text: translated(translator, NOT_CONNECTED),
    };
  }

  return {
    standing: BiSourceStanding.Elsewhere,
    text: translated(translator, NOT_WATCHABLE),
  };
}

// What reads a source, and how many of its tables are watched: "12 datasets · 3 of 5 tables watched".
export function getBiSourceFacts(
  translator: Translator,
  summary: DataBiLineageSummary,
  source: DataBiLineageSource,
): Array<string> {
  return [
    translator.translatePlural(
      summary.datasets ? DATASETS : DASHBOARDS,
      source.readerCount,
    ),
    ...(source.tableCount > 0
      ? [
          translator.translatePlural(TABLES_WATCHED, source.tableCount, {
            matched: translator.formatNumber(source.matchedTableCount),
          }),
        ]
      : []),
  ];
}
