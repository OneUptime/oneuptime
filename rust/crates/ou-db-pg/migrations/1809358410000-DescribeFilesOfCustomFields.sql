-- A File and a Multiple files custom field hold each file as its id, name, type and size, as the
-- file itself says them: that is how it is shown and downloaded (#18602). Values that this server
-- stored as they were sent get what is missing from the files they name, where those are of the
-- record's own project. A value that names no such file stays as it is.
DO $$
DECLARE
  kind record;
BEGIN
  FOR kind IN
    SELECT *
    FROM (VALUES
      ('Incident', 'IncidentCustomField'),
      ('IncidentTemplate', 'IncidentCustomField'),
      ('Alert', 'AlertCustomField'),
      ('Monitor', 'MonitorCustomField'),
      ('MonitorTemplate', 'MonitorCustomField'),
      ('ScheduledMaintenance', 'ScheduledMaintenanceCustomField'),
      ('ScheduledMaintenanceTemplate', 'ScheduledMaintenanceCustomField'),
      ('StatusPage', 'StatusPageCustomField'),
      ('OnCallDutyPolicy', 'OnCallDutyPolicyCustomField'),
      ('Team', 'TeamCustomField'),
      ('ProjectUserProfile', 'TeamMemberCustomField'),
      ('InventoryItem', 'InventoryItemCustomField'),
      ('SecurityCase', 'SecurityCaseCustomField'),
      ('Service', 'ServiceCustomField')
    ) AS kinds (records, fields)
  LOOP
    EXECUTE format(
      $update$
        UPDATE public.%1$I AS record
        SET "customFields" = record."customFields" || described."values"
        FROM (
          SELECT field_value."recordId",
            jsonb_object_agg(field_value."name", field_value."value") AS "values"
          FROM (
            SELECT entry."recordId", entry."name",
              CASE WHEN entry."isInList"
                THEN jsonb_agg(file_entry."value" ORDER BY entry."position")
                ELSE jsonb_agg(file_entry."value") -> 0
              END AS "value"
            FROM (
              SELECT holder."_id" AS "recordId", holder."projectId", field."name",
                jsonb_typeof(holder."customFields" -> field."name") = 'array' AS "isInList",
                listed."value", listed."position",
                -- The id by itself, or { "fileId": the id }, or the file with its _id.
                CASE jsonb_typeof(listed."value")
                  WHEN 'object' THEN COALESCE(
                    listed."value" -> 'fileId', listed."value" -> '_id', listed."value" -> 'id',
                    listed."value"
                  )
                  ELSE listed."value"
                END AS "id"
              FROM public.%2$I AS field
              JOIN public.%1$I AS holder
                ON holder."projectId" = field."projectId"
                AND jsonb_typeof(holder."customFields") = 'object'
                AND jsonb_exists(holder."customFields", field."name")
              CROSS JOIN LATERAL jsonb_array_elements(
                CASE jsonb_typeof(holder."customFields" -> field."name")
                  WHEN 'array' THEN holder."customFields" -> field."name"
                  ELSE jsonb_build_array(holder."customFields" -> field."name")
                END
              ) WITH ORDINALITY AS listed ("value", "position")
              WHERE field."deletedAt" IS NULL
                AND field."customFieldType" IN ('File', 'MultipleFiles')
            ) AS entry
            -- An id is a text, or { "_type": "ObjectID", "value": the text }.
            CROSS JOIN LATERAL (
              SELECT btrim(COALESCE(entry."id" ->> 'value', entry."id" #>> '{}')) AS "text"
            ) AS id
            LEFT JOIN public."File" AS file
              ON file."_id" = CASE
                WHEN id."text" ~* '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
                THEN id."text"::uuid
              END
              AND file."projectId" = entry."projectId"
              AND file."deletedAt" IS NULL
            CROSS JOIN LATERAL (
              SELECT CASE
                WHEN file."_id" IS NULL THEN entry."value"
                ELSE jsonb_build_object(
                  'fileId', file."_id",
                  'name', COALESCE(NULLIF(file."name", ''), file."_id"::text),
                  'fileType', file."fileType",
                  'size', octet_length(file."file")
                )
              END AS "value"
            ) AS file_entry
            GROUP BY entry."recordId", entry."name", entry."isInList"
            HAVING count(file."_id") > 0
          ) AS field_value
          GROUP BY field_value."recordId"
        ) AS described
        WHERE record."_id" = described."recordId"
          AND record."customFields" IS DISTINCT FROM record."customFields" || described."values"
      $update$,
      kind.records, kind.fields
    );
  END LOOP;
END
$$;
