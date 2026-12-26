-- When OneUptime itself archived an item of the asset inventory (InventoryItem.autoArchivedAt, not
-- in the model): an item people wrote on is archived instead of deleted once what it stands for is
-- gone, and is back in the list when that is seen again, unless a person archived it (#20444).
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."InventoryItem" ADD COLUMN IF NOT EXISTS "autoArchivedAt" timestamp with time zone;
