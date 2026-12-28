-- Post-18.7.0 TypeORM migration (#13807) bridged for upgrades from OneUptime 18.7.0 (#14395).
CREATE TABLE IF NOT EXISTS public."EnterpriseLicenseAccessLink" (
    "_id" uuid NOT NULL DEFAULT uuid_generate_v4(),
    "createdAt" timestamp with time zone NOT NULL DEFAULT now(),
    "updatedAt" timestamp with time zone NOT NULL DEFAULT now(),
    "deletedAt" timestamp with time zone,
    "version" integer NOT NULL,
    "createdByActorType" character varying(100),
    "createdByActorId" uuid,
    "lastModifiedAt" timestamp with time zone,
    "lastModifiedByActorType" character varying(100),
    "lastModifiedByActorId" uuid,
    "lastModifiedByUserId" uuid,
    "enterpriseLicenseId" uuid NOT NULL,
    "email" character varying(100) NOT NULL,
    "tokenHash" character varying(100) NOT NULL,
    "expiresAt" timestamp with time zone NOT NULL,
    "revokedAt" timestamp with time zone,
    "lastUsedAt" timestamp with time zone,
    CONSTRAINT "UQ_8245fbf929c3e702d81b0d54739" UNIQUE ("tokenHash"),
    CONSTRAINT "PK_ba3f55b3c92e521304fdd73f9bf" PRIMARY KEY ("_id")
);
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_ee72f7444050570ab804a0a475" ON public."EnterpriseLicenseAccessLink" ("enterpriseLicenseId", "createdAt");
CREATE TABLE IF NOT EXISTS public."EnterpriseLicenseActivity" (
    "_id" uuid NOT NULL DEFAULT uuid_generate_v4(),
    "createdAt" timestamp with time zone NOT NULL DEFAULT now(),
    "updatedAt" timestamp with time zone NOT NULL DEFAULT now(),
    "deletedAt" timestamp with time zone,
    "version" integer NOT NULL,
    "createdByActorType" character varying(100),
    "createdByActorId" uuid,
    "lastModifiedAt" timestamp with time zone,
    "lastModifiedByActorType" character varying(100),
    "lastModifiedByActorId" uuid,
    "lastModifiedByUserId" uuid,
    "enterpriseLicenseId" uuid NOT NULL,
    "activityType" character varying(100) NOT NULL,
    "reminderStage" character varying(100),
    "dedupKey" character varying(100),
    "recipients" jsonb,
    "deliveryStatus" character varying(100),
    "licenseExpiresAt" timestamp with time zone,
    "actorEmail" character varying(100),
    "instanceId" character varying(100),
    CONSTRAINT "PK_8a606473f9732426db0588e7d4c" PRIMARY KEY ("_id")
);
CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_bfb611f93d0e43ba6de738ff1b" ON public."EnterpriseLicenseActivity" ("enterpriseLicenseId", "dedupKey");
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_7bc638ee18ee0ca8e6bf9036b9" ON public."EnterpriseLicenseActivity" ("enterpriseLicenseId", "createdAt");
ALTER TABLE public."EnterpriseLicense" ADD COLUMN IF NOT EXISTS "otherContactEmails" character varying(500);
ALTER TABLE public."EnterpriseLicense" ADD COLUMN IF NOT EXISTS "isLicenseEmailPending" boolean NOT NULL DEFAULT false;
ALTER TABLE public."EnterpriseLicense" ADD COLUMN IF NOT EXISTS "customerNotifiedExpiresAt" timestamp with time zone;
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'FK_09235788742ff0c9c16ea6df72f') THEN
        ALTER TABLE public."EnterpriseLicenseAccessLink" ADD CONSTRAINT "FK_09235788742ff0c9c16ea6df72f" FOREIGN KEY ("enterpriseLicenseId") REFERENCES public."EnterpriseLicense"("_id") ON DELETE CASCADE ON UPDATE NO ACTION NOT VALID;
    END IF;
END $$;
ALTER TABLE public."EnterpriseLicenseAccessLink" VALIDATE CONSTRAINT "FK_09235788742ff0c9c16ea6df72f";
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'FK_f05342f8ee8f9746b8ce5cd542d') THEN
        ALTER TABLE public."EnterpriseLicenseActivity" ADD CONSTRAINT "FK_f05342f8ee8f9746b8ce5cd542d" FOREIGN KEY ("enterpriseLicenseId") REFERENCES public."EnterpriseLicense"("_id") ON DELETE CASCADE ON UPDATE NO ACTION NOT VALID;
    END IF;
END $$;
ALTER TABLE public."EnterpriseLicenseActivity" VALIDATE CONSTRAINT "FK_f05342f8ee8f9746b8ce5cd542d";
