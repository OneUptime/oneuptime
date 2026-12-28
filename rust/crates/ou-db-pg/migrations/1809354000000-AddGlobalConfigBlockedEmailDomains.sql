-- The email domains a master admin keeps from signing up (GlobalConfig.blockedEmailDomains,
-- ou_security::email_domain_blocklist): none for the server that exists. A nullable column
-- with no default is added without rewriting the table, and is already there on a database
-- an 18.7 release added it to.
ALTER TABLE public."GlobalConfig" ADD COLUMN IF NOT EXISTS "blockedEmailDomains" text;
