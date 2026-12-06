import { AdminDashboardEnterprisePluginKey } from "../../Enterprise/EnterprisePlugins";
import {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { TelemetryIngestLossReason } from "Common/Types/Telemetry/TelemetryIngestLossReason";

/*
 * WHERE A FINDING'S TITLE TAKES THE ADMIN (#12785).
 *
 * Each finding names the page it is fixed on (adminPath), and its title
 * links there. Three of those pages draw the Enterprise Edition's live
 * dashboards: PostgreSQL, Valkey and Background Queues. The Community
 * Edition shows an upsell in their place, so a title that linked one
 * offered a license where the admin looked for what was wrong.
 *
 * Two of them now draw, on every edition, what some findings need: the
 * PostgreSQL page its lock waits, the Background Queues page why jobs
 * failed. Where the Enterprise Edition's dashboard is not drawn, a title
 * links one of these pages only for the findings it draws, whose fixes
 * name what to read there; every other finding's title is no link, and
 * its words, fix and guide say the rest. Where the dashboard is drawn,
 * every title links its page, as it did.
 */

// The plugins that draw the dashboards of these pages.
export type EnterpriseHealthPagePlugin = Extract<
  AdminDashboardEnterprisePluginKey,
  "HealthPostgres" | "HealthRedis" | "HealthQueues"
>;

export interface EnterpriseHealthPage {
  path: string;
  // The plugin that draws the page's dashboard: absent on the Community Edition.
  plugin: EnterpriseHealthPagePlugin;
  // The findings the page draws on every edition: a catalogue ID, or a finding's own.
  drawnOnEveryEdition: ReadonlyArray<string>;
}

export const ENTERPRISE_HEALTH_PAGES: ReadonlyArray<EnterpriseHealthPage> = [
  {
    path: INSTALLATION_HEALTH_ADMIN_PATHS.postgres,
    plugin: "HealthPostgres",
    // Under Lock waits.
    drawnOnEveryEdition: [
      InstallationHealthFindingId.PostgresBlockedQueries,
      `${InstallationHealthFindingId.TelemetryLost}-${TelemetryIngestLossReason.ScrubRulesUnreadable}`,
    ],
  },
  {
    path: INSTALLATION_HEALTH_ADMIN_PATHS.redis,
    plugin: "HealthRedis",
    drawnOnEveryEdition: [],
  },
  {
    path: INSTALLATION_HEALTH_ADMIN_PATHS.queues,
    plugin: "HealthQueues",
    // Under Why jobs failed.
    drawnOnEveryEdition: [
      InstallationHealthFindingId.QueueBacklog,
      `${InstallationHealthFindingId.TelemetryLost}-${TelemetryIngestLossReason.BodyExpired}`,
    ],
  },
];

// Whether a finding is the one named, or one of its kind ("queue-backlog-<queue>").
const isFindingOf: (findingId: string, id: string) => boolean = (
  findingId: string,
  id: string,
): boolean => {
  return findingId === id || findingId.startsWith(`${id}-`);
};

/*
 * The page a finding's title links: its adminPath, unless the page draws
 * an upsell in place of anything about it. isPluginShown says whether a
 * page draws its Enterprise plugin (isEnterprisePluginShown).
 */
export const getFindingLinkPath: (data: {
  finding: Pick<InstallationHealthFinding, "id" | "adminPath">;
  isPluginShown: (plugin: EnterpriseHealthPagePlugin) => boolean;
}) => string | null = (data: {
  finding: Pick<InstallationHealthFinding, "id" | "adminPath">;
  isPluginShown: (plugin: EnterpriseHealthPagePlugin) => boolean;
}): string | null => {
  const adminPath: string | null = data.finding.adminPath;

  if (!adminPath) {
    return null;
  }

  const page: EnterpriseHealthPage | undefined = ENTERPRISE_HEALTH_PAGES.find(
    (candidate: EnterpriseHealthPage): boolean => {
      return candidate.path === adminPath;
    },
  );

  if (!page || data.isPluginShown(page.plugin)) {
    return adminPath;
  }

  return page.drawnOnEveryEdition.some((id: string): boolean => {
    return isFindingOf(data.finding.id, id);
  })
    ? adminPath
    : null;
};
