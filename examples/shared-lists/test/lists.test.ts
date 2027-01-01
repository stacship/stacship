// Three people use the lists as both apps do. Run it with scripts/example-test.sh.
import { afterAll, beforeAll, expect, test } from "bun:test";
import { createClient } from "../web/src/stacship/client.js";
import type { Tables } from "../web/src/stacship/tables";

type List = Tables["lists"]["Row"];
type Item = Tables["items"]["Row"];

const settings = Object.fromEntries(
    (await Bun.file(process.env.EXAMPLE_ENV!).text())
        .split("\n")
        .filter((line) => line.includes("="))
        .map((line) => [line.slice(0, line.indexOf("=")), line.slice(line.indexOf("=") + 1).replace(/^"|"$/g, "")]),
);
const client = () => createClient<Tables>({ url: settings.STACSHIP_URL!, key: settings.STACSHIP_PUBLIC_KEY! });
const [ann, ben, cy] = [client(), client(), client()];
const picture = new Blob(["not really a picture"], { type: "image/png" });
let groceries: string;

/** What someone sees, until it's right. */
class Seen<T> {
    now: T | undefined;
    show = (value: T) => void (this.now = value);

    async until(right: (value: T) => boolean) {
        for (const end = Date.now() + 5000; Date.now() < end; await Bun.sleep(20)) {
            if (this.now !== undefined && right(this.now)) return;
        }
        throw new Error(`Still ${JSON.stringify(this.now)}`);
    }
}

const code = (promise: Promise<unknown>) => promise.then(() => "worked", (error) => error.code);

beforeAll(async () => {
    const password = settings.USER_PASSWORD!;
    await Promise.all([ann, ben, cy].map((app, person) => app.auth.signIn({ email: `${["ann", "ben", "cy"][person]}@example.test`, password })));
    groceries = (await ann.from("lists").insert({ name: "Groceries" }, ["id"])).id;
    await ann.from("items").insert(["Tomatoes", "Bread", "Soap", "Apples"].map((text) => ({ list_id: groceries, text })));
});

afterAll(() => Promise.all([ann, ben, cy].map((app) => app.auth.signOut())));

test("a list is its owner's alone, until it's shared", async () => {
    const [lists, items] = [new Seen<List[]>(), new Seen<Item[]>()];
    const stop = ben.live.rows(ben.from("lists").order("created_at"), lists.show);
    await lists.until((all) => all.length === 0);

    // Before that, Ben can't get at it in any way...
    expect((await ben.from("items").select().limit(10)).rows).toEqual([]);
    expect(await code(ben.from("items").insert({ list_id: groceries, text: "Beer" }))).toBe("permission_denied");
    expect(await code(ben.from("members").insert({ list_id: groceries, email: "ben@example.test" }))).toBe("permission_denied");
    expect(await ben.from("lists").eq("id", groceries).update({ name: "Mine" })).toBe(0);

    await ann.from("members").insert({ list_id: groceries, email: "ben@example.test" });
    await lists.until((all) => all.length === 1 && all[0]!.name === "Groceries");
    const stopItems = ben.live.rows(ben.from("items").eq("list_id", groceries).order("position").order("id"), items.show);
    await items.until((all) => all.length === 4);
    stop();
    stopItems();
});

test("everyone on a list sees changes at once, and nobody else", async () => {
    const [hers, his, strangers] = [new Seen<Item[]>(), new Seen<Item[]>(), new Seen<Item[]>()];
    const watch = (app: typeof ann, seen: Seen<Item[]>) => app.live.rows(app.from("items").order("position").order("id"), seen.show);
    const stops = [watch(ann, hers), watch(ben, his), watch(cy, strangers)];
    await Promise.all([hers.until((all) => all.length === 4), his.until((all) => all.length === 4), strangers.until((all) => all.length === 0)]);

    const { id } = await ben.from("items").insert({ list_id: groceries, text: "Beer" }, ["id"]);
    await hers.until((all) => all.at(-1)?.text === "Beer");
    await ann.from("items").eq("id", id).update({ done: true });
    await his.until((all) => all.at(-1)?.done === true);
    await ben.from("items").eq("id", id).delete();
    await hers.until((all) => all.length === 4);
    expect(strangers.now).toEqual([]);
    stops.forEach((stop) => stop());
});

test("only the owner shares, renames and deletes a list", async () => {
    expect(await code(ben.from("members").insert({ list_id: groceries, email: "cy@example.test" }))).toBe("permission_denied");
    expect(await ben.from("lists").eq("id", groceries).update({ name: "Ben's" })).toBe(0);
    expect(await ben.from("lists").eq("id", groceries).delete()).toBe(0);
    expect(await code(ben.from("lists").insert({ name: "Not mine", owner: ann.auth.user!.id }))).toBe("permission_denied");
    expect((await cy.from("members").select().limit(10)).rows).toEqual([]);
});

test("a photo is for the people on its list, and goes with its item", async () => {
    const path = `${groceries}/${crypto.randomUUID()}.png`;
    await ann.files("photos").upload(path, picture);
    const { id } = await ann.from("items").insert({ list_id: groceries, text: "Cheese", photo: path }, ["id"]);

    expect(await (await fetch(await ben.files("photos").url(path))).text()).toBe("not really a picture");
    expect(await code(cy.files("photos").url(path))).toBe("not_found");
    expect(await code(cy.files("photos").upload(`${groceries}/cy.png`, picture))).toBe("permission_denied");

    // Cy can't point to it from a list of their own, which would delete it...
    const { id: own } = await cy.from("lists").insert({ name: "Cy's" }, ["id"]);
    expect(await code(cy.from("items").insert({ list_id: own, text: "Cheese", photo: path }))).not.toBe("worked");
    await cy.from("lists").eq("id", own).delete();

    await ben.from("items").eq("id", id).delete();
    expect(await code(ann.files("photos").url(path))).toBe("not_found");
});

test("the agent sorts the list for everyone, but not for a stranger", async () => {
    const his = new Seen<Item[]>();
    const stop = ben.live.rows(ben.from("items").eq("list_id", groceries).order("position").order("id"), his.show);
    const run = await ann.agents.start("sort_list", { list_id: groceries });
    const ended = await ann.agents.wait(run.id);
    expect(ended.status).toBe("completed");
    expect(ended.output).toBe(3);
    // The model forgot the last one and made one up...
    await his.until((all) => all.map((item) => `${item.section}: ${item.text}`).join(", ") === "A to M: Bread, N to Z: Tomatoes, N to Z: Soap, null: Apples");
    stop();

    const strange = await cy.agents.wait((await cy.agents.start("sort_list", { list_id: groceries })).id);
    expect(strange.status).toBe("failed");
    expect(await code(cy.agents.get(run.id))).toBe("not_found");
}, 20_000);

test("someone who leaves or is removed doesn't see the list any more", async () => {
    const lists = new Seen<List[]>();
    const stop = ben.live.rows(ben.from("lists"), lists.show);
    await lists.until((all) => all.length === 1);
    expect(await ben.from("members").eq("list_id", groceries).eq("email", "ben@example.test").delete()).toBe(1);
    await lists.until((all) => all.length === 0);

    await ann.from("members").insert({ list_id: groceries, email: "ben@example.test" });
    await lists.until((all) => all.length === 1);
    await ann.from("members").eq("list_id", groceries).delete();
    await lists.until((all) => all.length === 0);
    expect((await ben.from("items").select().limit(10)).rows).toEqual([]);
    stop();
});

test("deleting a list deletes what was on it, with the photos", async () => {
    const path = `${groceries}/${crypto.randomUUID()}.png`;
    await ann.files("photos").upload(path, picture);
    await ann.from("items").insert({ list_id: groceries, text: "Milk", photo: path });
    expect(await ann.from("lists").eq("id", groceries).delete()).toBe(1);
    expect((await ann.from("items").select().limit(10)).rows).toEqual([]);
    expect((await ann.files("photos").list()).files).toEqual([]);
});
