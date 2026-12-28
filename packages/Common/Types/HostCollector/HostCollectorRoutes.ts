/*
 * Try again on a host's collector card: POST /host/:id/<this> sends the host
 * the config that failed on it again (HostAPI). The Dashboard and the server
 * name it from here.
 */
export const TRY_COLLECTOR_CONFIG_AGAIN_ROUTE: string =
  "try-collector-config-again";

/*
 * Try again on an agentless (probe-monitored) host: POST /host/:id/<this>
 * clears halted collection errors (such as AuthFailed / UntrustedIdentity
 * after the user fixed credentials or trusted a fingerprint) and schedules
 * an immediate poll on the assigned probe (#13575).
 */
export const RETRY_PROBE_COLLECTION_ROUTE: string = "retry-probe-collection";
