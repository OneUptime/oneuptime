import Dictionary from "Common/Types/Dictionary";

/*
 * WHICH OF FLEET'S ROWS ARE SHOWN, by how they are doing, and a link to some
 * of them. Apart from the rest of Fleet: Home's setup checks link here, and
 * what Home imports is loaded before every page.
 */

// The value is what the address says (?show=needs-attention), so never rename one.
enum FleetShow {
  All = "all",
  NeedsAttention = "needs-attention",
  UpdateAvailable = "update-available",
  Connected = "connected",
  Paused = "paused",
}

export default FleetShow;

export const FLEET_SHOW_PARAM: string = "show";

// What a link that promises the old agents opens Fleet with.
export const FLEET_UPDATE_AVAILABLE_QUERY: Dictionary<string> = {
  [FLEET_SHOW_PARAM]: FleetShow.UpdateAvailable,
};
