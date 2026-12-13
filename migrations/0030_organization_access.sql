-- 0029 did not record who sent an invite. Those links cannot be checked
-- against current membership (and may have come from the public demo).
DELETE FROM organization_invites;
ALTER TABLE organization_invites
    ADD COLUMN invited_by UUID NOT NULL,
    ADD FOREIGN KEY (org_id, invited_by) REFERENCES organization_members(org_id, user_id)
        ON DELETE CASCADE;
CREATE INDEX organization_invites_email ON organization_invites(email);

CREATE FUNCTION revoke_demoted_invites() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM organization_invites WHERE org_id = OLD.org_id AND invited_by = OLD.user_id;
    RETURN NEW;
END $$;
CREATE TRIGGER revoke_demoted_invites AFTER UPDATE OF role ON organization_members
    FOR EACH ROW WHEN (OLD.role <> 'member' AND NEW.role = 'member')
    EXECUTE FUNCTION revoke_demoted_invites();

UPDATE organization_members m SET role = 'member'
FROM users u, organizations o
WHERE u.id = m.user_id AND u.sub = 'demo' AND o.id = m.org_id AND NOT o.personal;

DELETE FROM oauth_client_approvals a WHERE NOT EXISTS (
    SELECT 1 FROM organization_members m WHERE m.org_id = a.org_id AND m.user_id = a.user_id
);
ALTER TABLE oauth_client_approvals
    ADD FOREIGN KEY (org_id, user_id) REFERENCES organization_members(org_id, user_id)
        ON DELETE CASCADE;
