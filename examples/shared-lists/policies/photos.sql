-- A path starts with the list's ID, so whoever is on the list sees, adds and deletes its photos.
CREATE POLICY people_read ON storage.files FOR SELECT
    USING (bucket = 'photos' AND split_part(path, '/', 1) IN (SELECT my_lists()::text));
CREATE POLICY people_add ON storage.files FOR INSERT
    WITH CHECK (bucket = 'photos' AND split_part(path, '/', 1) IN (SELECT my_lists()::text));
CREATE POLICY people_delete ON storage.files FOR DELETE
    USING (bucket = 'photos' AND split_part(path, '/', 1) IN (SELECT my_lists()::text));
