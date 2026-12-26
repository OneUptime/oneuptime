-- What an AI insight is about, so that whoever may read that reads the insight (#18911): a resource
-- of any kind or the project itself, the table that is kept in, and the data store a table is in.
-- All three are empty where nobody could tell. The insight is then for those who read the whole
-- project.
ALTER TABLE public."AIInsight"
    ADD COLUMN IF NOT EXISTS "resourceId" uuid,
    ADD COLUMN IF NOT EXISTS "resourceType" character varying(100),
    ADD COLUMN IF NOT EXISTS "dataStoreId" uuid;
