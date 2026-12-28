-- A project that had turned Keep Masked Samples off kept the samples its findings held already, and
-- one that had turned Keep Failing Rows off could keep the rows of a check that ran at that moment
-- (#20586). Neither holds any from here on: the server empties them when the switch is turned off
-- (ou_domain_platform::kept_by_choice). Nobody edited these rows, so "updatedAt" stays.
UPDATE public."DataStoreFinding" AS finding
SET "maskedSamples" = '[]'::jsonb
FROM public."DataSecuritySetting" AS setting
WHERE setting."projectId" = finding."projectId" AND NOT setting."keepMaskedSamples"
  AND setting."deletedAt" IS NULL AND finding."maskedSamples" <> '[]'::jsonb;

UPDATE public."DataCheck" AS "check"
SET "failingRowsSample" = NULL
FROM public."DataObservabilitySetting" AS setting
WHERE setting."projectId" = "check"."projectId" AND NOT setting."keepFailingRows"
  AND setting."deletedAt" IS NULL AND "check"."failingRowsSample" IS NOT NULL
  AND "check"."deletedAt" IS NULL;
