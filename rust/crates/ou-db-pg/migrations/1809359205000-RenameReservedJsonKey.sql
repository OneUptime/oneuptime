-- serde_json, which this server reads JSON with, keeps one key for itself, and people may give any
-- name to what they save. A row whose JSON has that key cannot be read as it was written. It gets
-- the key without its "$", in the columns that people fill in and that something goes through for
-- several projects at once: the data migrations and repairs of an update, the jobs of the worker,
-- and the list of the projects somebody is in.
-- Left out are "Alert" and "Incident", which may be large: the repair that goes through them reads
-- the key as it is.
-- No other row changes. jsonb writes a key as "key": with a space after it, and a quote inside a
-- text has a backslash before it, so that no text is taken for the key.
DO $$
DECLARE
  reserved constant text := '"$serde_json::private::RawValue": ';
  renamed constant text := '"serde_json::private::RawValue": ';
  place record;
BEGIN
  FOR place IN
    SELECT *
    FROM (VALUES
      ('AlertEpisodeOnCallRule', 'workingHours'),
      ('AlertOnCallRule', 'workingHours'),
      ('CloudCostReport', 'recurringInterval'),
      ('Dashboard', 'dashboardViewConfig'),
      ('IncidentEpisodeOnCallRule', 'workingHours'),
      ('IncidentEpisodePublicNote', 'approval'),
      ('IncidentOnCallRule', 'workingHours'),
      ('IncidentPublicNote', 'approval'),
      ('MetricPipelineRule', 'filters'),
      ('Monitor', 'monitorSteps'),
      ('MonitorTemplate', 'monitorSteps'),
      ('MonitorTest', 'monitorSteps'),
      ('NetworkDevice', 'discoveredDetails'),
      ('NetworkDevice', 'snmpOids'),
      ('NetworkDevice', 'snmpV3Auth'),
      ('NetworkDeviceDiscoveryScan', 'snmpConfigs'),
      ('OnCallDutyPolicyScheduleLayer', 'restrictionTimes'),
      ('OnCallDutyPolicyScheduleLayer', 'rotation'),
      ('Project', 'defaultTableColumns'),
      ('Project', 'telemetryRetentionConfig'),
      ('Project', 'welcomeChecklistState'),
      ('RumApplication', 'sessionReplayFrustrationSignals'),
      ('RumApplication', 'sessionReplayNeverRecordPages'),
      ('RumApplication', 'sessionReplayRecordOnlyPages'),
      ('Runbook', 'steps'),
      ('ScheduledMaintenance', 'sendSubscriberNotificationsOnBeforeTheEvent'),
      ('ScheduledMaintenancePublicNote', 'approval'),
      ('ServiceLevelObjective', 'metricQueryConfig'),
      ('StatusPage', 'reportRecurringInterval'),
      ('Workflow', 'graph'),
      ('Workflow', 'triggerArguments')
    ) AS places (records, field)
  LOOP
    EXECUTE format(
      'UPDATE public.%1$I SET %2$I = replace(%2$I::text, $1, $2)::jsonb
       WHERE strpos(%2$I::text, $1) > 0',
      place.records, place.field
    ) USING reserved, renamed;
  END LOOP;
END
$$;
