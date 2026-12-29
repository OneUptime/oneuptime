import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import AppLink from "../AppLink/AppLink";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { HomeCounts } from "./HomeOverviewData";
import { HomeOwnerFacets } from "./HomeOwnerFilter";
import { formatRelativeTime, isJustNow } from "./HomeRelativeTime";
import OverviewStats from "./OverviewStats";
import {
  getProjectHealth,
  OWNERS_SCOPE_NOTE,
  ProjectHealth,
  ProjectHealthKind,
  ProjectHealthTone,
  translateProjectHealthText,
} from "./ProjectHealth";
import Route from "Common/Types/API/Route";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import ErrorExplanation from "Common/UI/Components/ErrorMessage/ErrorExplanation";
import Icon from "Common/UI/Components/Icon/Icon";
import { UNEXPLAINED_ERROR_MESSAGES } from "Common/Types/Exception/UnexplainedError";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * The top of Home, one strip (#16257): what is happening in the project, in
 * words, and beside it the numbers, each opening its list. The words never
 * repeat a number the strip has, so the two are read once: a headline of
 * "6 active incidents" over a card that said "Active incidents 6" pushed
 * what needs attention off the screen to say it twice.
 *
 * The colour behind the words follows the worst thing open - red for an
 * incident, amber for anything else that needs someone, indigo for
 * maintenance in progress, green when all is well and grey before anything
 * is monitored.
 *
 * Filtered by owner (#12701), the line under the words says that the numbers
 * count only what the filter matches, in every state but the one whose words
 * already do: a red strip that is one team's must not read as the project's.
 */

export interface ComponentProps {
  counts: HomeCounts | null;
  isLoading: boolean;
  isRefreshing: boolean;
  // Why the last load failed, or "".
  error: string;
  loadedAt: Date | null;
  now: Date;
  onRefresh: () => void;
  /*
   * Whether the signed-in user may create a monitor (Home's create gates).
   * Before anything is monitored, the headline then ends on the button that
   * does what it suggests.
   */
  canCreateMonitor?: boolean | undefined;
  /*
   * A product signal with nothing on screen yet is still being read
   * (UseHomeOverview's isAwaitingSignals, #12726). A signal can only add
   * work: incidents or issues already found are said at once, and anything
   * else waits for it, so the headline never says all is well a moment
   * before Data Observability's issues land.
   */
  isAwaitingSignals?: boolean | undefined;
  /*
   * The counts are what the Owner chip's people and teams own (#12701), and
   * the numbers open their lists with the same chip set (`ownerFacets`).
   */
  isFilteredByOwner?: boolean | undefined;
  ownerFacets?: HomeOwnerFacets | null | undefined;
}

/*
 * The one primary button on Home, and only before anything is monitored: the
 * headline says to create a monitor, so it offers to. The Button component's
 * PRIMARY look, as a link so it opens in a new tab too. It opens the guided
 * setup (#6804) - an address, who is told and a test page on one page -
 * whose first step links to Create Monitor for every other type.
 */
export const CREATE_FIRST_MONITOR_BUTTON_CLASS_NAME: string =
  "mt-3 inline-flex items-center gap-1.5 rounded-md bg-indigo-600 px-3 py-2 text-sm font-medium text-white shadow-sm transition hover:bg-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2";

/*
 * "Updated just now" is beside Refresh, on the headline's line, where it
 * costs the strip no height. A phone has no room for it there: it is the
 * last line.
 */
const UPDATED_CLASS_NAME: string =
  "ou-animate-fade-in col-span-full row-start-3 whitespace-nowrap text-xs sm:col-span-1 sm:col-start-2 sm:row-start-1 sm:self-center";

interface ToneClassNames {
  // Behind the words.
  band: string;
  // The disc behind the icon.
  disc: string;
}

const TONE_CLASS_NAMES: Record<ProjectHealthTone, ToneClassNames> = {
  [ProjectHealthTone.Danger]: { band: "bg-red-50", disc: "bg-red-600" },
  [ProjectHealthTone.Warning]: { band: "bg-amber-50", disc: "bg-amber-500" },
  [ProjectHealthTone.Info]: { band: "bg-indigo-50", disc: "bg-indigo-600" },
  [ProjectHealthTone.Success]: {
    band: "bg-emerald-50",
    disc: "bg-emerald-500",
  },
  [ProjectHealthTone.Neutral]: { band: "bg-gray-50", disc: "bg-gray-500" },
};

const ProjectHealthCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const verdict: ProjectHealth | null = props.counts
    ? getProjectHealth(props.counts, {
        isFilteredByOwner: props.isFilteredByOwner,
      })
    : null;

  // What the headline says now: nothing yet, while a signal may still move it.
  const health: ProjectHealth | null =
    verdict &&
    props.isAwaitingSignals &&
    verdict.kind !== ProjectHealthKind.Incidents &&
    verdict.kind !== ProjectHealthKind.NeedsAttention
      ? null
      : verdict;

  // When the numbers were read, or that they could not be read again.
  const getUpdatedElement: () => ReactElement | null =
    (): ReactElement | null => {
      if (props.error) {
        return (
          <span
            data-testid="home-health-refresh-failed"
            className={`${UPDATED_CLASS_NAME} font-medium text-red-600`}
            title={props.error}
          >
            {translator.translateText("Could not refresh")}
          </span>
        );
      }

      if (!props.loadedAt) {
        return null;
      }

      const updatedText: string = isJustNow({
        date: props.loadedAt,
        now: props.now,
      })
        ? translator.translateText("Updated just now") || "Updated just now"
        : translator.translateTemplate("Updated {{time}}", {
            time: formatRelativeTime({
              date: props.loadedAt,
              now: props.now,
              language: translator.language,
            }),
          });

      return (
        <span
          data-testid="home-health-updated"
          className={`${UPDATED_CLASS_NAME} text-gray-500`}
          title={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
            props.loadedAt,
          )}
        >
          {updatedText}
        </span>
      );
    };

  const refreshLabel: string = translator.translateText("Refresh") || "Refresh";

  const refreshButton: ReactElement = (
    <button
      type="button"
      onClick={props.onRefresh}
      disabled={props.isLoading || props.isRefreshing}
      aria-label={refreshLabel}
      title={refreshLabel}
      data-testid="home-health-refresh"
      className={`col-start-2 row-start-1 -my-1 -me-1 inline-flex h-8 w-8 items-center justify-center rounded-md text-gray-500 [@media(pointer:coarse)]:-my-2.5 [@media(pointer:coarse)]:-me-2.5 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11 sm:col-start-3 transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${getHandDrawnButtonStateClassName(
        {
          isBusy: props.isLoading || props.isRefreshing,
          hoverClassName: "hover:bg-white hover:text-gray-900",
        },
      )}`}
    >
      <Icon
        icon={IconProp.Refresh}
        className={`h-4 w-4 ${props.isRefreshing ? "animate-spin" : ""}`}
      />
    </button>
  );

  // Nothing could be read at all: say so, and offer to try again.
  if (!props.isLoading && !verdict) {
    return (
      <section
        data-testid="home-project-health"
        data-health="error"
        className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm"
      >
        <div className="flex items-start gap-3 bg-gray-50 px-4 py-3 md:px-5">
          <span className="flex h-9 w-9 flex-none items-center justify-center rounded-full bg-gray-500">
            <Icon icon={IconProp.Error} className="h-5 w-5 text-white" />
          </span>
          <div className="min-w-0">
            <h2 className="text-base font-semibold leading-6 text-gray-900 sm:text-lg">
              {translator.translateText(
                "We could not load what is happening in this project",
              )}
            </h2>
            <p
              data-testid="home-health-error"
              className="mt-0.5 max-w-2xl break-words text-sm text-gray-600"
            >
              {/*
               * What failed is the heading above; nobody's explanation
               * says what to do next, with the reference to give (#6836).
               */}
              <ErrorExplanation
                message={props.error || UNEXPLAINED_ERROR_MESSAGES.server}
                hideWhatFailed={true}
              />
            </p>
            <button
              type="button"
              onClick={props.onRefresh}
              data-testid="home-health-try-again"
              className="mt-3 inline-flex items-center gap-1.5 rounded-md border border-gray-300 bg-white px-3 py-1.5 text-sm font-medium text-gray-700 shadow-sm transition hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            >
              <Icon icon={IconProp.Refresh} className="h-4 w-4" />
              {translator.translateText("Try again")}
            </button>
          </div>
        </div>
      </section>
    );
  }

  const tone: ProjectHealthTone = health?.tone || ProjectHealthTone.Neutral;

  /*
   * Under the headline: what to do about it - or, filtered by owner, whose
   * numbers these are, which the reader has to know before acting on them.
   */
  const summary: ReactElement | null =
    !health ? null : props.isFilteredByOwner &&
      health.kind !== ProjectHealthKind.OwnersClear ? (
      <span
        data-testid="home-health-owner-scope"
        className="flex items-start gap-1.5"
      >
        <Icon icon={IconProp.Filter} className="mt-0.5 h-4 w-4 flex-none" />
        <span className="min-w-0">
          {translator.translateText(OWNERS_SCOPE_NOTE)}
        </span>
      </span>
    ) : (
      <span data-testid="home-health-summary">
        {translateProjectHealthText(translator, health.summary)}
      </span>
    );

  return (
    <section
      data-testid="home-project-health"
      data-health={health ? health.kind : "loading"}
      aria-busy={props.isLoading || props.isRefreshing}
      className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm xl:flex"
    >
      <div
        className={`flex min-w-0 flex-1 items-start gap-3 px-4 py-3 transition-colors duration-300 ease-out motion-reduce:transition-none md:px-5 ${TONE_CLASS_NAMES[tone].band}`}
      >
        {health ? (
          <span
            className={`relative mt-0.5 flex h-9 w-9 flex-none items-center justify-center rounded-full transition-colors duration-300 ease-out motion-reduce:transition-none ${TONE_CLASS_NAMES[tone].disc}`}
            aria-hidden="true"
          >
            {/*
             * A calm ring ripples out of the disc while an incident is open:
             * "this is happening right now". Never under reduced motion.
             */}
            {health.kind === ProjectHealthKind.Incidents ? (
              <span className="ou-status-ring absolute inline-flex h-full w-full rounded-full bg-red-500 opacity-0"></span>
            ) : null}
            <Icon icon={health.icon} className="relative h-5 w-5 text-white" />
          </span>
        ) : (
          <span className="mt-0.5 h-9 w-9 flex-none motion-safe:animate-pulse rounded-full bg-gray-200"></span>
        )}
        <div className="grid min-w-0 flex-1 grid-cols-[minmax(0,1fr)_auto] gap-x-3 sm:grid-cols-[minmax(0,1fr)_auto_auto]">
          {health ? (
            <>
              <h2
                data-testid="home-health-headline"
                className="ou-animate-fade-in col-start-1 row-start-1 text-base font-semibold leading-6 text-gray-900 sm:text-lg"
              >
                {translateProjectHealthText(translator, health.headline)}
              </h2>
              <p className="ou-animate-fade-in col-span-full row-start-2 max-w-2xl text-sm text-gray-600">
                {summary}
              </p>
              {getUpdatedElement()}
              {health.kind === ProjectHealthKind.NotSetUp &&
              props.canCreateMonitor ? (
                <div className="ou-animate-fade-in col-span-full row-start-4">
                  <AppLink
                    to={RouteUtil.populateRouteParams(
                      RouteMap[PageMap.MONITOR_GUIDED_SETUP] as Route,
                    )}
                    className={CREATE_FIRST_MONITOR_BUTTON_CLASS_NAME}
                  >
                    <span
                      data-testid="home-health-create-monitor"
                      className="inline-flex items-center gap-1.5"
                    >
                      <Icon icon={IconProp.Add} className="h-4 w-4 flex-none" />
                      <span className="whitespace-nowrap">
                        {translator.translateText("Create your first monitor")}
                      </span>
                    </span>
                  </AppLink>
                </div>
              ) : null}
            </>
          ) : (
            // A bar on the line of each of the words to come, so that nothing below moves.
            <div
              data-testid="home-health-loading"
              className="col-start-1 row-span-2 row-start-1 motion-safe:animate-pulse"
            >
              <div className="flex h-6 items-center sm:h-7">
                <div className="h-4 w-56 max-w-full rounded bg-gray-200"></div>
              </div>
              <div className="flex h-5 items-center">
                <div className="h-3 w-80 max-w-full rounded bg-gray-200"></div>
              </div>
              <div className="flex h-5 items-center sm:hidden">
                <div className="h-3 w-40 max-w-full rounded bg-gray-200"></div>
              </div>
              <div className="flex h-4 items-center sm:hidden">
                <div className="h-2.5 w-24 rounded bg-gray-200"></div>
              </div>
            </div>
          )}
          {refreshButton}
        </div>
      </div>
      <OverviewStats
        counts={props.counts}
        isLoading={props.isLoading}
        ownerFacets={props.isFilteredByOwner ? props.ownerFacets : null}
      />
    </section>
  );
};

export default ProjectHealthCard;
