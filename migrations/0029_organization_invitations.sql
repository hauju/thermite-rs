-- 0028 gave every legacy operator ownership. Keep the oldest operator in
-- charge (prefer a real operator over the shared demo login).
WITH ranked AS (
    SELECT m.user_id, row_number() OVER (ORDER BY u.sub = 'demo', u.created_at, u.id) AS position
    FROM organization_members m JOIN users u ON u.id = m.user_id
    WHERE m.org_id = 1 AND m.role = 'owner'
)
UPDATE organization_members m SET role = 'admin' FROM ranked r
WHERE m.org_id = 1 AND m.user_id = r.user_id AND r.position > 1;

CREATE UNIQUE INDEX organization_members_single_owner
    ON organization_members(org_id) WHERE role = 'owner';

ALTER TABLE organizations ADD COLUMN personal BOOLEAN NOT NULL DEFAULT FALSE;
UPDATE organizations SET personal = TRUE WHERE personal_for IS NOT NULL;
ALTER TABLE organizations ADD CONSTRAINT personal_has_owner
    CHECK (personal = (personal_for IS NOT NULL));

-- Revocation follows the membership even for an administrative SQL removal.
CREATE FUNCTION revoke_member_keys() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE api_keys SET revoked_at = now()
    WHERE user_id = OLD.user_id AND org_id = OLD.org_id AND revoked_at IS NULL;
    RETURN OLD;
END $$;
CREATE TRIGGER revoke_member_keys AFTER DELETE ON organization_members
    FOR EACH ROW EXECUTE FUNCTION revoke_member_keys();

-- Undo direct additions to personal orgs and the old sandbox's automatic joins.
DELETE FROM organization_members m USING organizations o, users u
WHERE m.org_id = o.id AND m.user_id = u.id AND
    ((o.personal AND o.personal_for <> m.user_id)
     OR (u.sub = 'demo' AND o.id <> 1 AND m.role <> 'owner'));
UPDATE api_keys k SET revoked_at = now() WHERE revoked_at IS NULL AND NOT EXISTS
    (SELECT 1 FROM organization_members m WHERE m.user_id = k.user_id AND m.org_id = k.org_id);

-- Same slug allocation for upgrades and concurrent first logins. Retry only
-- slug collisions, never create a second org for the same account.
CREATE FUNCTION ensure_personal_org(account UUID) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    base TEXT;
    candidate TEXT;
    suffix INTEGER := 1;
    org BIGINT;
BEGIN
    SELECT coalesce(nullif(trim(both '-' FROM left(regexp_replace(
        lower(split_part(email, '@', 1)), '[^a-z0-9]+', '-', 'g'), 54)), ''), 'personal')
    INTO STRICT base FROM users WHERE id = account FOR UPDATE;
    SELECT id INTO org FROM organizations WHERE personal_for = account;
    candidate := base;
    LOOP
        BEGIN
            IF org IS NULL THEN
                INSERT INTO organizations(slug, personal, personal_for)
                VALUES (candidate, TRUE, account) RETURNING id INTO org;

            ELSE
                UPDATE organizations SET slug = candidate WHERE id = org
                    AND slug = 'personal-' || replace(account::text, '-', '');
            END IF;
            EXIT;
        EXCEPTION WHEN unique_violation THEN
            suffix := suffix + 1;
            candidate := base || '-' || suffix;
        END;
    END LOOP;
    INSERT INTO organization_members VALUES (org, account, 'owner') ON CONFLICT DO NOTHING;
END $$;
SELECT ensure_personal_org(personal_for) FROM organizations WHERE personal ORDER BY id;

CREATE TABLE organization_invites (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id BIGINT NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    email TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('admin','member')),
    hash TEXT NOT NULL UNIQUE,
    expires_at TIMESTAMPTZ NOT NULL DEFAULT now() + interval '7 days',
    UNIQUE (org_id, email)
);

-- Before organizations the only data a client could access was instance data.
ALTER TABLE oauth_client_approvals DROP CONSTRAINT oauth_client_approvals_pkey,
    ADD COLUMN org_id BIGINT NOT NULL DEFAULT 1 REFERENCES organizations(id) ON DELETE CASCADE;
ALTER TABLE oauth_client_approvals ALTER COLUMN org_id DROP DEFAULT,
    ADD PRIMARY KEY (user_id, client_id, org_id);
