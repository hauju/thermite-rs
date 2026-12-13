-- Earlier signups have no reliable invitation history.
ALTER TABLE users ADD COLUMN joined_via_invite BOOLEAN NOT NULL DEFAULT FALSE;

-- Only an owner can grant admin. A transfer keeps the old owner's member
-- invitations live, but must withdraw any outstanding admin grants.
DELETE FROM organization_invites i USING organization_members m
WHERE i.org_id = m.org_id AND i.invited_by = m.user_id
  AND i.role = 'admin' AND m.role <> 'owner';

CREATE OR REPLACE FUNCTION revoke_demoted_invites() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM organization_invites
    WHERE org_id = OLD.org_id AND invited_by = OLD.user_id
      AND (NEW.role = 'member' OR role = 'admin');
    RETURN NEW;
END $$;

DROP TRIGGER revoke_demoted_invites ON organization_members;
CREATE TRIGGER revoke_demoted_invites AFTER UPDATE OF role ON organization_members
    FOR EACH ROW WHEN (OLD.role <> NEW.role AND NEW.role <> 'owner')
    EXECUTE FUNCTION revoke_demoted_invites();
