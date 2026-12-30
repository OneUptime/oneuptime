-- Whether people added to a team join at once, without an invitation to accept
-- (GlobalConfig.addTeamMembersWithoutInvitation, #14611): off on every server that exists, until
-- a master admin turns it on. A constant default is added without rewriting the table.
ALTER TABLE public."GlobalConfig"
    ADD COLUMN IF NOT EXISTS "addTeamMembersWithoutInvitation" boolean NOT NULL DEFAULT false;
