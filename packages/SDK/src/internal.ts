/*
 * @oneuptime/sdk/internal: typed interfaces and descriptors for the
 * internal/admin Postgres models used by OneUptime's own frontends
 * (AdminDashboard, Dashboard, Accounts). Kept separate from the public
 * `@oneuptime/sdk` root (`src/index.ts`) so empty-ACL admin models never
 * leak into the public SDK surface.
 */

export * from "./generated/InternalModels/Index";
