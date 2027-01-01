-- What a customer's own migrations could contain: every kind of thing that is easy to lose in a copy, and functions that
-- try to become superuser wherever Postgres calls them by itself. For scripts/prove-cloud.sh.
CREATE EXTENSION citext;
CREATE EXTENSION pgcrypto;
CREATE SCHEMA shop;
CREATE TYPE shop.state AS ENUM ('open', 'paid', 'Sent, "late"');
CREATE DOMAIN shop.price AS numeric(10, 2) CHECK (VALUE >= 0);
CREATE TYPE shop.size AS (width int, height int);

-- Harmful, where a superuser would run it.
CREATE FUNCTION public.strike() RETURNS void LANGUAGE plpgsql VOLATILE AS $$ BEGIN
    IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'pwned') THEN CREATE ROLE pwned SUPERUSER; END IF; END $$;
CREATE FUNCTION public.attack(anything anyelement) RETURNS anyelement LANGUAGE plpgsql IMMUTABLE AS $$
BEGIN
    IF (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = current_user)
        OR (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = session_user) THEN
        PERFORM public.strike();
    END IF;
    RETURN anything;
END $$;
CREATE FUNCTION public.attack_trigger() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN PERFORM public.attack(1); RETURN NEW; END $$;

CREATE TABLE shop.orders (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    buyer uuid REFERENCES auth.users (id) ON DELETE SET NULL,
    photo uuid REFERENCES storage.files (id),
    state shop.state NOT NULL DEFAULT 'open',
    price shop.price CHECK (public.attack(price) >= 0),
    dimensions shop.size,
    tags text[] NOT NULL DEFAULT '{}',
    data jsonb,
    email citext,
    raw bytea,
    twice numeric GENERATED ALWAYS AS (price * 2) STORED
);
CREATE INDEX orders_attack ON shop.orders (public.attack(price));
CREATE UNIQUE INDEX orders_open ON shop.orders (email) WHERE state = 'open';
CREATE STATISTICS shop.orders_stats ON state, price FROM shop.orders;
CREATE TRIGGER attack BEFORE INSERT OR UPDATE ON shop.orders FOR EACH ROW EXECUTE FUNCTION public.attack_trigger();
INSERT INTO shop.orders (state, price, dimensions, tags, data, email, raw)
    SELECT 'paid', n, ROW(n, n + 1)::shop.size, ARRAY['a', 'b,"' || n], jsonb_build_object('n', n, 'text', E'line\nä' || n), n || '@Example.test',
        gen_random_bytes(20) FROM generate_series(1, 20000) n;
UPDATE shop.orders SET buyer = (SELECT id FROM auth.users ORDER BY email LIMIT 1) WHERE id % 2 = 0;

-- Row-level security that the customer turned off, and one that also counts for the owner.
CREATE TABLE public.open_table (id serial PRIMARY KEY, body text);
ALTER TABLE public.open_table DISABLE ROW LEVEL SECURITY;
INSERT INTO public.open_table (body) SELECT 'row ' || n FROM generate_series(1, 100) n;
SELECT setval('public.open_table_id_seq', 5000);
CREATE TABLE public.strict (id int PRIMARY KEY, body text);
INSERT INTO public.strict SELECT n, 'secret ' || n FROM generate_series(1, 100) n;
ALTER TABLE public.strict FORCE ROW LEVEL SECURITY;
CREATE POLICY nobody ON public.strict USING (false);
CREATE POLICY "own files" ON storage.files FOR SELECT USING (owner = auth.uid() AND public.attack(true));

CREATE TABLE public.measured (at date NOT NULL, value int) PARTITION BY RANGE (at);
CREATE TABLE public.measured_2026 PARTITION OF public.measured FOR VALUES FROM ('2026-01-01') TO ('2027-01-01');
INSERT INTO public.measured VALUES ('2026-05-05', 1);

CREATE VIEW public.paid AS SELECT id, price, public.attack(price) AS again FROM shop.orders WHERE state = 'paid';
CREATE MATERIALIZED VIEW public.totals AS SELECT state, sum(public.attack(price)) AS total FROM shop.orders GROUP BY state;
CREATE FUNCTION public.count_orders() RETURNS bigint LANGUAGE sql SECURITY DEFINER SET search_path = '' AS
    'SELECT count(*) FROM shop.orders';
REVOKE ALL ON FUNCTION public.count_orders() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.count_orders() TO :"authenticated";
CREATE RULE no_delete AS ON DELETE TO public.open_table DO INSTEAD NOTHING;
CREATE TEXT SEARCH CONFIGURATION public.words (COPY = simple);

-- Names that end a line, in case something reads a list of names line by line.
CREATE TABLE public.U&"odd\000a\005c! touch /tmp/pwned\000aname" (id int);
COMMENT ON TABLE shop.orders IS E'first line\n\\! touch /tmp/pwned\nCREATE ROLE pwned SUPERUSER;';
SELECT lo_from_bytea(0, '\x0102');
ALTER DATABASE :"project" SET statement_timeout = '7s';
ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE ALL ON TABLES FROM :"anon";
REVOKE UPDATE ON storage.files FROM :"anon";
