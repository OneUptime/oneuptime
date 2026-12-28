import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  InstallationHealthFindingsState,
  useInstallationHealthFindings,
} from "../../Utils/InstallationHealthFindings";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import InstallationHealthComponentsUtil, {
  INSTALLATION_HEALTH_COMPONENTS,
  InstallationHealthComponent,
  InstallationHealthComponentState,
  InstallationHealthComponentStatus,
} from "Common/Types/InstallationHealth/InstallationHealthComponents";
import { translationKey } from "Common/Types/Translator";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useId,
} from "react";

/*
 * EACH PART OF ONEUPTIME, AND HOW IT IS DOING (#13561).
 *
 * Under what needs attention on the Health landing page, on every edition:
 * a tile for each part an admin looks after, named as the side menu names
 * its page, with how it is doing by the findings about it (Common's
 * InstallationHealthComponents). A tile is a link to its page, with no
 * control inside it, and the keyboard reaches each.
 *
 *   - Needs fixing, red, or To watch, amber, by its worst finding, with how
 *     many: "1 needs fixing", "2 to watch". Red is for what broke only.
 *   - Not checked, grey, while one of its checks could not run and nothing
 *     is found about it.
 *   - Healthy, green, otherwise. What is only worth knowing colours nothing.
 *
 * A server that runs without Valkey has no such part, and no tile for it.
 *
 * The Enterprise Edition draws the same tiles (its HealthOverview) with a
 * live figure under each status, and says Unreachable of a datastore that
 * does not answer.
 *
 * In Components, not beside the Health pages: the Enterprise overview draws
 * it, and an Enterprise screen imports nothing from Pages/Health.
 */

interface HealthTile {
  // Its page's name in the side menu.
  name: string;
  page: PageMap;
  // Its page's icon in the side menu.
  icon: IconProp;
}

export const HEALTH_TILES: Readonly<
  Record<InstallationHealthComponent, HealthTile>
> = {
  [InstallationHealthComponent.Processes]: {
    name: translationKey("Processes"),
    page: PageMap.HEALTH_PROCESSES,
    icon: IconProp.CPUChip,
  },
  [InstallationHealthComponent.Postgres]: {
    name: translationKey("PostgreSQL"),
    page: PageMap.HEALTH_POSTGRES,
    icon: IconProp.Database,
  },
  [InstallationHealthComponent.Clickhouse]: {
    name: translationKey("ClickHouse"),
    page: PageMap.HEALTH_CLICKHOUSE,
    icon: IconProp.ChartBarSquare,
  },
  [InstallationHealthComponent.Valkey]: {
    name: translationKey("Valkey"),
    page: PageMap.HEALTH_REDIS,
    icon: IconProp.Bolt,
  },
  [InstallationHealthComponent.BackgroundQueues]: {
    name: translationKey("Background Queues"),
    page: PageMap.HEALTH_QUEUES,
    icon: IconProp.InboxStack,
  },
  [InstallationHealthComponent.GlobalProbes]: {
    name: translationKey("Global Probes"),
    page: PageMap.HEALTH_PROBES,
    icon: IconProp.Signal,
  },
  [InstallationHealthComponent.Network]: {
    name: translationKey("Network & domains"),
    page: PageMap.HEALTH_NETWORK,
    icon: IconProp.Globe,
  },
  [InstallationHealthComponent.Delivery]: {
    name: translationKey("Delivery"),
    page: PageMap.HEALTH_DELIVERY,
    icon: IconProp.Notification,
  },
};

export const HEALTH_TILES_COPY: {
  heading: string;
  healthy: string;
  notChecked: string;
  notKnown: string;
  unreachable: string;
  needFixing: { one: string; other: string };
  toWatch: { one: string; other: string };
} = {
  heading: translationKey("Components"),
  healthy: translationKey("Healthy"),
  notChecked: translationKey("Not checked"),
  // What needs attention could not be read: nothing is known of any part.
  notKnown: translationKey("Not known"),
  // The Enterprise Edition's, for a datastore that does not answer.
  unreachable: translationKey("Unreachable"),
  // The verdict's own words (#13559), for one part.
  needFixing: {
    one: "{{count}} needs fixing",
    other: "{{count}} need fixing",
  },
  toWatch: { one: "{{count}} to watch", other: "{{count}} to watch" },
};

export enum HealthTileTone {
  NeedsFixing = "needs-fixing",
  ToWatch = "to-watch",
  Unknown = "unknown",
  Healthy = "healthy",
}

// The verdict band's colours (#13559), on a dot and the status's words.
const TONE_LOOKS: Readonly<
  Record<HealthTileTone, { dot: string; words: string }>
> = {
  [HealthTileTone.NeedsFixing]: { dot: "bg-red-600", words: "text-red-700" },
  [HealthTileTone.ToWatch]: { dot: "bg-amber-500", words: "text-amber-700" },
  [HealthTileTone.Unknown]: { dot: "bg-gray-300", words: "text-gray-500" },
  [HealthTileTone.Healthy]: {
    dot: "bg-emerald-500",
    words: "text-emerald-700",
  },
};

interface HealthTileStatus {
  tone: HealthTileTone;
  words: string;
  // For data-status: the part's status, or "unreachable" or "not-known".
  status: string;
}

export interface ComponentProps {
  /*
   * A live figure under a part's status, in the reader's words: the
   * Enterprise Edition's ("Database 2.1 GB"). Null while it is read.
   */
  figures?:
    | Partial<Record<InstallationHealthComponent, string | null>>
    | undefined;
  // The parts that do not answer: Unreachable, whatever is found.
  unreachable?: ReadonlyArray<InstallationHealthComponent> | undefined;
  /*
   * The parts whose page draws only the Enterprise Edition's offer here:
   * their tile is no link (#12785).
   */
  unlinked?: ReadonlyArray<InstallationHealthComponent> | undefined;
}

const HealthTiles: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const findingsState: InstallationHealthFindingsState | null =
    useInstallationHealthFindings();
  const headingId: string = useId();

  // A word in the reader's language; as written where none is held.
  const wordsOf: (key: string) => string = (key: string): string => {
    return translator.translateText(key) || key;
  };

  const states: Array<InstallationHealthComponentState> | null =
    findingsState && findingsState.kind === "answer"
      ? InstallationHealthComponentsUtil.getStates({
          findings: findingsState.findings,
          unchecked: findingsState.unchecked,
        })
      : null;

  const isWithoutValkey: boolean =
    findingsState?.kind === "answer" && Boolean(findingsState.isWithoutValkey);
  const components: Array<InstallationHealthComponent> =
    INSTALLATION_HEALTH_COMPONENTS.filter(
      (component: InstallationHealthComponent): boolean => {
        return !(
          isWithoutValkey && component === InstallationHealthComponent.Valkey
        );
      },
    );

  // How a part is doing; null while what needs attention is read.
  const getStatus: (
    component: InstallationHealthComponent,
  ) => HealthTileStatus | null = (
    component: InstallationHealthComponent,
  ): HealthTileStatus | null => {
    if ((props.unreachable || []).includes(component)) {
      return {
        tone: HealthTileTone.NeedsFixing,
        words: wordsOf(HEALTH_TILES_COPY.unreachable),
        status: "unreachable",
      };
    }

    if (!findingsState || findingsState.kind === "failed") {
      return {
        tone: HealthTileTone.Unknown,
        words: wordsOf(HEALTH_TILES_COPY.notKnown),
        status: "not-known",
      };
    }

    const state: InstallationHealthComponentState | undefined = (
      states || []
    ).find((candidate: InstallationHealthComponentState): boolean => {
      return candidate.component === component;
    });

    if (!state) {
      return null;
    }

    if (state.status === InstallationHealthComponentStatus.NeedsFixing) {
      return {
        tone: HealthTileTone.NeedsFixing,
        words: translator.translatePlural(
          HEALTH_TILES_COPY.needFixing,
          state.fixCount,
        ),
        status: state.status,
      };
    }

    if (state.status === InstallationHealthComponentStatus.ToWatch) {
      return {
        tone: HealthTileTone.ToWatch,
        words: translator.translatePlural(
          HEALTH_TILES_COPY.toWatch,
          state.warnCount,
        ),
        status: state.status,
      };
    }

    if (state.status === InstallationHealthComponentStatus.NotChecked) {
      return {
        tone: HealthTileTone.Unknown,
        words: wordsOf(HEALTH_TILES_COPY.notChecked),
        status: state.status,
      };
    }

    return {
      tone: HealthTileTone.Healthy,
      words: wordsOf(HEALTH_TILES_COPY.healthy),
      status: state.status,
    };
  };

  return (
    <section
      aria-labelledby={headingId}
      className="mt-6"
      data-testid="health-tiles"
    >
      <h2 id={headingId} className="text-base font-semibold text-gray-900">
        {translator.translateText(HEALTH_TILES_COPY.heading)}
      </h2>
      <ul role="list" className="mt-3 grid grid-cols-2 gap-3 lg:grid-cols-4">
        {components.map(
          (component: InstallationHealthComponent): ReactElement => {
            const tile: HealthTile = HEALTH_TILES[component];
            const status: HealthTileStatus | null = getStatus(component);
            const figure: string | null | undefined = (props.figures || {})[
              component
            ];
            const isLinked: boolean = !(props.unlinked || []).includes(
              component,
            );

            const body: ReactNode = (
              <>
                <span className="flex items-start justify-between gap-2">
                  <span className="flex min-w-0 items-center gap-2 text-sm font-medium text-gray-900">
                    <Icon
                      icon={tile.icon}
                      className="h-4 w-4 flex-none text-gray-400"
                    />
                    <span className="min-w-0 break-words">
                      {translator.translateText(tile.name)}
                    </span>
                  </span>
                  {isLinked ? (
                    <Icon
                      icon={IconProp.ChevronRight}
                      className="mt-0.5 h-4 w-4 flex-none text-gray-400 group-hover:text-gray-600"
                    />
                  ) : (
                    <></>
                  )}
                </span>
                {status ? (
                  <span
                    className={`mt-2 flex items-center gap-1.5 text-sm font-medium ${TONE_LOOKS[status.tone].words}`}
                    data-testid="health-tile-status"
                    data-status={status.status}
                  >
                    <span
                      aria-hidden="true"
                      className={`h-2 w-2 flex-none rounded-full ${TONE_LOOKS[status.tone].dot}`}
                    />
                    {status.words}
                  </span>
                ) : (
                  <span
                    className="mt-2 block h-5 w-24 rounded bg-gray-100 motion-safe:animate-pulse"
                    data-testid="health-tile-status-loading"
                  />
                )}
                {figure ? (
                  <span
                    className="mt-1 block text-xs text-gray-500"
                    data-testid="health-tile-figure"
                  >
                    {figure}
                  </span>
                ) : figure === null ? (
                  <span
                    className="mt-1.5 block h-3 w-20 rounded bg-gray-100 motion-safe:animate-pulse"
                    data-testid="health-tile-figure-loading"
                  />
                ) : (
                  <></>
                )}
              </>
            );

            return (
              <li key={component} className="flex">
                {isLinked ? (
                  <Link
                    to={RouteUtil.populateRouteParams(
                      RouteMap[tile.page] as Route,
                    )}
                    className="group flex w-full flex-col rounded-lg border border-gray-200 bg-white p-4 shadow-sm transition hover:border-gray-300 hover:shadow-md focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 motion-reduce:transition-none"
                    dataTestId={`health-tile-${component}`}
                  >
                    {body}
                  </Link>
                ) : (
                  <div
                    className="flex w-full flex-col rounded-lg border border-gray-200 bg-white p-4 shadow-sm"
                    data-testid={`health-tile-${component}`}
                  >
                    {body}
                  </div>
                )}
              </li>
            );
          },
        )}
      </ul>
    </section>
  );
};

export default HealthTiles;
