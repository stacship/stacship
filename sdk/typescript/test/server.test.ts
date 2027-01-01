// Every name in `server` of `cases.json`, on the server of `scripts/sdk-server-test.sh`.
import { afterAll, beforeAll, expect, test as run } from "bun:test";
import { readFileSync } from "node:fs";
import { type Client, createClient, readJob, StacShipError } from "../dist/client.js";
import { browser, cases, failure, inBrowser, page, until } from "./support";

type Note = { id: number; owner: string; body: string; stars: number | null; mood: "new" | "great" | "bad"; order: string | null; "it's, \"hard\"": string | null; created_at: string };
type Pair = { shop: string; id: number; note: string | null };
type Tables = {
  notes: { Row: Note; Insert: Partial<Note> & { body: string }; Update: Partial<Note> };
  pairs: { Row: Pair; Insert: Pair; Update: Partial<Pair> };
  unwatched: { Row: { id: number }; Insert: { id: number }; Update: { id?: number } };
};

const env = JSON.parse(readFileSync(process.env["SDK_TEST"]!, "utf8"));
const password = crypto.randomUUID();
const done = new Set<string>();
const clients: Client<Tables>[] = [];
const errors: StacShipError[] = [];
const server = createClient<Tables>({ url: env.url, key: env.secret });

/** Most run together. `alone` is for those that share something with others, such as a worker or `fetch` itself. */
function test(name: string, work: () => Promise<void>, how: "together" | "alone" = "together"): void {
  if (!cases.server.includes(name)) throw new Error(`cases.json has no "${name}"`);
  done.add(name);
  (how === "alone" ? run.serial : run.concurrent)(name, work, 45_000);
}
function client(options: Partial<Parameters<typeof createClient>[0]> = {}): Client<Tables> {
  const app = createClient<Tables>({ url: env.url, key: env.public, ...options });
  clients.push(app);
  return app;
}
/** Someone new, who is signed in. */
async function person(name: string, options = {}): Promise<Client<Tables>> {
  const email = `${name}.${crypto.randomUUID().slice(0, 8)}@example.test`;
  await server.users.create({ email, password });
  const app = client(options);
  await app.auth.signIn({ email, password });
  return app;
}
async function wrong(work: PromiseLike<unknown>): Promise<string> {
  const error = await failure(work);
  errors.push(error);
  return error.code;
}
const code = (what: string, email: string) =>
  until(() => {
    // The emails are in the worker's log, one after the other...
    const mail = readFileSync(env.mail, "utf8").split(/(?=Subject:)|(?=To:)/).filter((part) => part.includes(what)).at(-1);
    return mail?.match(new RegExp(`${what}[^0-9]*(\\d{6})`))?.[1];
  }, `a code for ${email}`);
/** Send only a part of a file, and then lose the connection. */
async function halfOf(url: string, init: RequestInit): Promise<never> {
  const { hostname, port, host, pathname, search } = new URL(url);
  const headers = Object.entries(init.headers as Record<string, string>).map(([name, value]) => `${name}: ${value}\r\n`);
  const socket = await Bun.connect({ hostname, port: Number(port), socket: { data() {}, error() {} } });
  socket.write(`PUT ${pathname}${search} HTTP/1.1\r\nHost: ${host}\r\n${headers.join("")}Content-Length: ${(init.body as Blob).size}\r\n\r\nwh`);
  await Bun.sleep(100);
  socket.terminate();
  throw new TypeError("fetch failed");
}
/** Where a session is kept, for tests that change it. */
function store() {
  let text: string | null = null;
  return {
    get: () => text,
    set: (value: string | null) => void (text = value),
    change: (changes: object) => (text = JSON.stringify({ ...JSON.parse(text!), ...changes })),
    read: () => JSON.parse(text!),
  };
}

/** Passes everything on to the server, until it's told to break. */
function proxy() {
  const open = new Set<{ end(): void }>();
  const listen = (port: number) =>
    Bun.listen({
      hostname: "127.0.0.1",
      port,
      socket: {
        async open(socket) {
          socket.data = { waiting: [] };
          open.add(socket);
          const to = await Bun.connect({
            hostname: "127.0.0.1",
            port: Number(new URL(env.url).port),
            socket: { data: (_, bytes) => void socket.write(bytes), close: () => void socket.end(), error: () => {} },
          });
          socket.data.waiting.forEach((bytes: Buffer) => to.write(bytes));
          socket.data.to = to;
        },
        data: (socket, bytes) => void (socket.data.to ? socket.data.to.write(bytes) : socket.data.waiting.push(Buffer.from(bytes))),
        close: (socket) => (open.delete(socket), socket.data.to?.end()),
        error: () => {},
      },
    });
  let listener = listen(0);
  const { port } = listener;
  return {
    // The server only answers to the name it knows...
    url: `http://localhost:${port}`,
    stop() {
      listener.stop(true);
      open.forEach((socket) => socket.end());
    },
    start: () => void (listener = listen(port)),
  };
}

/** What the server calls for `[jobs.push]`. */
const pushed: unknown[] = [];
const receiver = Bun.serve({
  port: env.jobPort,
  async fetch(request) {
    const copy = request.clone();
    await readJob(copy, "whsec_c29tZXRoaW5nIGVsc2U=").then(
      () => pushed.push("accepted with a wrong secret"),
      (error) => pushed.push(error.code),
    );
    const job = await readJob(request, env.jobSecret);
    pushed.push(job.input);
    return Response.json({ got: job.name });
  },
});
/** What Google does, for its two ways to sign in. */
const pair = await crypto.subtle.generateKey({ name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" }, true, ["sign", "verify"]);
const audience = "1234.apps.googleusercontent.com";
let asked: Record<string, string> = {};
async function idToken(claims: object): Promise<string> {
  const now = Math.floor(Date.now() / 1000);
  const all = { iss: "https://accounts.google.com", aud: audience, email_verified: true, iat: now, exp: now + 3600, ...claims };
  const content = [{ alg: "RS256", kid: "stand-in" }, all].map((part) => Buffer.from(JSON.stringify(part)).toString("base64url")).join(".");
  const signature = await crypto.subtle.sign("RSASSA-PKCS1-v1_5", pair.privateKey, Buffer.from(content));
  return `${content}.${Buffer.from(signature).toString("base64url")}`;
}
const google = Bun.serve({
  port: env.googlePort,
  async fetch(request) {
    const { pathname, searchParams } = new URL(request.url);
    if (pathname === "/google/keys") return Response.json({ keys: [{ ...(await crypto.subtle.exportKey("jwk", pair.publicKey)), use: "sig", kid: "stand-in" }] });
    if (pathname === "/google/token") return Response.json({ id_token: await idToken({ sub: "1", email: "dee@gmail.com", nonce: asked["nonce"] }) });
    asked = Object.fromEntries(searchParams);
    return Response.redirect(`${asked["redirect_uri"]}?${new URLSearchParams({ state: asked["state"]!, code: "from-google" })}`);
  },
});
let ann: Client<Tables>;
let ben: Client<Tables>;
beforeAll(async () => {
  [ann, ben] = await Promise.all([person("ann"), person("ben")]);
}, 20_000);
afterAll(() => [receiver, google].forEach((server) => void server.stop(true)));

test("rows can be added, read, changed and deleted", async () => {
  const notes = ann.from("notes");
  expect(await notes.insert({ body: "one", stars: 1 })).toBe(1);
  const two = await notes.insert({ body: "two" }, ["id", "stars"]);
  expect(two).toEqual({ id: two.id, stars: null });
  const [three] = await notes.insert([{ body: "three", stars: 3 }], "*");
  expect(three).toMatchObject({ body: "three", owner: ann.auth.user!.id, mood: "new" });

  const page = await notes.select("body").order("stars", "desc", "last").limit(2).count();
  expect(page).toEqual({ rows: [{ body: "three" }, { body: "one" }], has_more: true, total: 3 });
  expect((await notes.eq("stars", null).first())!.body).toBe("two");
  expect((await notes.neq("stars", null).gt("stars", 1)).rows.length).toBe(1);
  expect((await notes.ilike("body", "T*")).rows.length).toBe(2);
  expect(await notes.eq("id", -1).first()).toBeNull();

  expect(await notes.eq("id", two.id).update({ stars: 5 }, ["stars"])).toEqual([{ stars: 5 }]);
  expect(await notes.in("body", ["one", "two"]).update({ mood: "great" })).toBe(2);
  expect(await wrong(notes.delete())).toBe("filter_required");
  expect(await notes.notIn("body", ["one"]).delete(["body"])).toHaveLength(2);
  expect(await notes.neq("id", null).delete()).toBe(1);
}, "alone");

test("names that are hard for an address", async () => {
  const notes = ann.from("notes");
  const text = 'a,b (c) "d" \\ + & Größe 日本';
  await notes.insert({ body: text, order: text, "it's, \"hard\"": text });
  const found = await notes.select("order", "it's, \"hard\"").in("body", [text, "x"]).eq("order", text).eq("it's, \"hard\"", text).order("it's, \"hard\"");
  expect(found.rows).toEqual([{ order: text, "it's, \"hard\"": text }]);
  await notes.eq("order", text).delete();
});

test("each person only sees their own rows, also live", async () => {
  const [seenByAnn, seenByBen]: [Note[][], Note[][]] = [[], []];
  const stops = [ann.live.rows(ann.from("notes"), (rows) => seenByAnn.push(rows)), ben.live.rows(ben.from("notes"), (rows) => seenByBen.push(rows))];
  await until(() => seenByAnn.length && seenByBen.length);
  const { id } = await ann.from("notes").insert({ body: "only for Ann" }, ["id"]);
  await until(() => seenByAnn.at(-1)!.some((row) => row.id === id));
  await ben.from("notes").insert({ body: "only for Ben" });
  await until(() => seenByBen.at(-1)!.length === 1);
  expect(seenByBen.flat().every((row) => row.owner === ben.auth.user!.id)).toBeTrue();
  expect(await ben.from("notes").eq("id", id).first()).toBeNull();
  expect(await ben.from("notes").eq("id", id).delete()).toBe(0);
  expect((await client().from("notes")).rows).toEqual([]);
  stops.forEach((stop) => stop());
}, "alone");

test("signing up with the code from the email", async () => {
  const app = client();
  const email = `new.${crypto.randomUUID().slice(0, 8)}@example.test`;
  const heard: (string | undefined)[] = [];
  app.auth.onChange((user) => heard.push(user?.email));
  await app.auth.signUp({ email });
  expect(await wrong(app.auth.verify({ email, code: "000000", password }))).toBe("code_invalid");
  const user = await app.auth.verify({ email, code: await code("finish signing up:", email), password });
  expect(app.auth.user).toEqual(user);
  await app.auth.signOut();
  expect(app.auth.user).toBeNull();
  expect(heard).toEqual([undefined, email, undefined]);
  expect(await wrong(app.auth.signIn({ email, password: "something else" }))).toBe("sign_in_failed");

  // Each address gets one email a minute...
  const other = (await person("new")).auth.user!.email;
  await app.auth.forgotPassword({ email: other });
  await app.auth.resetPassword({ email: other, code: await code("password:", other), password: crypto.randomUUID() });
  expect(app.auth.user!.email).toBe(other);
});

test("signing in with Google, in the browser and with its token", async () => {
  const app = client();
  await app.auth.signInWithToken({ provider: "google", id_token: await idToken({ sub: "2", email: "gus@gmail.com" }) });
  expect(app.auth.user!.email).toBe("gus@gmail.com");
  expect(await wrong(app.auth.signInWith("google", "http://localhost:3000/welcome"))).toBe("not_possible_here");

  const { page: website } = browser();
  try {
    const tab = (await inBrowser()).createClient({ url: env.url, key: env.public });
    await tab.auth.signInWith("google", "http://localhost:3000/welcome");
    let next = website["left"] as string;
    // Google, StacShip, and the website again...
    for (let turn = 0; turn < 2; turn++) next = (await fetch(next, { redirect: "manual" })).headers.get("location")!;
    expect(next).toStartWith("http://localhost:3000/welcome?code=");
    (website["location"] as { href: string }).href = next;
    expect((await tab.auth.finishSignIn())!.email).toBe("dee@gmail.com");
    expect((await tab.auth.load()).providers).toHaveLength(1);
  } finally {
    page.undo();
  }
}, "alone");

test("a changed password and address, and a deleted account", async () => {
  const [app, other] = [await person("dee"), client()];
  await other.auth.signIn({ email: app.auth.user!.email, password });
  const second = crypto.randomUUID();
  expect(await app.auth.changePassword({ current_password: password, password: second })).toEqual({ sessions_ended: 1 });
  expect(await wrong(other.auth.load())).toBe("token_invalid");
  expect(other.auth.user).toBeNull();

  const email = `dee.${crypto.randomUUID().slice(0, 8)}@example.test`;
  await app.auth.changeEmail({ email, password: second });
  await app.auth.confirmEmail({ code: await code("from now on:", email) });
  expect(app.auth.user!.email).toBe(email);
  await server.users.update(app.auth.user!.id, { role: "editor" });
  expect((await app.auth.load()).role).toBe("editor");
  expect(app.auth.user!.role).toBe("editor");

  await app.auth.deleteAccount({ password: second });
  expect(app.auth.user).toBeNull();
  expect((await server.users.list({ email })).total).toBe(0);
});

test("ten requests at once renew an ended session once", async () => {
  const kept = store();
  let renewals = 0;
  const app = await person("eve", {
    store: kept,
    fetch: (url: string, init: RequestInit) => {
      if (url.endsWith("/auth/refresh")) renewals++;
      return fetch(url, init);
    },
  });
  for (const change of [{ ends: 0 }, { access_token: "broken" }]) {
    const before = kept.read().refresh_token;
    kept.change(change);
    await Promise.all(Array.from({ length: 10 }, () => app.from("notes").limit(1)));
    expect(kept.read().refresh_token).not.toBe(before);
  }
  expect(renewals).toBe(2);
  // Something that changes rows isn't sent twice, because the first one was refused...
  kept.change({ access_token: "broken" });
  await app.from("notes").insert({ body: "once" });
  expect((await app.from("notes")).rows).toHaveLength(1);
  expect(await app.auth.token()).toBe(kept.read().access_token);
});

test("a renewal without an answer keeps the person signed in", async () => {
  const kept = store();
  let lost = 0;
  const app = await person("fay", {
    store: kept,
    fetch: async (url: string, init: RequestInit) => {
      const answer = await fetch(url, init);
      // The server did it, and nobody heard...
      if (url.endsWith("/auth/refresh") && lost++ < 2) throw new TypeError("fetch failed");
      return answer;
    },
  });
  kept.change({ ends: 0 });
  await app.from("notes").insert({ body: "still here" });
  expect(lost).toBe(3);
  // The app starts again...
  const again = client({ store: kept });
  expect(again.auth.user).toEqual(app.auth.user);
  expect((await again.from("notes").first())!.body).toBe("still here");
  expect(app.auth.user).not.toBeNull();
});

test("a session that is over signs the person out and does nothing in their name", async () => {
  const kept = store();
  const app = await person("gil", { store: kept });
  const id = app.auth.user!.id;
  const other = client();
  await other.auth.signIn({ email: app.auth.user!.email, password });
  await other.auth.signOut({ everywhere: true });
  // `pairs` takes rows from anyone, so a guest's request would work...
  expect(await wrong(app.from("pairs").insert({ shop: id, id: 1, note: null }))).toBe("token_invalid");
  expect(app.auth.user).toBeNull();
  expect((await server.from("pairs").eq("shop", id)).rows).toEqual([]);
});

test("a request of one person is never sent as another one", async () => {
  const kept = store();
  const app = await person("hal", {
    store: kept,
    fetch: async (url: string, init: RequestInit) => {
      if (url.endsWith("/auth/refresh")) await Bun.sleep(500);
      return fetch(url, init);
    },
  });
  const [first, email] = [app.auth.user!.id, ben.auth.user!.email];
  kept.change({ ends: 0 });
  const late = wrong(app.from("pairs").insert({ shop: first, id: 1, note: null }));
  await app.auth.signIn({ email, password });
  expect(await late).toBe("signed_out");
  expect(app.auth.user!.email).toBe(email);
  expect((await server.from("pairs").eq("shop", first)).rows).toEqual([]);
});

test("a blocked person is signed out", async () => {
  const app = await person("ida");
  await server.users.update(app.auth.user!.id, { blocked: true });
  expect(await wrong(app.from("notes").limit(1))).toMatch(/token_invalid|permission_denied/);
  expect(app.auth.user).toBeNull();
});

test("a server acts for the person who sent it a token", async () => {
  await ann.from("notes").insert({ body: "for the server" });
  const asAnn = createClient<Tables>({ url: env.url, key: env.secret, token: (await ann.auth.token())! });
  const { rows } = await asAnn.from("notes");
  expect(rows.length).toBeGreaterThan(0);
  expect(rows.every((row) => row.owner === ann.auth.user!.id)).toBeTrue();
  expect((await server.from("notes")).rows.length).toBeGreaterThan(rows.length);
  expect(await wrong(createClient({ url: env.url, key: env.secret, token: "wrong" }).from("notes"))).toBe("token_invalid");
  expect(await wrong(asAnn.users.list())).toBe("permission_denied");
});

test("files are uploaded, listed, read, replaced and deleted", async () => {
  const photos = ann.files("photos");
  const path = `trips/été & co/50%/${crypto.randomUUID()}.txt`;
  const shares: number[] = [];
  const file = await photos.upload(path, "hello", { type: "text/plain", onProgress: (share) => shares.push(share) });
  expect(file).toMatchObject({ path, size: 5, type: "text/plain", owner: ann.auth.user!.id });
  expect(shares).toEqual([0, 1]);
  const url = await photos.url(path);
  expect(await photos.url(path)).toBe(url);
  expect(await (await photos.download(path)).text()).toBe("hello");

  expect(await wrong(photos.upload(path, "again"))).toBe("already_exists");
  expect((await photos.upload(path, new Uint8Array([104, 105]), { replace: true })).id).toBe(file.id);
  expect(await (await photos.download(path)).text()).toBe("hi");
  expect((await photos.list({ prefix: "trips/", limit: 1 })).files[0]!.path).toBe(path);
  expect(await wrong(ben.files("photos").url(path))).toBe("not_found");
  expect((await photos.delete(path)).deleted).toBe(file.id);
  expect(await wrong(photos.get(path))).toBe("not_found");
});

test("a large file, one that is cancelled, and one that breaks off", async () => {
  const photos = ann.files("photos");
  const large = new Blob([new Uint8Array(50_000_000)]);
  expect((await photos.upload("large.bin", large)).size).toBe(50_000_000);
  await photos.delete("large.bin");

  const stop = new AbortController();
  const cancelled = photos.upload("cancelled.bin", large, { signal: stop.signal });
  setTimeout(() => stop.abort("changed their mind"), 60);
  expect(await cancelled.catch((reason) => reason)).toBe("changed their mind");
  expect(await wrong(photos.get("cancelled.bin"))).toBe("not_found");

  const real = globalThis.fetch;
  let tries = 0;
  globalThis.fetch = (async (url: string, init: RequestInit) => {
    if (init?.method === "PUT" && tries++ === 0) await halfOf(url, init);
    return real(url, init);
  }) as typeof fetch;
  try {
    expect((await photos.upload("broken.bin", "whole")).size).toBe(5);
    globalThis.fetch = (async (url: string, init: RequestInit) => (init?.method === "PUT" ? new Response("", { status: 403 }) : real(url, init))) as typeof fetch;
    expect(await wrong(photos.upload("refused.bin", "whole"))).toBe("upload_incomplete");
  } finally {
    globalThis.fetch = real;
  }
  expect(tries).toBe(2);
}, "alone");

test("agents run as the person who starts them, and once for each key", async () => {
  const app = await person("jo");
  await app.from("notes").insert([{ body: "a" }, { body: "b" }]);
  const run = await app.agents.start<{ notes: number }>("helper", {}, { idempotencyKey: "one" });
  expect((await app.agents.start("helper", {}, { idempotencyKey: "one" })).id).toBe(run.id);
  const { status, output } = await app.agents.wait<{ notes: number }>(run.id);
  expect({ status, output }).toEqual({ status: "completed", output: { notes: 2 } });
  expect((await app.agents.list({ agent: "helper" })).runs.map(({ id }) => id)).toEqual([run.id]);
  expect(await wrong(ben.agents.wait(run.id))).toBe("not_found");
  expect(await wrong(client().agents.start("helper"))).toBe("permission_denied");
});

test("a run can be waited for, cancelled and tried again", async () => {
  const slow = await server.agents.start("helper", { seconds: 60 });
  const stop = AbortSignal.timeout(300);
  expect(await server.agents.wait(slow.id, { signal: stop }).catch((reason) => reason)).toBe(stop.reason);
  const waiting = server.agents.wait(slow.id);
  await server.agents.cancel(slow.id);
  expect((await waiting).status).toBe("cancelled");
  // The table doesn't exist, which is the agent's mistake...
  const run = await server.agents.start("helper", { fails: true });
  const failed = await server.agents.wait(run.id);
  expect(failed.status).toBe("failed");
  expect(failed.error).toContain("nothing");
  await server.agents.retry(run.id);
  expect((await server.agents.wait(run.id)).status).toBe("failed");
  expect((await server.agents.events(run.id)).events.some(({ kind }) => kind === "step_failed")).toBeTrue();
}, "alone");

test("jobs are done by a worker, and waited for", async () => {
  const stop = new AbortController();
  const seen: unknown[] = [];
  const jobs = await Promise.all([1, 2, 3].map((film) => server.jobs.add("render", { film }, { priority: film })));
  const working = server.jobs.work(
    {
      render: async ({ input, attempt }) => {
        seen.push([input, attempt]);
        await Bun.sleep(50);
        return { film: (input as any).film, ready: true };
      },
    },
    { atOnce: 2, signal: stop.signal },
  );
  const results = await Promise.all(jobs.map(({ id }) => server.jobs.wait(id)));
  expect(results.map(({ result }) => result)).toEqual([1, 2, 3].map((film) => ({ film, ready: true })));
  expect(seen[0]).toEqual([{ film: 3 }, 1]);
  stop.abort();
  await working;
  const later = await server.jobs.add("render", {}, { run_at: new Date(Date.now() + 3600_000).toISOString() });
  expect((await server.jobs.cancel(later.id)).status).toBe("cancelled");
  expect(await wrong(ann.jobs.add("render"))).toMatch(/scope_missing|permission_denied/);
}, "alone");

test("a job that fails says why and is tried again", async () => {
  const stop = new AbortController();
  const { id } = await server.jobs.add("render", { fails: true });
  const working = server.jobs.work({ render: () => Promise.reject(new Error("no film")) }, { signal: stop.signal });
  const job = await until(async () => {
    const job = await server.jobs.get(id);
    return job.error && job;
  });
  stop.abort();
  await working;
  expect(job).toMatchObject({ status: "queued", error: "no film", attempts: 1 });
  await server.jobs.cancel(id);
}, "alone");

test("jobs that the server gets are checked", async () => {
  const { id } = await server.jobs.add("push", { order: 42 });
  const job = await server.jobs.wait(id);
  expect(job).toMatchObject({ status: "succeeded", result: { got: "push" } });
  expect(pushed).toEqual(["signature_invalid", { order: 42 }]);
}, "alone");

test("live lists follow rows, files, runs and jobs with one connection", async () => {
  let connections = 0;
  const count = (url: string, init: RequestInit) => (url.endsWith("/live") && connections++, fetch(url, init));
  const app = await person("kim", { fetch: count });
  let [notes, pairs, files]: [Note[], Pair[], string[]] = [[], [], []];
  let run = "";
  const shop = app.auth.user!.id;
  const { id } = await app.agents.start("helper", { seconds: 1 });
  const stops = [
    app.live.rows(app.from("notes").order("stars", "desc"), (rows) => (notes = rows)),
    app.live.rows(app.from("pairs").eq("shop", shop).select("shop", "id"), (rows) => (pairs = rows as Pair[])),
    app.live.files("photos", (found) => (files = found.map(({ path }) => path)), { prefix: "live/" }),
    app.live.run(id, ({ status }) => (run = status)),
  ];
  await until(() => run);
  const [one] = await app.from("notes").insert([{ body: "1", stars: 1 }, { body: "3", stars: 3 }, { body: "2", stars: 2 }], "*");
  await until(() => notes.map(({ body }) => body).join() === "3,2,1");
  await app.from("notes").eq("id", one!.id).update({ stars: 9 });
  await until(() => notes[0]?.id === one!.id);
  await app.from("notes").eq("id", one!.id).delete();
  await until(() => notes.length === 2);
  await app.from("pairs").insert([{ shop, id: 2, note: "b" }, { shop, id: 1, note: "a" }]);
  await until(() => JSON.stringify(pairs) === JSON.stringify([{ shop, id: 1 }, { shop, id: 2 }]));
  await app.files("photos").upload("live/b.txt", "b");
  await app.files("photos").upload("live/a.txt", "a");
  await until(() => files.join() === "live/a.txt,live/b.txt");
  await until(() => run === "completed");
  expect(connections).toBe(1);

  let status = "";
  const job = await server.jobs.add("push", {});
  stops.push(server.live.job(job.id, (job) => (status = job.status)));
  await until(() => status === "succeeded");
  stops.forEach((stop) => stop());
}, "alone");

test("a wrong live query fails alone", async () => {
  const [app, codes] = [await person("lea"), [] as string[]];
  let shown: Note[] | undefined;
  const stops = [
    app.live.rows(app.from("notes"), (rows) => (shown = rows)),
    app.live.rows(app.from("unwatched"), () => {}, (error) => codes.push(error.code)),
    app.live.rows(app.from("notes").eq("nope" as any, 1 as never), () => {}, (error) => codes.push(error.code)),
    app.live.run(crypto.randomUUID(), () => {}, (error) => codes.push(error.code)),
  ];
  await until(() => shown && codes.length === 3);
  expect(codes.sort()).toEqual(["column_not_found", "invalid_query", "not_found"]);
  await app.from("notes").insert({ body: "works" });
  await until(() => shown!.length === 1);
  stops.forEach((stop) => stop());
});

test("signing out empties a live list, and signing in fills it", async () => {
  const app = await person("mia");
  await app.from("notes").insert({ body: "mine" });
  const email = app.auth.user!.email;
  let shown: Note[] = [];
  const stop = app.live.rows(app.from("notes"), (rows) => (shown = rows));
  await until(() => shown.length === 1);
  const leaving = app.auth.signOut();
  expect(shown).toEqual([]);
  await leaving;
  await Bun.sleep(300);
  expect(shown).toEqual([]);
  await app.auth.signIn({ email, password });
  await until(() => shown.length === 1);
  stop();
});

test("a live list goes on after the server was away, without a row missing", async () => {
  const between = proxy();
  const app = await person("noa", { url: between.url });
  const direct = client();
  await direct.auth.signIn({ email: app.auth.user!.email, password });
  let shown: string[] = [];
  const stop = app.live.rows(app.from("notes").order("id"), (rows) => (shown = rows.map(({ body }) => body)));
  await app.from("notes").insert({ body: "before" });
  await until(() => shown.length === 1);
  between.stop();
  expect(await wrong(app.from("notes").insert({ body: "lost" }))).toBe("no_connection");
  await direct.from("notes").insert([{ body: "during" }]);
  // Reading waits for the server to be back...
  const reading = app.from("notes").order("id");
  const read = reading.then(({ rows }) => rows.length);
  await Bun.sleep(400);
  between.start();
  expect(await read).toBe(2);
  await until(() => shown.join() === "before,during", "the row from the time without a server", 20);
  await direct.from("notes").insert({ body: "after" });
  await until(() => shown.join() === "before,during,after");
  stop();
  between.stop();
});

test("more than ten live lists", async () => {
  const app = await person("oda");
  const shown = Array.from({ length: 23 }, () => -1);
  const stops = shown.map((_, place) => app.live.rows(app.from("notes").gte("stars", place), (rows) => (shown[place] = rows.length)));
  await until(() => shown.every((count) => count === 0));
  await app.from("notes").insert({ body: "x", stars: 11 });
  await until(() => shown.join() === shown.map((_, place) => (place <= 11 ? 1 : 0)).join());
  stops.forEach((stop) => stop());
});

test("no error says a token or a key", async () => {
  expect(await wrong(createClient({ url: env.url, key: `${env.public}x` }).from("notes"))).toBe("key_invalid");
  expect(await wrong(ann.auth.signIn({ email: "nobody@example.test", password }))).toBe("sign_in_failed");
  const secrets = [env.public, env.secret, env.jobSecret, password, "X-Amz-Signature", await ann.auth.token(), "stacship_refresh"];
  expect(errors.length).toBeGreaterThan(15);
  for (const error of errors) {
    const text = Bun.inspect(error) + JSON.stringify(error) + error.stack;
    for (const secret of secrets) expect(text).not.toContain(secret!);
  }
}, "alone");

run("nothing in cases.json is left out", () => {
  expect(cases.server.filter((name) => !done.has(name))).toEqual([]);
});
