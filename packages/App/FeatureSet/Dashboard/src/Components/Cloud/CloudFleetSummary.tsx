import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import AnswerReader from "Common/Types/API/AnswerReader";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import {
  APP_PLATFORMS_SUMMARY_ROUTE,
  AppPlatformsSummary,
  readAppPlatformsSummary,
} from "Common/Types/Cloud/AppPlatformsSummary";
import { JSONObject } from "Common/Types/JSON";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import {
  CLOUD_FLEET_DEPLOYS_WINDOW_HOURS,
  CloudFleetCounts,
  CloudFleetSummaryTile,
  summarizeCloudFleet,
} from "../../Pages/AppPlatforms/Utils/CloudFleetSummary";
import { CLOUD_INSTANCE_LIVE_WINDOW_MINUTES } from "../../Pages/AppPlatforms/Utils/CloudResourceTelemetryScope";
import CloudStatTileTitle, {
  CLOUD_STAT_TILE_HEAD_CLASS_NAME,
  CLOUD_STAT_TILE_ICON_ROOM_CLASS_NAME,
  CLOUD_STAT_TILE_ROWS_CLASS_NAME,
} from "./CloudStatTileTitle";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import Link from "Common/UI/Components/Link/Link";
import { CloudEnvironmentStatus } from "../AppPlatforms/AppPlatformsEnvironmentStatus";
import { getAppPlatformsEnvironmentsRoute } from "../AppPlatforms/AppPlatformsListRoutes";

/*
 * The stat strip at the top of App Platforms' Overview: how many apps there
 * are and how many run, how many environments, the deploys of the last day,
 * and how many tasks are live right now.
 *
 * It summarises - the table underneath is the source of truth - and its one
 * way into the lists is the line that counts environments gone quiet, which
 * opens All Environments on those (#9751). It must never get in the way: it
 * renders nothing while loading, nothing
 * when there is nothing to summarise (the empty state already has the setup
 * guide), and nothing on error rather than a second error banner next to
 * the table's own.
 */

export interface ComponentProps {
  /*
   * Bump to refetch, e.g. after the create modal adds an environment. The
   * strip has no other reason to poll.
   */
  refreshToken?: number | null | undefined;
}

interface TileStyle {
  icon: IconProp;
  bg: string;
  ring: string;
  text: string;
}

/*
 * One entry per tile that summarizeCloudFleet returns, in the same order.
 * The palette matches ResourceOverview's golden-metric tiles so the list
 * page and the environment overview read as one product.
 */
const TILE_STYLES: ReadonlyArray<TileStyle> = [
  {
    icon: IconProp.Squares,
    bg: "bg-emerald-50",
    ring: "ring-emerald-200",
    text: "text-emerald-600",
  },
  {
    icon: IconProp.Cloud,
    bg: "bg-blue-50",
    ring: "ring-blue-200",
    text: "text-blue-600",
  },
  {
    icon: IconProp.RocketLaunch,
    bg: "bg-indigo-50",
    ring: "ring-indigo-200",
    text: "text-indigo-600",
  },
  {
    icon: IconProp.Cube,
    bg: "bg-violet-50",
    ring: "ring-violet-200",
    text: "text-violet-600",
  },
];

const FALLBACK_TILE_STYLE: TileStyle = {
  icon: IconProp.Info,
  bg: "bg-slate-50",
  ring: "ring-slate-200",
  text: "text-slate-600",
};

/*
 * The strip's numbers, in one request (POST
 * /cloud-resource/app-platforms-summary, #12437): the server counts the
 * project's environments - by whether they report, and by cloud - the
 * instances live now, and the environments' apps, running apps and deploys,
 * each as the reader may read them, in the windows the strip names.
 *
 * It used to ask eleven: four counts of the environments, one a cloud, one
 * of the instances, and the ids of every environment, the first 10,000,
 * posted back three times as an IN list to count their apps - hundreds of
 * KB of ids a view, and an environment past those never counted.
 */
export async function fetchCloudFleetCounts(): Promise<CloudFleetCounts> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromURL(APP_API_URL)
        .addRoute(new CloudResource().getCrudApiPath()!)
        .addRoute(APP_PLATFORMS_SUMMARY_ROUTE),
      data: {
        liveWindowMinutes: CLOUD_INSTANCE_LIVE_WINDOW_MINUTES,
        deploysWindowHours: CLOUD_FLEET_DEPLOYS_WINDOW_HOURS,
      },
      headers: ModelAPI.getCommonHeaders(),
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  // The counts, or an answer the strip could not read: it draws nothing then.
  const summary: AppPlatformsSummary = AnswerReader.read(
    response,
    (): AppPlatformsSummary => {
      const read: AppPlatformsSummary | null = readAppPlatformsSummary(
        response.isText ? null : response.data,
      );

      if (!read) {
        throw new Error("The answer held no App Platforms summary.");
      }

      return read;
    },
  );

  return {
    total: summary.environments,
    connected: summary.connectedEnvironments,
    waiting: summary.waitingEnvironments,
    disconnected: summary.disconnectedEnvironments,
    byProvider: summary.environmentsByProvider,
    liveInstances: summary.liveInstances,
    apps: summary.apps,
    runningApps: summary.runningApps,
    deploys: summary.deploys,
  };
}

const CloudFleetSummary: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [counts, setCounts] = useState<CloudFleetCounts | null>(null);
  const [failed, setFailed] = useState<boolean>(false);

  useEffect(() => {
    /*
     * A refetch triggered by refreshToken can resolve before the one it
     * superseded; the flag keeps the older response from overwriting the
     * newer one.
     */
    let ignore: boolean = false;

    fetchCloudFleetCounts()
      .then((result: CloudFleetCounts): void => {
        if (ignore) {
          return;
        }
        setCounts(result);
        setFailed(false);
      })
      .catch((): void => {
        if (ignore) {
          return;
        }
        setFailed(true);
      });

    return (): void => {
      ignore = true;
    };
  }, [props.refreshToken]);

  if (failed || !counts || counts.total <= 0) {
    return <></>;
  }

  const tiles: Array<CloudFleetSummaryTile> = summarizeCloudFleet(counts, {
    disconnectedEnvironmentsRoute: getAppPlatformsEnvironmentsRoute([], {
      statuses: [CloudEnvironmentStatus.Disconnected],
    }),
  });

  /*
   * Laid out by the room the strip and each tile have, not the window's:
   * beside the side menu a 1024px window leaves a quarter of the row too
   * narrow for a title, its (i) and the icon. Four in a row from 52rem of
   * strip, two below; a tile under 11rem drops its icon, which only
   * decorates, so the title and its (i) are never drawn under it. As
   * Cloud's strip: a tile is three of the strip's rows, so a row's values
   * start on one line, and a title's (i) follows its last word.
   */
  return (
    <div
      data-testid="cloud-fleet-summary"
      className="mb-6 [container-type:inline-size]"
    >
      <div className="grid grid-cols-2 gap-4 [@container(min-width:52rem)]:grid-cols-4">
        {tiles.map(
          (tile: CloudFleetSummaryTile, index: number): ReactElement => {
            const style: TileStyle = TILE_STYLES[index] || FALLBACK_TILE_STYLE;
            const sublabel: string =
              translator.translateText(tile.sublabel) || tile.sublabel;
            return (
              <div
                key={tile.title}
                data-testid="cloud-fleet-summary-tile"
                className={`${CLOUD_STAT_TILE_ROWS_CLASS_NAME} rounded-xl border border-gray-200 bg-white p-4 shadow-sm`}
              >
                <div className={CLOUD_STAT_TILE_HEAD_CLASS_NAME}>
                  {/*
                   * In the reader's language, as the golden-metric tiles
                   * draw theirs (ResourceOverview): the title says its
                   * language, so a long word longer than a line breaks
                   * where that language hyphenates it. The (i) translates
                   * its own label and text.
                   */}
                  <CloudStatTileTitle
                    title={tile.title}
                    description={tile.description}
                    dataTestId="cloud-fleet-summary-tile-title"
                  />
                  <div
                    data-testid="cloud-fleet-summary-tile-icon"
                    className={`flex h-7 w-7 flex-none items-center justify-center rounded-md ${style.bg} ring-1 ring-inset ${style.ring} ${CLOUD_STAT_TILE_ICON_ROOM_CLASS_NAME}`}
                  >
                    <Icon
                      icon={style.icon}
                      className={`h-3.5 w-3.5 ${style.text}`}
                    />
                  </div>
                </div>
                <div className="text-2xl font-semibold leading-none text-gray-900">
                  {tile.value}
                </div>
                {/*
                 * Wraps rather than cuts: the providers' breakdown (2 AWS · 2
                 * Azure · 2 Google Cloud) is longer than a quarter of a laptop's
                 * row, and the row's tiles grow together. It wraps between
                 * providers, never inside one: "2 Google" over "Cloud" read
                 * as two things. Isolated (bdi), the breakdown keeps its
                 * order on a right-to-left page.
                 */}
                {tile.sublabelRoute ? (
                  /*
                   * A line that counts something wrong opens it: "2
                   * environments disconnected" opens All Environments on
                   * those (#9751). The line is the link; the tile's number
                   * counts every environment.
                   */
                  <div className="mt-1 break-words text-xs">
                    <Link
                      to={tile.sublabelRoute}
                      title={tile.sublabelRouteTitle}
                      dataTestId="cloud-fleet-summary-tile-sublabel"
                      className="inline-flex items-center gap-0.5 rounded font-medium text-indigo-600 hover:text-indigo-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11"
                    >
                      <>
                        <bdi>{sublabel}</bdi>
                        <Icon
                          icon={IconProp.ChevronRight}
                          className="h-3 w-3 flex-none"
                        />
                      </>
                    </Link>
                  </div>
                ) : (
                  <div
                    data-testid="cloud-fleet-summary-tile-sublabel"
                    className="mt-1 break-words text-xs text-gray-500"
                  >
                    <bdi>
                      {tile.sublabelParts && tile.sublabelParts.length > 1
                        ? tile.sublabelParts.map(
                            (part: string, partIndex: number): ReactElement => {
                              return (
                                <Fragment key={part}>
                                  {partIndex > 0 ? <InlineSeparator /> : null}
                                  <span
                                    className="whitespace-nowrap"
                                    data-testid="cloud-fleet-summary-tile-sublabel-part"
                                  >
                                    {part}
                                  </span>
                                </Fragment>
                              );
                            },
                          )
                        : sublabel}
                    </bdi>
                  </div>
                )}
              </div>
            );
          },
        )}
      </div>
    </div>
  );
};

export default CloudFleetSummary;
