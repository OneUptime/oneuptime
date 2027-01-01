-- Whether the address of an account counts as verified although nobody has proved it
-- (User.isEmailUnproved, not in the model): the server could not email it a link when the account
-- was made, or only the own provider of a project vouched for it, which whoever signs up may have.
-- So whoever has used the account since need not be who reads the mailbox. What it is signed in to
-- with ends once somebody proves the address (ou_auth::store::IdentityStore::is_address_unproved).
-- Empty for every other account, and for those of before this release until
-- Repair:AddressesNobodyProvedAreKnown marks them.
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."User"
    ADD COLUMN IF NOT EXISTS "isEmailUnproved" boolean;
