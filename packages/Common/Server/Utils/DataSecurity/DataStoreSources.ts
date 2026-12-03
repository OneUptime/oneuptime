/*
 * Where a data store discovery keeps says it came from
 * (DataStore.discoveredFrom), and so what archives it.
 *
 * A file of its own that imports nothing, so a module that copies these
 * into a list as it loads (DataSecurityRunner's projects query) reads them
 * whole whichever module of the services' import cycle loads first
 * (ModuleLoadReadsGuard, #11566).
 */

/*
 * The sweeps: a store one of them found is archived once its source no
 * longer lists it (DataSecurityDiscovery).
 */
export const SWEEP_STORE_SOURCES: ReadonlyArray<string> = [
  "Cloud inventory",
  "Database product",
  "Service map",
];

/*
 * OneUptime declares the store, for data it holds for the project: it is
 * archived once the project holds no such data (DeclaredDataStores).
 */
export const DECLARED_STORE_DISCOVERED_FROM: string = "OneUptime";
