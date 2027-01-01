-- Tables that are hard to write types for. Both SDKs are checked with them.
CREATE TYPE "order status" AS ENUM ('open', 'in progress', 'class', 'length', '', '2nd', 'it''s $5', 'Größe', '日本');
CREATE TYPE color AS ENUM ('red');
CREATE TYPE place AS (street text, number int);
CREATE DOMAIN positive AS int CHECK (VALUE > 0);

CREATE TABLE menus (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    title text NOT NULL,
    status "order status" NOT NULL DEFAULT 'open',
    history "order status"[],
    color color,
    amount positive NOT NULL,
    price numeric(8, 2) NOT NULL,
    tax numeric GENERATED ALWAYS AS (price / 5) STORED,
    rate real,
    rates double precision[] NOT NULL DEFAULT '{}',
    paid boolean NOT NULL DEFAULT false,
    tags text[] NOT NULL,
    grid int[][],
    place place,
    details jsonb NOT NULL,
    notes json[],
    due date,
    created_at timestamptz NOT NULL DEFAULT now(),
    item timestamptz[] NOT NULL DEFAULT '{}',
    seen_at timestamptz
);
COMMENT ON TABLE menus IS E'What people can order\nEvery day';
COMMENT ON COLUMN menus.due IS E'The last day */ `$x`\r} broken';

CREATE TABLE "Order Items" (
    "menu-id" bigint NOT NULL REFERENCES menus,
    menu_id int NOT NULL,
    "class" text,
    "hashCode" int,
    "row" text,
    "json" jsonb,
    "2nd name" text,
    "it's $5\" text,
    "日本" text,
    PRIMARY KEY (menu_id, "menu-id")
);
CREATE TABLE order_items (id uuid PRIMARY KEY DEFAULT gen_random_uuid());
CREATE TABLE "data" (id int PRIMARY KEY);
CREATE TABLE db (id int PRIMARY KEY);
CREATE VIEW menu_totals AS SELECT status, sum(price) AS total FROM menus GROUP BY status;

INSERT INTO menus (title, history, amount, price, rate, rates, tags, grid, place, details, notes, due, created_at, item)
    VALUES ('Lunch', '{open,2nd}', 3, 12, 1, '{1,2.5}', '{a,b}', '{{1,2},{3,4}}', ('Main St', 5), '{"hot": true}',
        ARRAY['1', 'null']::json[], '2027-01-01', '2027-01-01T10:00:00.5Z', '{2027-01-01T10:00:00Z}'),
    ('Dinner', NULL, 1, 9.5, NULL, '{}', '{}', NULL, NULL, 'null', NULL, NULL, '2027-01-02T10:00:00Z', '{}');
