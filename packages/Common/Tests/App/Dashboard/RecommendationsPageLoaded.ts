/*
 * A resource's Recommendations tab, loaded before the first test draws it.
 *
 * The app loads the tab's body when it is first drawn (RecommendationsPage,
 * #12704), and the body brings every monitor type's alert templates. In a
 * suite that draws the tab, jest then read and compiled some hundreds of
 * files while the first test waited for what the tab shows: up to 13 seconds
 * on a busy machine without a cache, of the 5 a test waits (#22185). A suite
 * that draws the tab imports this, and its tests wait for the tab alone.
 */
import "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationsPageBody";
