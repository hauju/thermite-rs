CREATE TABLE organizations (
    id BIGSERIAL PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    personal_for UUID UNIQUE REFERENCES users(id) ON DELETE SET NULL
);

CREATE TABLE organization_members (
    org_id BIGINT NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN ('owner', 'admin', 'member')),
    PRIMARY KEY (org_id, user_id)
);
CREATE INDEX organization_members_user ON organization_members(user_id);

-- Preserve the old operators' access. On a fresh instance this org is empty
-- and reserved for the configured demo feed. New signups never join it.
INSERT INTO organizations (slug) VALUES ('instance');
INSERT INTO organization_members SELECT 1, id, 'owner' FROM users;

-- The first-login hook runs only for new accounts.
WITH personal AS (
    INSERT INTO organizations (slug, personal_for)
    SELECT 'personal-' || replace(id::text, '-', ''), id FROM users
    RETURNING id, personal_for
)
INSERT INTO organization_members SELECT id, personal_for, 'owner' FROM personal;

ALTER TABLE projects ADD COLUMN org_id BIGINT NOT NULL DEFAULT 1 REFERENCES organizations(id);
ALTER TABLE projects ALTER COLUMN org_id DROP DEFAULT;
CREATE INDEX projects_org ON projects(org_id);

ALTER TABLE api_keys ADD COLUMN org_id BIGINT NOT NULL DEFAULT 1 REFERENCES organizations(id) ON DELETE CASCADE,
                     ADD COLUMN client_id TEXT;
ALTER TABLE api_keys ALTER COLUMN org_id DROP DEFAULT;
-- Prior OAuth tokens were named after the registered client.
UPDATE api_keys k SET client_id = c.client_id FROM oauth_clients c
 WHERE right(k.name, length(c.client_id) + 3) = ' (' || c.client_id || ')';
CREATE UNIQUE INDEX api_keys_live_grant ON api_keys(org_id, hash) WHERE revoked_at IS NULL;

ALTER TABLE oauth_codes ADD COLUMN org_ids BIGINT[] NOT NULL DEFAULT '{1}';
ALTER TABLE oauth_codes ALTER COLUMN org_ids DROP DEFAULT;
