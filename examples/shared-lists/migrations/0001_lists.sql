CREATE TABLE lists (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    owner uuid NOT NULL DEFAULT auth.uid() REFERENCES auth.users (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON lists (owner);

-- Who a list is shared with. By address, so that someone can be added before they have an account.
CREATE TABLE members (
    list_id uuid NOT NULL REFERENCES lists (id) ON DELETE CASCADE,
    email text NOT NULL CHECK (email = lower(email) AND email LIKE '%_@_%'),
    PRIMARY KEY (list_id, email)
);
CREATE INDEX ON members (email);

CREATE TABLE items (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    list_id uuid NOT NULL REFERENCES lists (id) ON DELETE CASCADE,
    text text NOT NULL CHECK (length(text) BETWEEN 1 AND 200),
    done boolean NOT NULL DEFAULT false,
    -- The agent sets both. What nobody has sorted yet comes last.
    section text,
    position integer NOT NULL DEFAULT 1000,
    -- The path of a file in the bucket `photos`. It starts with the list, whose members may see it.
    photo text CHECK (photo LIKE list_id::text || '/%'),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON items (list_id);

-- Policies ask these two. They skip the policies of the tables they read, or `lists` and `members` would ask each
-- other forever. They only ever answer about the person who asks.
CREATE FUNCTION my_email() RETURNS text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
    AS $$ SELECT lower(email) FROM auth.users WHERE id = auth.uid() $$;
CREATE FUNCTION my_lists() RETURNS SETOF uuid LANGUAGE sql STABLE SECURITY DEFINER SET search_path = '' AS $$
    SELECT id FROM public.lists WHERE owner = auth.uid()
    UNION
    SELECT list_id FROM public.members WHERE email = public.my_email()
$$;

-- Whoever watches their lists only hears of a change to a list itself. So sharing one changes it, too.
CREATE FUNCTION touch_list() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = '' AS $$
BEGIN
    UPDATE public.lists SET updated_at = now() WHERE id = coalesce(NEW.list_id, OLD.list_id);
    RETURN NULL;
END $$;
CREATE TRIGGER touch_list AFTER INSERT OR DELETE ON members FOR EACH ROW EXECUTE FUNCTION touch_list();

-- A photo goes with its item, or when the item gets another one.
CREATE FUNCTION delete_photo() RETURNS trigger LANGUAGE plpgsql SET search_path = '' AS $$
BEGIN
    IF TG_OP = 'DELETE' OR NEW.photo IS DISTINCT FROM OLD.photo THEN
        DELETE FROM storage.files WHERE bucket = 'photos' AND path = OLD.photo;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER delete_photo AFTER DELETE OR UPDATE OF photo ON items FOR EACH ROW EXECUTE FUNCTION delete_photo();
