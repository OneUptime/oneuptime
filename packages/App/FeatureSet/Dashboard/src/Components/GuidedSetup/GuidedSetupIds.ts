/*
 * Each guided setup's id: its key in its runs, in its events and in the
 * links Ask AI's cards open (AskAiGuidedSetupLinks).
 *
 * The ids live apart from the setups, which re-export them. Ask AI's panel
 * reads them, and a setup's module brings the setup's rules and words with
 * it, and the service setup's every kind of monitor's alert templates and
 * metric catalogs (MonitorRecommendationCatalog). Read from the setups, the
 * ids brought 1.9 MB of the 2.7 MB before compression of the panel's file,
 * which every page of the Dashboard fetches once it has settled, and the
 * setups' words into what every language loads before a page draws (#12412).
 */

export const WEBSITE_DOWN_SETUP: string = "website_down";
export const ON_CALL_SETUP: string = "on_call";
export const STATUS_PAGE_SETUP: string = "status_page";
export const TELEMETRY_SETUP: string = "telemetry";
