-- The monitor type an alert label rule and an incident label rule match by (#13775), as an alert
-- grouping rule has it: every alert of an SSL certificate monitor gets the label its states are for.
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."AlertLabelRule"
    ADD COLUMN IF NOT EXISTS "monitorType" character varying(100);

ALTER TABLE public."IncidentLabelRule"
    ADD COLUMN IF NOT EXISTS "monitorType" character varying(100);
