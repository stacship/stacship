-- What this example tries out in a project's database. PROJECT stands for the project's name. Runs as the superuser.
CREATE SCHEMA proof_work;
CREATE TABLE proof_work.outbox (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    -- The transaction that made the change. Only its own server knows who that was.
    xid xid8 NOT NULL DEFAULT pg_current_xact_id(),
    rule text NOT NULL,
    source text NOT NULL,
    event text NOT NULL,
    -- One key or a list of them. Null means more than fit.
    keys jsonb,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX outbox_xid ON proof_work.outbox (xid);
REVOKE ALL ON SCHEMA proof_work FROM PUBLIC;
GRANT USAGE ON SCHEMA proof_work TO "PROJECT_login", "PROJECT_owner", "PROJECT_anon", "PROJECT_authenticated", "PROJECT_service";
GRANT SELECT, DELETE ON proof_work.outbox TO "PROJECT_login";

-- Arguments: the rule, then the columns of the table's key.
CREATE FUNCTION proof_work.record() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = '' AS $$
DECLARE changed jsonb;
BEGIN
    IF TG_OP = 'DELETE' THEN changed := pg_catalog.to_jsonb(OLD); ELSE changed := pg_catalog.to_jsonb(NEW); END IF;
    INSERT INTO proof_work.outbox (rule, source, event, keys)
    SELECT TG_ARGV[0], TG_TABLE_SCHEMA || '.' || TG_TABLE_NAME, pg_catalog.lower(TG_OP),
        pg_catalog.jsonb_object_agg(name, changed -> name)
    FROM pg_catalog.unnest(TG_ARGV) WITH ORDINALITY AS arg (name, place) WHERE place > 1;
    RETURN NULL;
END $$;

-- For people who watch the table: one line for each statement, however many rows it changed.
CREATE FUNCTION proof_work.record_all() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = '' AS $$
DECLARE keys jsonb;
BEGIN
    SELECT pg_catalog.jsonb_agg(pg_catalog.to_jsonb(c) -> TG_ARGV[0]) INTO keys FROM (SELECT * FROM changed LIMIT 1001) c;
    IF keys IS NOT NULL THEN
        INSERT INTO proof_work.outbox (rule, source, event, keys)
        VALUES ('live', TG_TABLE_SCHEMA || '.' || TG_TABLE_NAME, pg_catalog.lower(TG_OP),
            CASE WHEN pg_catalog.jsonb_array_length(keys) <= 1000 THEN keys END);
    END IF;
    RETURN NULL;
END $$;

-- The current transaction, if it has lines.
CREATE FUNCTION proof_work.changed() RETURNS text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = '' AS $$
    SELECT xid::pg_catalog.text FROM proof_work.outbox
    WHERE xid OPERATOR(pg_catalog.=) pg_catalog.pg_current_xact_id_if_assigned() LIMIT 1 $$;
