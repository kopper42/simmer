-- Session revocation epochs.
--
-- OPERATIONAL STATE, NOT INDEX DATA: unlike the recipe tables this cannot be rebuilt from
-- the Git repository. Rebuilding or recreating the database logs every user out, on
-- purpose: the global epoch below starts at a random value, so cookies issued against an
-- older database never match (otherwise per-user revocations would be forgotten and
-- revoked cookies would become valid again).
--
-- uid   = lowercase LDAP uid, or '*' for the global epoch (not a valid uid)
-- epoch = sessions are valid only while the epoch in the cookie equals this value;
--         a missing per-user row means epoch 0.
CREATE TABLE session_epochs (
    uid        text PRIMARY KEY,
    epoch      bigint NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

INSERT INTO session_epochs (uid, epoch) VALUES ('*', (floor(random() * 9e15))::bigint + 1);
