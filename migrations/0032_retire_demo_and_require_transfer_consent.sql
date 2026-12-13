-- Record first signup before deleting demo. An empty users table after an
-- upgrade or account deletion must never reopen first-run registration.
CREATE TABLE instance_bootstrap (
    id SMALLINT PRIMARY KEY CHECK (id = 1),
    first_signup_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
INSERT INTO instance_bootstrap SELECT 1, created_at FROM users ORDER BY created_at LIMIT 1;

-- A visitor could have created personal projects. Keep their history isolated
-- from instance members, public boards and the operator's alert destinations.
WITH personal AS (
    SELECT o.id FROM organizations o JOIN users u ON u.id = o.personal_for
    WHERE u.sub = 'demo'
), archive AS (
    INSERT INTO organizations (slug)
    SELECT 'retired-demo-' || gen_random_uuid()
    WHERE EXISTS (SELECT 1 FROM projects JOIN personal ON personal.id = projects.org_id)
    RETURNING id
), retired AS (
    UPDATE projects SET org_id = archive.id, alert_email = NULL, alert_webhook = NULL
    FROM archive, personal WHERE projects.org_id = personal.id
    RETURNING projects.id
)
DELETE FROM project_keys USING retired WHERE project_keys.project_id = retired.id;

-- personal_has_owner forbids the FK's SET NULL. 0030 already demoted demo
-- in existing teams. Only empty teams it owned again after 0030 qualify below.
DELETE FROM organizations o USING users u
WHERE u.sub = 'demo' AND o.personal_for = u.id;

DELETE FROM organizations o USING organization_members m, users u
WHERE u.sub = 'demo' AND m.user_id = u.id AND m.org_id = o.id AND o.id <> 1
  AND m.role = 'owner'
  AND NOT EXISTS (SELECT FROM projects WHERE org_id = o.id)
  AND NOT EXISTS (SELECT FROM organization_members WHERE org_id = o.id AND user_id <> u.id);

-- Memberships (including sent invitations), keys, OAuth codes and approvals,
-- and passkeys cascade. Activity actors and analysis sources are display text.
DELETE FROM users WHERE sub = 'demo';

CREATE TABLE organization_transfers (
    org_id BIGINT PRIMARY KEY,
    id UUID NOT NULL DEFAULT gen_random_uuid(),
    proposed_by UUID NOT NULL,
    target UUID NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL DEFAULT now() + interval '7 days',
    FOREIGN KEY (org_id, proposed_by) REFERENCES organization_members(org_id, user_id) ON DELETE CASCADE,
    FOREIGN KEY (org_id, target) REFERENCES organization_members(org_id, user_id) ON DELETE CASCADE
);
