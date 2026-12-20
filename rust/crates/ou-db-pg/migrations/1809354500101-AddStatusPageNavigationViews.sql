ALTER TABLE "StatusPageHeaderLink" ALTER COLUMN "link" DROP NOT NULL;
ALTER TABLE "StatusPageHeaderLink" ADD COLUMN IF NOT EXISTS "navigationPath" character varying(100);
ALTER TABLE "StatusPageHeaderLink" ADD COLUMN IF NOT EXISTS "isHidden" boolean NOT NULL DEFAULT false;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'CHK_status_page_header_link_destination'
          AND conrelid = '"StatusPageHeaderLink"'::regclass
    ) THEN
        ALTER TABLE "StatusPageHeaderLink"
            ADD CONSTRAINT "CHK_status_page_header_link_destination"
            CHECK (
                ("link" IS NOT NULL) <> ("navigationPath" IS NOT NULL)
                AND ("navigationPath" IS NULL OR "navigationPath" ~ '^/(incidents([?]category=[a-zA-Z0-9_-]+)?|announcements|scheduled-events)$')
            ) NOT VALID;
    END IF;
END
$$;

ALTER TABLE "StatusPageHeaderLink" VALIDATE CONSTRAINT "CHK_status_page_header_link_destination";
