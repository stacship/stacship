// Only compiled, never run: each line that has to be an error says so, and `tsc` complains when it isn't one.
import type { Json, Tables } from "./written/tables";

type Menu = Tables["menus"]["Row"];
type NewMenu = Tables["menus"]["Insert"];

declare const menu: Menu;
export const title: string = menu.title;
export const status: "open" | "in progress" | "class" | "length" | "" | "2nd" | "it's $5" | "Größe" | "日本" = menu.status;
export const history: Menu["status"][] | null = menu.history;
export const details: Json = menu.details;
export const taxed: number = (menu.tax ?? 0) + menu.id;
export const rates: number[] = menu.rates;
// @ts-expect-error It can be empty.
export const due: string = menu.due;
// @ts-expect-error There is no such column.
export const wrong = menu.titel;
// @ts-expect-error There is no such table.
export type Wrong = Tables["menu"];

export const least: NewMenu = { title: "Lunch", amount: 1, price: 2, tags: [], details: { a: [1, null] } };
export const more: NewMenu = { ...least, due: null, status: "2nd", created_at: "2027-01-01T10:00:00Z" };
// @ts-expect-error `title` is missing.
export const incomplete: NewMenu = { amount: 1, price: 2, tags: [], details: null };
// @ts-expect-error Postgres fills it.
export const own: NewMenu = { ...least, id: 5 };
// @ts-expect-error It isn't one of the values.
export const other: NewMenu = { ...least, status: "closed" };
export const change: Tables["menus"]["Update"] = { status: "class" };
// @ts-expect-error A view with sums can't be changed.
export const total: Tables["menu_totals"]["Insert"] = { total: 5 };

export const item: Tables["Order Items"]["Insert"] = { "menu-id": 1, menu_id: 1, "it's $5\\": "x", 日本: "x", class: null };
export const empty: Tables["order_items"]["Insert"] = {};

// The client with these tables.
import { type Client, createClient, type Page, type User } from "../dist/client";

const app: Client<Tables> = createClient<Tables>({ url: "https://api.example.com", key: "stacship_public_" });
const menus = app.from("menus");
export const page: Promise<{ title: string; id: number }[]> = menus.select("title", "id").then(({ rows }) => rows);
export const first: Promise<Menu | null> = menus.eq("status", "class").order("price", "desc").first();
export const count: Promise<number> = menus.insert(least);
export const added: Promise<{ id: number }> = menus.insert(least, ["id"]);
export const both: Promise<Menu[]> = menus.insert([least, more], "*");
export const changed: Promise<{ title: string }[]> = menus.eq("id", 5).update(change, ["title"]);
export const stop: () => void = app.live.rows(menus.select("title"), (rows) => rows.map(({ title }) => title.length));
export const person: User | null = app.auth.user;
// @ts-expect-error There is no such table.
app.from("menu");
// @ts-expect-error There is no such column.
menus.select("titel");
// @ts-expect-error There is no such column.
menus.eq("titel", "x");
// @ts-expect-error A title is a text.
menus.eq("title", 5);
// @ts-expect-error It isn't one of the values.
menus.in("status", ["closed"]);
// @ts-expect-error There is no such column.
menus.order("titel");
// @ts-expect-error `title` is missing.
menus.insert({ price: 5 });
// @ts-expect-error There is no such column.
menus.eq("id", 5).update({ titel: "x" });
// @ts-expect-error It wasn't asked for.
export const price: Promise<number> = menus.select("title").then(({ rows }) => rows[0]!.price);
// @ts-expect-error A view with sums can't be changed.
app.from("menu_totals").insert({ total: 5 });
// @ts-expect-error `password` is missing.
app.auth.signIn({ email: "ann@example.test" });
// @ts-expect-error There is no such provider.
app.auth.signInWith("facebook", "https://example.com");
// @ts-expect-error Not a part of the SDK for apps.
menus.address();

// Without types of tables, every name is right.
export const any: Promise<Page<Record<string, unknown>>> = createClient({ url: "", key: "" }).from("x").eq("y", 5).then((page) => page);
