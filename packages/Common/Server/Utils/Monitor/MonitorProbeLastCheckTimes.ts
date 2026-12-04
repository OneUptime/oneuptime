/*
 * MONITORPROBE.LASTCHECKTIMES: EACH STEP'S LAST CHECK TIME AND RESPONSE
 * TIME, BESIDE THE CHECK ITSELF (#12493).
 *
 * The Monitors list shows each probe-based monitor's "Last checked" and
 * "Response time". Of each probe's last check of each step
 * (MonitorProbe.lastMonitoringLog: response headers and body, 50-512 KB a
 * step, kept compressed out of line), it reads two fields: monitoredAt and
 * responseTimeInMs (MonitorListTelemetryQuery). To take them out, Postgres
 * decompressed every row's whole log, on every page change, sort, search
 * and live update of the list.
 *
 * lastCheckTimes holds those two fields of each step, by step id, as the
 * log holds them - about 100 bytes a step, kept in the row itself. It is
 * written by the same statements, in the same UPDATE, as the log
 * (MonitorProbeLastResults), behind the same steady-state fence, so the two
 * always agree, and the list reads it instead of the log.
 *
 * It holds the two fields as they are, not the list's two values worked out
 * for the row: a result merges its own step into the log without reading
 * the others, so a value worked out across the steps could not be kept
 * right without reading them; a step's own two fields can. The list works
 * out a monitor's values from them as it did from the log
 * (MonitorListTelemetryUtil.getProbeTelemetry), so it shows the same ones.
 *
 * Null where the log was written without it: rows written before it was
 * there, and writes that clear or prune the log (MonitorProbeService). The
 * list then reads the two fields from the log, as before, and the row's
 * next result starts the column from its log.
 *
 * The column is not indexed, so a result's write can still be a HOT update
 * (#11746).
 */

/*
 * Each step's monitoredAt and responseTimeInMs of a log (an SQL expression
 * of type jsonb), by step id, as the Monitors list reads them: a step whose
 * check is not an object counted for nothing, so it is left out; a field a
 * check does not have is null. NULL for a log that is not an object, or has
 * no such step.
 */
export function getLastCheckTimesOfLogSql(log: string): string {
  return `(SELECT jsonb_object_agg(
                   step.key,
                   jsonb_build_object(
                     'monitoredAt', step.value -> 'monitoredAt',
                     'responseTimeInMs', step.value -> 'responseTimeInMs'
                   )
                 )
            FROM jsonb_each(
                   CASE WHEN jsonb_typeof(${log}) = 'object' THEN ${log} ELSE '{}'::jsonb END
                 ) AS step
           WHERE jsonb_typeof(step.value) = 'object')`;
}

/*
 * The SET of lastCheckTimes that goes with storing a result (`result`, a
 * jsonb parameter) as the row's last check of a step (`step`, a text
 * parameter): the step's two fields merged in, as the result is merged into
 * the log. A row without the column yet starts it from the log the UPDATE
 * reads - the log as it was, before the result is merged in, as every SET of
 * an UPDATE reads the row - so the column holds every step the log does.
 */
export function getLastCheckTimesAssignmentSql(data: {
  step: string;
  result: string;
}): string {
  return `"lastCheckTimes" = COALESCE(
             "lastCheckTimes",
             ${getLastCheckTimesOfLogSql('"lastMonitoringLog"')},
             '{}'::jsonb
           ) || jsonb_build_object(
             ${data.step}::text,
             jsonb_build_object(
               'monitoredAt', ${data.result}::jsonb -> 'monitoredAt',
               'responseTimeInMs', ${data.result}::jsonb -> 'responseTimeInMs'
             )
           )`;
}
