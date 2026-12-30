-- The monitor type an owner rule and a privacy rule of incidents and alerts match by (#22162), as
-- their label rules have it: what a certificate monitor opens belongs to the platform team.
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."IncidentOwnerRule"
    ADD COLUMN IF NOT EXISTS "monitorType" character varying(100);

ALTER TABLE public."AlertOwnerRule"
    ADD COLUMN IF NOT EXISTS "monitorType" character varying(100);

ALTER TABLE public."IncidentPrivacyRule"
    ADD COLUMN IF NOT EXISTS "monitorType" character varying(100);

ALTER TABLE public."AlertPrivacyRule"
    ADD COLUMN IF NOT EXISTS "monitorType" character varying(100);
