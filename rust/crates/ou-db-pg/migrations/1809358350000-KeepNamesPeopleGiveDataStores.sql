-- What its source last called a data store (DataStore.nameAtSource, not in the model): discovery
-- writes a new name of the source over the store's only while the two are the same, so a name a
-- person gave stays (#18785). The stores discovery keeps in step start with the name they have.
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."DataStore" ADD COLUMN IF NOT EXISTS "nameAtSource" character varying(500);
UPDATE public."DataStore" SET "nameAtSource" = "name"
WHERE "nameAtSource" IS NULL
  AND "discoveredFrom" IN ('Cloud inventory', 'Cloud read', 'Database product', 'Service map');
