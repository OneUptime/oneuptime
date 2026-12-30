import RememberedFilters, { RememberedList } from "../Utils/RememberedFilters";
import { useEffect, useState } from "react";

/*
 * For a page whose list opens with the filters its reader last set on it
 * (Utils/RememberedFilters). Called before anything that reads the list's
 * address - its chips, its table, its views - in the same component or above
 * it, so the first read of the list is the filtered one. `null` remembers
 * nothing: the same table on another page.
 */
const useRememberedFilters: (list: RememberedList | null) => void = (
  list: RememberedList | null,
): void => {
  // Once, while the page is first drawn: an effect would come after the read.
  useState<boolean>((): boolean => {
    if (list) {
      RememberedFilters.restore(list);
    }

    return true;
  });

  useEffect(() => {
    return list ? RememberedFilters.open(list) : undefined;
  }, [list?.listKey]);
};

export default useRememberedFilters;
