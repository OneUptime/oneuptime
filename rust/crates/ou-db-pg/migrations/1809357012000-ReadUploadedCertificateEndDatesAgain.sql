-- A custom domain's uploaded certificate has its end date kept with it, which Setup health and the
-- emails to the project's owners read. This server left it out (#17012). Where there is such a
-- domain, the data migration that reads the certificates, which ran before on every database that
-- comes from Node, runs once more.
DELETE FROM public."DataMigrations"
WHERE "name" = 'AddCustomCertificateExpiresAt'
  AND (
    EXISTS (
      SELECT 1 FROM public."StatusPageDomain"
      WHERE "deletedAt" IS NULL
        AND "customCertificate" IS NOT NULL
        AND "customCertificateExpiresAt" IS NULL
    )
    OR EXISTS (
      SELECT 1 FROM public."DashboardDomain"
      WHERE "deletedAt" IS NULL
        AND "customCertificate" IS NOT NULL
        AND "customCertificateExpiresAt" IS NULL
    )
    OR EXISTS (
      SELECT 1 FROM public."FormDomain"
      WHERE "deletedAt" IS NULL
        AND "customCertificate" IS NOT NULL
        AND "customCertificateExpiresAt" IS NULL
    )
  );
