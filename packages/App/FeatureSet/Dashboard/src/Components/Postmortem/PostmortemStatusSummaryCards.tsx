import Incident from "Common/Models/DatabaseModels/Incident";
import { CountByGroupResult } from "Common/Types/Database/CountByGroup";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import ObjectID from "Common/Types/ObjectID";
import InfoCard from "Common/UI/Components/InfoCard/InfoCard";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { TemplateValue, Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  isRecordNameAsWritten,
  recordNameInSentence,
} from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  FacetOperatorMap,
  FacetSelectionMap,
} from "../ResourceOwners/FacetTileSelection";
import {
  POSTMORTEM_STATUS_SUMMARY_GROUP_BY,
  PostmortemStatusTile,
  countPostmortemStatusTiles,
  getPostmortemStatusSummaryQuery,
  getPostmortemStatusTileCountClassName,
  getPostmortemStatusTilesGridClassName,
  isPostmortemStatusTileApplied,
} from "./PostmortemStatusTiles";

export interface ComponentProps {
  projectId: ObjectID;
  tiles: Array<PostmortemStatusTile>;
  /*
   * The table's live facet selections and operators. A tile is "pressed"
   * exactly when the bar is showing what it counts, so the strip and the
   * chips can never disagree about which rows are on screen.
   */
  facetSelections: FacetSelectionMap;
  facetOperators: FacetOperatorMap;
  // Fired with the tile the reader activated: the page moves the chip.
  onTileClick?: ((tile: PostmortemStatusTile) => void) | undefined;
  /*
   * Changing this recounts: the counts go stale whenever the table's rows
   * do - a status moved from the list, the Refresh button.
   */
  refreshToken?: string | undefined;
}

type PostmortemStatusCounts = Record<string, number>;

/**
 * A row of counts above the Postmortems list: how many incidents' postmortems
 * are in each of the project's statuses - Not Started, Draft, Completed, Not
 * Needed and the project's own. Clicking a tile filters the list to exactly
 * those incidents, and clicking it again clears that.
 */
const PostmortemStatusSummaryCards: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [counts, setCounts] = useState<PostmortemStatusCounts | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [hasError, setHasError] = useState<boolean>(false);

  /*
   * Recounts can overlap - a refresh landing while the previous count is
   * still in flight. Only the newest request may write.
   */
  const latestRequestIdRef: React.MutableRefObject<number> = useRef<number>(0);

  const tileKey: string = props.tiles
    .map((tile: PostmortemStatusTile): string => {
      return tile.statusId;
    })
    .join(",");

  const fetchCounts: PromiseVoidFunction = async (): Promise<void> => {
    latestRequestIdRef.current = latestRequestIdRef.current + 1;
    const requestId: number = latestRequestIdRef.current;

    try {
      /*
       * Every tile's incidents in one read: the project's incidents counted
       * by postmortem status, each tile's number the group of its status -
       * what the tile's click shows (#12442).
       */
      const groups: CountByGroupResult = await ModelAPI.countByGroup<Incident>({
        modelType: Incident,
        query: getPostmortemStatusSummaryQuery(props.projectId),
        groupBy: POSTMORTEM_STATUS_SUMMARY_GROUP_BY,
      });

      if (requestId !== latestRequestIdRef.current) {
        return;
      }

      const nextCounts: PostmortemStatusCounts = countPostmortemStatusTiles({
        groups: groups.groups,
        tiles: props.tiles,
      });

      setCounts(nextCounts);
      setHasError(false);
    } catch {
      if (requestId !== latestRequestIdRef.current) {
        return;
      }

      /*
       * The strip is supplementary: hide it rather than break the page, or
       * leave numbers on screen that are known to be stale.
       */
      setHasError(true);
    }

    setIsLoading(false);
  };

  useEffect(() => {
    if (props.tiles.length === 0) {
      return;
    }

    fetchCounts().catch(() => {
      // handled in fetchCounts.
    });
  }, [props.projectId.toString(), tileKey, props.refreshToken]);

  if (hasError || props.tiles.length === 0) {
    return <></>;
  }

  /*
   * A project with no incident has nothing to count: zeros above the empty
   * list would only say so four times. The strip shows once there is one.
   */
  if (
    counts &&
    Object.values(counts).every((count: number): boolean => {
      return count === 0;
    })
  ) {
    return <></>;
  }

  return (
    <div
      data-testid="postmortem-status-summary-cards"
      role="group"
      aria-label={translator.translateText("Postmortem status summary")}
      className={`mb-5 ${getPostmortemStatusTilesGridClassName(props.tiles.length)}`}
    >
      {props.tiles.map((tile: PostmortemStatusTile) => {
        const count: number = counts?.[tile.statusId] || 0;
        const isSelected: boolean = isPostmortemStatusTileApplied(
          tile,
          props.facetSelections,
          props.facetOperators,
        );

        /*
         * The status's own description: the four a project starts with are
         * read in the reader's language, a project's own as written.
         */
        const caption: string = (
          translator.translateText(tile.description) || tile.description
        ).trim();

        // The status's name in the tile's sentences, read by its list.
        const statusInSentence: TemplateValue = recordNameInSentence(
          StateListType.IncidentPostmortemStatus,
          tile.name,
        );

        return (
          <InfoCard
            key={tile.statusId}
            title={tile.name}
            /*
             * Named as the status's pill names it: the four a project starts
             * with in the reader's language, a project's own as written - a
             * status named "Open" never the verb "Abrir".
             */
            isTitleUserContent={isRecordNameAsWritten(
              StateListType.IncidentPostmortemStatus,
              tile.name,
            )}
            /*
             * The tiles stay inert until the counts land: clicking a
             * skeleton would filter the list to a number nobody has read.
             */
            onClick={
              props.onTileClick && !isLoading
                ? () => {
                    props.onTileClick?.(tile);
                  }
                : undefined
            }
            isSelected={isSelected}
            ariaLabel={
              isSelected
                ? translator.translateTemplate(
                    "{{status}}: {{count}}. Filtering the postmortems below - activate to remove this filter.",
                    /*
                     * Named as the tile draws it: the four a project starts
                     * with in the reader's language, a project's own as
                     * written.
                     */
                    { status: statusInSentence, count: count },
                  )
                : translator.translateTemplate(
                    "{{status}}: {{count}}. Activate to show only these postmortems below.",
                    { status: statusInSentence, count: count },
                  )
            }
            value={
              isLoading ? (
                <div className="mt-1 space-y-2">
                  <div className="h-7 w-10 animate-pulse rounded bg-gray-100"></div>
                  <div className="h-3 w-24 animate-pulse rounded bg-gray-100 max-sm:hidden"></div>
                </div>
              ) : (
                <div className="mt-1">
                  <div
                    data-testid={`postmortem-status-count-${tile.statusId}`}
                    className={`text-2xl font-semibold tabular-nums ${getPostmortemStatusTileCountClassName(
                      tile,
                      count,
                    )}`}
                  >
                    {translator.formatNumber(count)}
                  </div>
                  {/*
                   * At most three lines - the four a project starts with
                   * fit whole from a tablet up - so a project's own long
                   * description keeps the tiles level (the whole of it on
                   * hover). Left out on a phone, where the name and the
                   * count say enough and four captions pushed the list
                   * below the fold.
                   */}
                  {caption ? (
                    <div
                      className="mt-2 flex items-start gap-1.5 text-xs leading-5 text-gray-500 max-sm:hidden"
                      data-testid={`postmortem-status-caption-${tile.statusId}`}
                    >
                      <span
                        aria-hidden="true"
                        className="mt-1.5 inline-block h-2 w-2 flex-shrink-0 rounded-full"
                        style={{ backgroundColor: tile.color }}
                      ></span>
                      <span className="line-clamp-3 min-w-0" title={caption}>
                        {caption}
                      </span>
                    </div>
                  ) : (
                    <></>
                  )}
                </div>
              )
            }
          />
        );
      })}
    </div>
  );
};

export default PostmortemStatusSummaryCards;
