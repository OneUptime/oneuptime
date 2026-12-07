import DetectionRuleService from "../../../Services/DetectionRuleService";
import MonitorService from "../../../Services/MonitorService";
import SecurityHuntService from "../../../Services/SecurityHuntService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import DetectionRule from "../../../../Models/DatabaseModels/DetectionRule";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import SecurityHunt from "../../../../Models/DatabaseModels/SecurityHunt";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import PaymentRequiredException from "../../../../Types/Exception/PaymentRequiredException";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import {
  SecurityWatchlistReadersByKey,
  addSecurityWatchlistReader,
} from "../../../../Types/SecurityEvent/SecurityWatchlistReaders";
import {
  WATCHLIST_READING_HUNT_TEXT,
  WATCHLIST_READING_MONITOR_TEXT,
  WATCHLIST_READING_RULE_TEXT,
  WatchlistReadingHunt,
  WatchlistReadingMonitor,
  addHuntReaders,
  addMonitorReaders,
  addRuleReaders,
} from "../../../../Utils/SecurityEvent/SecurityWatchlistReaderMatch";
import { WatchlistReadingRule } from "../../../../Utils/SecurityEvent/Sigma/SigmaWatchlists";

/*
 * WHAT READS EACH OF A PROJECT'S WATCHLISTS, DECIDED WITH QUERIES (#12433).
 *
 * The Watchlists list (Read By) and a list's page (About This List) say
 * which detection rules, Security Events monitors and hunts read each
 * list. Both pages read every rule with its YAML, every Security Events
 * monitor with its steps and every hunt with its search - the first 10,000
 * of each, by name - to match them in the browser.
 *
 * Now only the records that may read a list are read - a rule whose YAML
 * writes `|expand`, a monitor whose steps hold a filter's "watchlist", a
 * hunt whose search holds a `%` (SecurityWatchlistReaderMatch: a candidate,
 * never a reader) - by name, a page at a time, under the reader's own
 * permissions, and matched as the pages matched them. Only each reader's
 * kind, id and name leave the server.
 *
 * As on the pages, the rules are the lists' own business: a reader who may
 * not read them is refused, and the pages say the readers are not known.
 * Monitors and hunts the reader may not read - their role, or their plan -
 * are left out.
 */

// The most candidates read at once.
export const WATCHLIST_READERS_PAGE_SIZE: number = 500;

type ReadPage<TModel> = (skip: number) => Promise<Array<TModel>>;

export default class SecurityWatchlistReadersQuery {
  @CaptureSpan()
  public static async findReaders(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<SecurityWatchlistReadersByKey> {
    const readersByKey: SecurityWatchlistReadersByKey = new Map();

    await this.forEachPage<DetectionRule>(
      (skip: number): Promise<Array<DetectionRule>> => {
        return this.findRules({ ...data, skip });
      },
      (rules: Array<DetectionRule>): void => {
        addRuleReaders(
          readersByKey,
          rules.map((rule: DetectionRule): WatchlistReadingRule => {
            return {
              id: rule.id?.toString() || "",
              name: rule.name || "",
              sigmaRuleYaml: rule.sigmaRuleYaml,
            };
          }),
        );
      },
    );

    const monitorReaders: SecurityWatchlistReadersByKey | null =
      await this.unlessRefused(async () => {
        const found: SecurityWatchlistReadersByKey = new Map();

        await this.forEachPage<Monitor>(
          (skip: number): Promise<Array<Monitor>> => {
            return this.findMonitors({ ...data, skip });
          },
          (monitors: Array<Monitor>): void => {
            addMonitorReaders(
              found,
              monitors.map((monitor: Monitor): WatchlistReadingMonitor => {
                return {
                  id: monitor.id?.toString() || "",
                  name: monitor.name || "",
                  monitorSteps: monitor.monitorSteps,
                };
              }),
            );
          },
        );

        return found;
      });

    const huntReaders: SecurityWatchlistReadersByKey | null =
      await this.unlessRefused(async () => {
        const found: SecurityWatchlistReadersByKey = new Map();

        await this.forEachPage<SecurityHunt>(
          (skip: number): Promise<Array<SecurityHunt>> => {
            return this.findHunts({ ...data, skip });
          },
          (hunts: Array<SecurityHunt>): void => {
            addHuntReaders(
              found,
              hunts.map((hunt: SecurityHunt): WatchlistReadingHunt => {
                return {
                  id: hunt.id?.toString() || "",
                  name: hunt.name || "",
                  searchQuery: hunt.searchQuery,
                };
              }),
            );
          },
        );

        return found;
      });

    // A list's readers: its rules, then its monitors, then its hunts.
    for (const found of [monitorReaders, huntReaders]) {
      if (!found) {
        continue;
      }

      for (const [key, readers] of found) {
        for (const reader of readers) {
          addSecurityWatchlistReader(readersByKey, key, reader);
        }
      }
    }

    return readersByKey;
  }

  // The project's rules whose YAML writes the modifier, by name.
  private static async findRules(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    skip: number;
  }): Promise<Array<DetectionRule>> {
    return await DetectionRuleService.findBy({
      query: {
        projectId: data.projectId,
        sigmaRuleYaml: QueryHelper.textContainsAnyOf([
          WATCHLIST_READING_RULE_TEXT,
        ]),
      } as never,
      select: {
        _id: true,
        name: true,
        sigmaRuleYaml: true,
      },
      // By name, as the pages read them; the id keeps pages from overlapping.
      sort: {
        name: SortOrder.Ascending,
        _id: SortOrder.Ascending,
      } as never,
      limit: WATCHLIST_READERS_PAGE_SIZE,
      skip: data.skip,
      props: data.props,
    });
  }

  // The project's Security Events monitors whose steps hold a filter's list, by name.
  private static async findMonitors(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    skip: number;
  }): Promise<Array<Monitor>> {
    return await MonitorService.findBy({
      query: {
        projectId: data.projectId,
        monitorType: MonitorType.SecurityEvents,
        monitorSteps: QueryHelper.textContainsAnyOf([
          WATCHLIST_READING_MONITOR_TEXT,
        ]),
      } as never,
      select: {
        _id: true,
        name: true,
        monitorSteps: true,
      },
      sort: {
        name: SortOrder.Ascending,
        _id: SortOrder.Ascending,
      } as never,
      limit: WATCHLIST_READERS_PAGE_SIZE,
      skip: data.skip,
      props: data.props,
    });
  }

  // The project's hunts whose search holds a list's mark, by name.
  private static async findHunts(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    skip: number;
  }): Promise<Array<SecurityHunt>> {
    return await SecurityHuntService.findBy({
      query: {
        projectId: data.projectId,
        searchQuery: QueryHelper.textContainsAnyOf([
          WATCHLIST_READING_HUNT_TEXT,
        ]),
      } as never,
      select: {
        _id: true,
        name: true,
        searchQuery: true,
      },
      sort: {
        name: SortOrder.Ascending,
        _id: SortOrder.Ascending,
      } as never,
      limit: WATCHLIST_READERS_PAGE_SIZE,
      skip: data.skip,
      props: data.props,
    });
  }

  // Every page of a read, each handed on as it is read.
  private static async forEachPage<TModel>(
    readPage: ReadPage<TModel>,
    onPage: (page: Array<TModel>) => void,
  ): Promise<void> {
    for (let skip: number = 0; ; skip += WATCHLIST_READERS_PAGE_SIZE) {
      const page: Array<TModel> = await readPage(skip);

      onPage(page);

      if (page.length < WATCHLIST_READERS_PAGE_SIZE) {
        return;
      }
    }
  }

  /*
   * What a read found, or null when the reader may not read those records:
   * their role does not let them (NotAuthorizedException), or their plan
   * (PaymentRequiredException). Anything else is the answer's.
   */
  private static async unlessRefused<T>(
    read: () => Promise<T>,
  ): Promise<T | null> {
    try {
      return await read();
    } catch (error) {
      if (
        error instanceof NotAuthorizedException ||
        error instanceof PaymentRequiredException
      ) {
        return null;
      }

      throw error;
    }
  }
}
