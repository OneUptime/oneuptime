import { JSONObject } from "./JSON";

/*
 * THE SIGNED-IN PERSON'S PERMISSION SNAPSHOTS, AND HOW THEIR BROWSER LEARNS
 * THAT ONE CHANGED (#13705).
 *
 * The Dashboard keeps a copy of what the person holds - their global
 * permissions, and their rows in each project they open - to draw its
 * buttons and pages (Common/UI/Utils/Permission). The server decides every
 * request from its own copy: the browser's only says what to offer.
 *
 * Every answer to a signed-in person used to carry the copy itself, in the
 * `global-permissions` and `project-permissions` response headers, whenever
 * the browser's was out of date. A project's grows with every team the
 * person is in, each team's rows written out again - about 17.5 KB for a
 * team that grants every permission - and a proxy in front of OneUptime
 * refuses an answer whose headers are too big: an AWS Application Load
 * Balancer above 32 KB, whatever it is set to, so every request of a person
 * in two such teams answered 502 there. OneUptime's own ingress refuses
 * them above 64 KB, and many proxies above 4 to 16 KB.
 *
 * Now an answer carries only the hash of each copy that is out of date (the
 * two headers below: 64 characters, however much the person holds), and the
 * browser asks for the copies themselves - in the body of GET
 * /api/permission-snapshot, with the tenantid of the project whose copy it
 * wants. A request still tells the server the hashes of the copies its
 * browser keeps, in the same two headers, so an answer says nothing about
 * them while they are current.
 */

// Where the snapshots are read, under /api.
export const PERMISSION_SNAPSHOT_ROUTE: string = "/permission-snapshot";

/*
 * The hash of the person's global snapshot: in a request, the one its
 * browser keeps; in an answer, the server's, when the two differ.
 */
export const GLOBAL_PERMISSIONS_HASH_HEADER: string = "global-permissions-hash";

// The same, for the person's snapshot in the project the request's tenantid names.
export const PROJECT_PERMISSIONS_HASH_HEADER: string =
  "project-permissions-hash";

/*
 * The headers a server before #13705 sent the snapshots themselves in. No
 * server sends them now. A browser still keeps what one of those servers
 * sends, while an upgrade is under way.
 */
export const GLOBAL_PERMISSIONS_HEADER: string = "global-permissions";
export const PROJECT_PERMISSIONS_HEADER: string = "project-permissions";

/*
 * One snapshot as GET /api/permission-snapshot answers it: serialized as
 * JSONFunctions writes it, with the hash the server knows it by - the hash
 * the browser sends back, so that the server stays quiet while it holds.
 */
export interface PermissionSnapshotWithHash extends JSONObject {
  snapshot: JSONObject;
  hash: string;
}

/*
 * What GET /api/permission-snapshot answers: the person's global snapshot,
 * and their snapshot in the project the request's tenantid names. Null for
 * one there is none of: no project named, or none the person is in.
 */
export interface PermissionSnapshotAnswer extends JSONObject {
  globalPermissions: PermissionSnapshotWithHash | null;
  projectPermissions: PermissionSnapshotWithHash | null;
}
