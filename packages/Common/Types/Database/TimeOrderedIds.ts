import GenericFunction from "../GenericFunction";

/*
 * A TABLE WHOSE NEW ROWS TAKE TIME-ORDERED IDS (#12216).
 *
 * A row's id is otherwise random (UUIDv4, the column's uuid_generate_v4()
 * default), so each insert lands on a leaf of the primary key's index
 * chosen at random. Once that index outgrows shared_buffers, an insert can
 * cost a random read. After each checkpoint, the first change to every leaf
 * it touches writes the whole 8 KB page to the WAL. A time-ordered id
 * (UUIDv7, ObjectID.generateTimeOrdered: the time in milliseconds, then 74
 * random bits) lands next to the one before it, on a page already in
 * memory and already in the WAL since the checkpoint.
 *
 * Measured on Postgres 15, on a MonitorFeed-shaped table of 4M rows, with
 * 10,000 inserts after each checkpoint:
 *   - WAL per insert fell from 8.3 KB to 3.6 KB;
 *   - full-page images per insert fell from 1.66 to 0.87;
 *   - inserts were 13 to 22% quicker.
 *
 * The cost falls on a table that already holds random ids. The new ids
 * fall inside the range of the old ones, not at its end. Postgres fills an
 * index page to 90% before splitting it only at the index's very end;
 * anywhere else it splits a full page in half. So the pages the new ids
 * fill stay half full. That costs about 56 bytes of primary key per new row
 * instead of about 41, some 4% more of what a row takes in all. A table
 * that has only time-ordered ids fills its pages to 90%, and its primary
 * key is about a fifth smaller than with random ids.
 *
 * Mark a table that gains a row per event and rarely changes a row once
 * written: a feed, a state or status timeline, a log. Only rows written
 * from here on take the new ids. Rows already written keep theirs, and a
 * table may hold both kinds, as an id's kind means nothing to any reader.
 * A row inserted by SQL that names no id still takes the column's random
 * default.
 *
 * Do not mark a table whose ids are cut short to tell rows apart: the first
 * 8 characters of a time-ordered id are the same for every row made in the
 * same 65.5 seconds. An AI run's branch is named after the first 8
 * characters of the run's id (CodeFixPullRequestOpener.isBranchOfRun), so
 * AIRun keeps random ids. A time-ordered id also says when its row was
 * made, as the row's createdAt already does to whoever may read the row.
 *
 * DatabaseBaseModel's BeforeInsert listener stamps the id as TypeORM
 * inserts the row, through save() or an INSERT of model instances.
 * createMany stamps it along with the rest of a row's generated values
 * (DatabaseBaseModel.generateIdForNewRow).
 */
export default () => {
  return (ctr: GenericFunction) => {
    ctr.prototype.hasTimeOrderedIds = true;
  };
};
