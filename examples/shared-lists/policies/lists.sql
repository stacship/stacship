-- The owner decides about a list and who is on it. `owner` is here as well, because a new list isn't in my_lists() yet.
CREATE POLICY people_read ON lists FOR SELECT
    USING (owner = (SELECT auth.uid()) OR id IN (SELECT my_lists()));
CREATE POLICY anyone_starts_one ON lists FOR INSERT WITH CHECK (owner = (SELECT auth.uid()));
CREATE POLICY owner_renames ON lists FOR UPDATE
    USING (owner = (SELECT auth.uid())) WITH CHECK (owner = (SELECT auth.uid()));
CREATE POLICY owner_deletes ON lists FOR DELETE USING (owner = (SELECT auth.uid()));

CREATE POLICY people_read ON members FOR SELECT USING (list_id IN (SELECT my_lists()));
CREATE POLICY owner_shares ON members FOR INSERT
    WITH CHECK (EXISTS (SELECT FROM lists WHERE lists.id = list_id AND lists.owner = (SELECT auth.uid())));
CREATE POLICY owner_stops_sharing ON members FOR DELETE
    USING (EXISTS (SELECT FROM lists WHERE lists.id = list_id AND lists.owner = (SELECT auth.uid())));
CREATE POLICY anyone_leaves ON members FOR DELETE USING (email = (SELECT my_email()));

-- Everyone on a list does everything with what's on it.
CREATE POLICY people_do_all ON items
    USING (list_id IN (SELECT my_lists())) WITH CHECK (list_id IN (SELECT my_lists()));
