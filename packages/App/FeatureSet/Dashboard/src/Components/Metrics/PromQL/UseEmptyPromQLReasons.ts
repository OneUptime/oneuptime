import { MutableRefObject, useEffect, useRef, useState } from "react";
import EmptyPromQLQueryUtil, {
  EmptyPromQLQuery,
  EmptyPromQLReason,
} from "../../../Utils/EmptyPromQLQuery";

interface ToldReasons {
  // What they were told of.
  asked: EmptyPromQLQuery;
  reasons: Array<EmptyPromQLReason>;
}

/*
 * Why a query came back empty (issue #22007), once that is known: none until
 * then, and none for null, a query that did not.
 *
 * A board that refreshes asks again for a later time range. What was said of
 * the same query stands until it is answered, so its words do not blink.
 */
const useEmptyPromQLReasons: (
  query: EmptyPromQLQuery | null,
) => Array<EmptyPromQLReason> = (
  query: EmptyPromQLQuery | null,
): Array<EmptyPromQLReason> => {
  const [told, setTold] = useState<ToldReasons | null>(null);
  const key: string | null = query ? EmptyPromQLQueryUtil.getKey(query) : null;
  // The effect asks once for each key, and not for each time of it.
  const queryRef: MutableRefObject<EmptyPromQLQuery | null> =
    useRef<EmptyPromQLQuery | null>(query);
  queryRef.current = query;

  useEffect(() => {
    const asked: EmptyPromQLQuery | null = queryRef.current;
    let isCurrent: boolean = true;

    if (asked) {
      void EmptyPromQLQueryUtil.getReasons(asked).then(
        (reasons: Array<EmptyPromQLReason>): void => {
          if (isCurrent) {
            setTold({ asked, reasons });
          }
        },
      );
    } else {
      setTold(null);
    }

    return (): void => {
      isCurrent = false;
    };
  }, [key]);

  const isOfQuery: boolean =
    told?.asked.query === query?.query &&
    Boolean(told?.asked.isInstant) === Boolean(query?.isInstant);

  return query && told && isOfQuery ? told.reasons : [];
};

export default useEmptyPromQLReasons;
