/*
 * ------------------------------------------------------------------
 * InventoryUpsertChange
 *
 * "This snapshot changed the row", as SQL, for the bulk inventory upserts
 * whose ON CONFLICT DO UPDATE keeps a column's stored value when the
 * snapshot leaves it out (Docker, Podman, Docker Swarm):
 *
 *   "state" = COALESCE(EXCLUDED."state", "DockerResource"."state")
 *
 * Such a column changed when the snapshot brought a value the row does
 * not hold. An agent sends its whole inventory every few minutes, and
 * nearly all of it says the same each time, so the upserts move updatedAt
 * only when this is true (#12344).
 *
 * Inside a SET, EXCLUDED is the row that came and the table's name is the
 * row as it was, before any of the SET's assignments.
 * ------------------------------------------------------------------
 */
export function getCoalescedColumnsChangedSql(data: {
  table: string;
  columns: Array<string>;
}): string {
  return data.columns
    .map((column: string): string => {
      return `(EXCLUDED."${column}" IS NOT NULL AND EXCLUDED."${column}" IS DISTINCT FROM "${data.table}"."${column}")`;
    })
    .join("\n              OR ");
}
