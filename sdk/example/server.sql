-- The tables of `scripts/sdk-server-test.sh`.
CREATE TYPE mood AS ENUM ('new', 'great', 'bad');
CREATE TABLE notes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner uuid NOT NULL DEFAULT auth.uid() REFERENCES auth.users (id) ON DELETE CASCADE,
    body text NOT NULL,
    stars int,
    mood mood NOT NULL DEFAULT 'new',
    "order" text,
    "it's, ""hard""" text,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON notes (owner);
CREATE TABLE pairs (shop text, id int, note text, PRIMARY KEY (shop, id));
CREATE TABLE unwatched (id int PRIMARY KEY);
