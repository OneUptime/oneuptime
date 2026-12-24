-- A file somebody sent with a form is described by its id, name, type and size, in the form's
-- submission and in the custom fields of the incident, alert or maintenance event made from it.
-- Until #17452 this server named the size "sizeInBytes", which nothing reads, so those files show
-- as 0 B (#17078). They get "size", as Node wrote it. The name is looked for where a file's
-- description has it, after the id and the type: jsonb puts the shorter names of an object first,
-- and in a text a quote has a backslash before it, so nothing else is taken for one.
DO $$
DECLARE
  described constant text :=
    '("fileId": "[0-9a-f-]{36}", "fileType": "(?:[^"\\]|\\.)*", )"sizeInBytes": ';
  named constant text := '\1"size": ';
BEGIN
  UPDATE public."FormSubmission"
  SET "answers" = regexp_replace("answers"::text, described, named, 'g')::jsonb
  WHERE "answers"::text ~ described;

  UPDATE public."Incident" AS record
  SET "customFields" = regexp_replace(record."customFields"::text, described, named, 'g')::jsonb
  FROM public."FormSubmission" AS submission
  WHERE submission."incidentId" = record."_id" AND record."customFields"::text ~ described;

  UPDATE public."Alert" AS record
  SET "customFields" = regexp_replace(record."customFields"::text, described, named, 'g')::jsonb
  FROM public."FormSubmission" AS submission
  WHERE submission."alertId" = record."_id" AND record."customFields"::text ~ described;

  UPDATE public."ScheduledMaintenance" AS record
  SET "customFields" = regexp_replace(record."customFields"::text, described, named, 'g')::jsonb
  FROM public."FormSubmission" AS submission
  WHERE submission."scheduledMaintenanceId" = record."_id"
    AND record."customFields"::text ~ described;
END
$$;
