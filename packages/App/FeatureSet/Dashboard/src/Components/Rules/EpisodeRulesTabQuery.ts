import Dictionary from "Common/Types/Dictionary";
import {
  DEFAULT_TABS_URL_PARAM_KEY,
  toTabUrlSlug,
} from "Common/UI/Components/Tabs/Tabs";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * The tab with the rules for episodes, on a page that keeps them beside the
 * rules for incidents or for alerts, and the query that opens the page on it
 * (`?tab=episode-rules`).
 */
export const EPISODE_RULES_TAB: string = translationKey("Episode Rules");

export const EPISODE_RULES_TAB_QUERY: Dictionary<string> = {
  [DEFAULT_TABS_URL_PARAM_KEY]: toTabUrlSlug(EPISODE_RULES_TAB),
};
