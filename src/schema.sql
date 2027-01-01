-- The requests that wait for you to decide them, one row each. Read them
-- with `sql_query`, in PostgreSQL's syntax; decide them with
-- `approve_request` and `deny_request`, which take them out.
CREATE TABLE requests (
    -- The request's id.
    id            BIGINT      NOT NULL PRIMARY KEY,
    -- When it was made.
    arrived_at    TIMESTAMPTZ NOT NULL,
    -- When it came to you.
    queued_at     TIMESTAMPTZ NOT NULL,
    -- Who makes it: a client, an agent or a tool, by its `type`.
    caller        JSON        NOT NULL,
    -- What it asks for, as 'agents/message'.
    path          TEXT        NOT NULL,
    -- Why, in its caller's words, or NULL where it does not say.
    justification TEXT,
    -- Its body, whole, with any credential in it.
    request       JSON        NOT NULL,
    -- Why your handler decided nothing, or why it could not be forwarded.
    -- NULL where your handler queued it, and where there was no handler.
    error         TEXT
);
