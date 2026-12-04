import ReadReplicaRouting from "../../Infrastructure/Postgres/ReadReplicaRouting";
import CloudAppRevisionService from "../../Services/CloudAppRevisionService";
import CloudAppService from "../../Services/CloudAppService";
import CloudResourceInstanceService from "../../Services/CloudResourceInstanceService";
import CloudResourceService from "../../Services/CloudResourceService";
import Query from "../../Types/Database/Query";
import CloudApp from "../../../Models/DatabaseModels/CloudApp";
import CloudAppRevision from "../../../Models/DatabaseModels/CloudAppRevision";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import CloudResourceInstance from "../../../Models/DatabaseModels/CloudResourceInstance";
import { DatabaseBaseModelType } from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import GreaterThan from "../../../Types/BaseDatabase/GreaterThan";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import {
  AppPlatformsEnvironmentGroup,
  AppPlatformsSummary,
  AppPlatformsSummaryWindows,
  countAppPlatformsEnvironmentGroups,
  summarizeAppPlatformsEnvironments,
} from "../../../Types/Cloud/AppPlatformsSummary";
import {
  CloudEnvironmentStatus,
  buildCloudEnvironmentStatusQuery,
} from "../../../Types/Cloud/CloudEnvironmentStatus";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import { CloudResourceKind } from "../../../Types/Cloud/CloudResourceKind";
import {
  CountByGroupResult,
  CountByGroupRow,
  CountByGroupValue,
} from "../../../Types/Database/CountByGroup";
import OneUptimeDate from "../../../Types/Date";
import PositiveNumber from "../../../Types/PositiveNumber";

// Read from the read replica, where a read of the table may be.
interface ReadReplicaOption {
  useReadReplica?: boolean | undefined;
}

// The environments' columns the grouped count groups them by.
export const APP_PLATFORMS_ENVIRONMENT_GROUP_BY: Array<string> = [
  "cloudProvider",
  "otelCollectorStatus",
];

/*
 * APP PLATFORMS AT A GLANCE, COUNTED ON THE SERVER (#12437).
 *
 * What the strip on App Platforms' Overview draws, read as the caller may
 * read it - each count through its table's service with the caller's own
 * props: their project, their permissions, the labels they are kept to -
 * in six reads of the database, side by side:
 *
 *   - the environments by cloud and by whether they report, in one grouped
 *     count (DatabaseService.countByGroup);
 *   - those never heard from (CloudEnvironmentStatus.Waiting): "never seen"
 *     is no value a count groups by;
 *   - the instances heard from in the live window;
 *   - the environments' apps, those of them heard from in the live window,
 *     and their deploys in the deploys' window.
 *
 * An app and a deploy are counted through the environment they run in -
 * `cloudResource: { isArchived: false, ... }`, which the database joins -
 * so an archived environment's apps are left out as All Apps leaves them
 * out. It used to be by the environments' ids, which the strip read first,
 * the first 10,000, and posted back as an IN list three times: an
 * environment past those was never counted, and nothing said so.
 */
export default class AppPlatformsSummaryReader {
  // The project's environments: archived ones and Cloud's resources left out.
  public static getEnvironmentsQuery(): Query<CloudResource> {
    return {
      isArchived: false,
      cloudResourceKind: CloudResourceKind.Environment,
    };
  }

  public static async read(data: {
    props: DatabaseCommonInteractionProps;
    windows: AppPlatformsSummaryWindows;
    // When the windows end: now, unless a test says otherwise.
    now?: Date | undefined;
  }): Promise<AppPlatformsSummary> {
    const props: DatabaseCommonInteractionProps = data.props;
    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const liveSince: Date = OneUptimeDate.addRemoveMinutes(
      now,
      -data.windows.liveWindowMinutes,
    );
    const deploysSince: Date = OneUptimeDate.addRemoveHours(
      now,
      -data.windows.deploysWindowHours,
    );
    const providers: Array<string> = Object.values(CloudProvider);

    const [environmentsFrom, instancesFrom, appsFrom, revisionsFrom]: [
      ReadReplicaOption,
      ReadReplicaOption,
      ReadReplicaOption,
      ReadReplicaOption,
    ] = await Promise.all([
      AppPlatformsSummaryReader.getReadReplicaOption(props, CloudResource),
      AppPlatformsSummaryReader.getReadReplicaOption(
        props,
        CloudResourceInstance,
      ),
      AppPlatformsSummaryReader.getReadReplicaOption(props, CloudApp),
      AppPlatformsSummaryReader.getReadReplicaOption(props, CloudAppRevision),
    ]);

    const environments: () => Query<CloudResource> =
      AppPlatformsSummaryReader.getEnvironmentsQuery;

    const [grouped, waiting, liveInstances, apps, runningApps, deploys]: [
      CountByGroupResult,
      PositiveNumber,
      PositiveNumber,
      PositiveNumber,
      PositiveNumber,
      PositiveNumber,
    ] = await Promise.all([
      CloudResourceService.countByGroup({
        query: environments(),
        groupBy: APP_PLATFORMS_ENVIRONMENT_GROUP_BY,
        props,
        ...environmentsFrom,
      }),
      CloudResourceService.countBy({
        query: {
          ...environments(),
          ...buildCloudEnvironmentStatusQuery(CloudEnvironmentStatus.Waiting),
        },
        props,
        ...environmentsFrom,
      }),
      CloudResourceInstanceService.countBy({
        query: { lastSeenAt: new GreaterThan<Date>(liveSince) },
        props,
        ...instancesFrom,
      }),
      CloudAppService.countBy({
        query: { cloudResource: environments() } as Query<CloudApp>,
        props,
        ...appsFrom,
      }),
      CloudAppService.countBy({
        query: {
          cloudResource: environments(),
          lastSeenAt: new GreaterThan<Date>(liveSince),
        } as Query<CloudApp>,
        props,
        ...appsFrom,
      }),
      // A deploy names the revision it replaced; an app's first does not.
      CloudAppRevisionService.countBy({
        query: {
          cloudResource: environments(),
          firstSeenAt: new GreaterThan<Date>(deploysSince),
          previousRevision: new NotNull(),
        } as Query<CloudAppRevision>,
        props,
        ...revisionsFrom,
      }),
    ]);

    const counted: {
      total: number;
      connected: number;
      byProvider: Record<string, number>;
    } = grouped.hasMore
      ? await AppPlatformsSummaryReader.countEnvironmentsOneByOne({
          props,
          providers,
          readFrom: environmentsFrom,
        })
      : countAppPlatformsEnvironmentGroups({
          groups: grouped.groups.map(
            (group: CountByGroupRow): AppPlatformsEnvironmentGroup => {
              return {
                cloudProvider: AppPlatformsSummaryReader.toText(
                  group.values["cloudProvider"],
                ),
                otelCollectorStatus: AppPlatformsSummaryReader.toText(
                  group.values["otelCollectorStatus"],
                ),
                count: group.count,
              };
            },
          ),
          providers,
        });

    return {
      liveWindowMinutes: data.windows.liveWindowMinutes,
      deploysWindowHours: data.windows.deploysWindowHours,
      ...summarizeAppPlatformsEnvironments({
        total: counted.total,
        connected: counted.connected,
        waiting: waiting.toNumber(),
        byProvider: counted.byProvider,
      }),
      liveInstances: liveInstances.toNumber(),
      apps: apps.toNumber(),
      runningApps: Math.min(apps.toNumber(), runningApps.toNumber()),
      deploys: deploys.toNumber(),
    };
  }

  /*
   * More pairs of cloud and status than one grouped count answers - only a
   * store of strange clouds could hold so many - so each number is counted
   * on its own, as the strip used to count them: never a part of them.
   */
  private static async countEnvironmentsOneByOne(data: {
    props: DatabaseCommonInteractionProps;
    providers: Array<string>;
    readFrom: ReadReplicaOption;
  }): Promise<{
    total: number;
    connected: number;
    byProvider: Record<string, number>;
  }> {
    const count: (query: Query<CloudResource>) => Promise<number> = async (
      query: Query<CloudResource>,
    ): Promise<number> => {
      const counted: PositiveNumber = await CloudResourceService.countBy({
        query: {
          ...AppPlatformsSummaryReader.getEnvironmentsQuery(),
          ...query,
        },
        props: data.props,
        ...data.readFrom,
      });

      return counted.toNumber();
    };

    const [total, connected, ...byProvider]: Array<number> = await Promise.all([
      count({}),
      count(buildCloudEnvironmentStatusQuery(CloudEnvironmentStatus.Connected)),
      ...data.providers.map((provider: string): Promise<number> => {
        return count({ cloudProvider: provider });
      }),
    ]);

    const counts: Record<string, number> = {};

    data.providers.forEach((provider: string, index: number): void => {
      counts[provider] = byProvider[index] || 0;
    });

    return {
      total: total || 0,
      connected: connected || 0,
      byProvider: counts,
    };
  }

  // A grouped value as the text the column holds, or null for none.
  private static toText(value: CountByGroupValue | undefined): string | null {
    return value === null || value === undefined ? null : String(value);
  }

  /*
   * `{ useReadReplica: true }` for a read of a table the read replica may
   * serve the caller (ReadReplicaRouting.mayReadFromReplica, #12186), as
   * BaseAPI asks it of each count the strip used to send; nothing without
   * a replica.
   */
  private static async getReadReplicaOption(
    props: DatabaseCommonInteractionProps,
    modelType: DatabaseBaseModelType,
  ): Promise<ReadReplicaOption> {
    if (!ReadReplicaRouting.hasReadReplica()) {
      return {};
    }

    const mayReadFromReplica: boolean =
      await ReadReplicaRouting.mayReadFromReplica({
        props,
        tableName: new modelType().tableName || modelType.name,
      });

    return mayReadFromReplica ? { useReadReplica: true } : {};
  }
}
