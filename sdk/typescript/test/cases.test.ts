import { afterEach, expect, spyOn, test } from "bun:test";
import { createClient, readJob } from "../dist/client.js";
import { browser, build, cases, failure, inBrowser, page, session, standIn, until } from "./support";

const json = (body: unknown, status = 200, headers = {}) => Response.json(body as any, { status, headers });
const error = (code: string, status: number, headers = {}) => json({ error: { code, message: "No.", fix: "Do." } }, status, headers);

for (const { steps, address } of cases.queries) {
  test(`the address ${address}`, async () => {
    const { app, sent } = standIn(() => json({ data: [], has_more: false }));
    await build(app, "orders", steps as any);
    expect(sent[0]!.path).toBe(`/data/${address}`);
  });
}

for (const list of cases.lists) {
  test(`a live list: ${list.about}`, async () => {
    const stream = (events: any[], isLast: boolean) => {
      const text = events.map(([name, data]) => `event: ${name}\ndata: ${JSON.stringify({ query: "q0", ...data })}\n\n`).join("");
      return new Response(
        new ReadableStream({
          async start(controller) {
            // In pieces that end anywhere...
            const bytes = new TextEncoder().encode(`: hello\n\n${text}`);
            for (let place = 0; place < bytes.length; place += 37) {
              controller.enqueue(bytes.slice(place, place + 37));
              await Bun.sleep(0);
            }
            if (isLast) await Bun.sleep(300).then(() => controller.close());
          },
        }),
      );
    };
    const { app, sent } = standIn((_, number) => stream(number > 1 && "again" in list ? list.again! : list.events, true));
    let shown: any[] = [];
    const stop = app.live.rows(build(app, "orders", list.steps), (rows) => (shown = rows));
    await until(() => JSON.stringify(shown.map((row) => row.id)) === JSON.stringify(list.shown), list.about, 2);
    await Bun.sleep(80);
    stop();
    expect(shown.map((row) => row.id)).toEqual(list.shown);
    expect(sent.length).toBe(list.connects);
  });
}

for (const { about, method, answers, retryAfter, sent: expected, ends } of cases.answers) {
  test(about, async () => {
    const { app, sent } = standIn((_, number) => {
      const answer = answers[number - 1]!;
      const headers = retryAfter === undefined ? {} : { "Retry-After": String(retryAfter) };
      if (answer === 0) throw new TypeError("fetch failed");
      if (answer === 200) return json({ data: [], has_more: false, affected: 1, id: "a" });
      if (answer === 429) return error("rate_limited", 429, headers);
      if (typeof answer === "string") return error(answer, answer === "project_busy" ? 503 : 400, headers);
      return new Response("<h1>Bad gateway</h1>", { status: answer });
    });
    const orders = app.from("orders");
    const work = method === "read" ? orders.limit(1) : method === "insert" ? orders.insert({ id: 1 }) : app.agents.start("helper");
    if (ends === "ok") await work;
    else expect((await failure(work)).code).toBe(ends);
    expect(sent.length).toBe(expected);
    if (method === "start") expect(new Set(sent.map(({ headers }) => headers["Idempotency-Key"])).size).toBe(1);
  });
}

test("an answer that is cut off is read again, and a signal ends the waiting", async () => {
  const { app } = standIn((_, number) => (number === 1 ? new Response('{"data": [{"id"') : json({ data: [{ id: 5 }], has_more: false })));
  expect((await app.from("orders").first())!["id"]).toBe(5);

  const slow = standIn((_, _number, signal) => new Promise((_done, fail) => signal.addEventListener("abort", () => fail(signal.reason))));
  const stop = AbortSignal.timeout(30);
  const reason = await slow.app.from("orders").signal(stop).then(() => "an answer", (reason) => reason);
  expect(reason).toBe(stop.reason);
});

test("a call that StacShip signs is accepted, and no other", async () => {
  // From the documentation of Standard Webhooks.
  const secret = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
  const call = async (time: number, body: string, sign = `${time}`) => {
    const key = Uint8Array.from(atob(secret.slice(6)), (char) => char.charCodeAt(0));
    const signature = new Bun.CryptoHasher("sha256", key).update(`msg_1.${sign}.${body}`).digest("base64");
    const headers = { "webhook-id": "msg_1", "webhook-timestamp": String(time), "webhook-signature": `v1,AAAA v1,${signature}` };
    return new Request("http://localhost/push", { method: "POST", body, headers });
  };
  const now = Math.floor(Date.now() / 1000);
  expect(await readJob(await call(now, '{"id":"5"}'), secret)).toEqual({ id: "5" } as any);
  for (const wrong of [await call(now, "{}", "1"), await call(now - 400, "{}"), new Request("http://localhost", { method: "POST", body: "{}" })]) {
    expect((await failure(readJob(wrong, secret))).code).toBe("signature_invalid");
  }
});

afterEach(() => page.undo());

test("a browser gets no secret key, and one tab knows what another does", async () => {
  const { tell, kept } = browser();
  const { createClient, StacShipError } = await inBrowser();
  expect(() => createClient({ url: "http://stacship.test", key: "stacship_secret_1" })).toThrow("Everyone who opens the page could read it");

  let renewals = 0;
  const fetch = async (url: string, init: RequestInit) => {
    const body = JSON.parse((init.body as string) ?? "{}");
    if (url.endsWith("/auth/sign-in")) return json({ ...session("ann"), expires_in: 1 });
    if (url.endsWith("/auth/sign-out")) return json({ sessions_ended: 1 });
    if (!url.endsWith("/auth/refresh")) return json({ data: [{ token: (init.headers as any).Authorization }], has_more: false });
    renewals++;
    await Bun.sleep(20);
    return body.refresh_token === "refresh-ann-1" ? json(session("ann", 2)) : error("token_invalid", 401);
  };
  const tabs = Array.from({ length: 10 }, () => createClient({ url: "http://stacship.test", key: "stacship_public_1", fetch }));
  const seen: (string | undefined)[] = [];
  tabs[1]!.auth.onChange((person) => seen.push(person?.id));
  await tabs[0]!.auth.signIn({ email: "ann@example.test", password: "x" });
  tell();
  const pages = await Promise.all(tabs.map((tab) => tab.from("orders").first()));
  expect(pages.map((row) => row!["token"])).toEqual(Array(10).fill("Bearer access-ann-2"));
  expect(renewals).toBe(1);

  await tabs[2]!.auth.signOut();
  tell();
  expect(seen).toEqual([undefined, "ann", undefined]);
  expect(kept.localStorage.size).toBe(0);
  expect(StacShipError).toBeFunction();
});

test("a sign-in with Google leaves the page and is finished when the person is back", async () => {
  const { page, kept } = browser();
  const { createClient } = await inBrowser();
  const sent: any[] = [];
  const fetch = async (url: string, init: RequestInit) => {
    sent.push(JSON.parse(init.body as string));
    return json(url.endsWith("/web") ? { url: "https://google.test/", expires_in: 600 } : session("ann"));
  };
  const app = createClient({ url: "http://stacship.test", key: "stacship_public_1", fetch });
  expect(await app.auth.finishSignIn()).toBeNull();
  await app.auth.signInWith("google", "http://localhost:3000/welcome");
  expect(page["left"]).toBe("https://google.test/");

  (page["location"] as any).href = "http://localhost:3000/welcome?tab=2&code=once";
  expect((await app.auth.finishSignIn())!.id).toBe("ann");
  expect((page["location"] as any).href).toBe("http://localhost:3000/welcome?tab=2");
  const hash = new Bun.CryptoHasher("sha256").update(sent[1].code_verifier).digest("base64url");
  expect([sent[1].code, sent[0].code_challenge]).toEqual(["once", hash]);
  expect(kept.sessionStorage.size).toBe(0);
  // A code that someone else put into the address...
  (page["location"] as any).href = "http://localhost:3000/welcome?code=foreign";
  expect(await app.auth.finishSignIn()).toBeNull();

  await app.auth.signInWith("google", "http://localhost:3000/welcome");
  (page["location"] as any).href = "http://localhost:3000/welcome?error=access_denied&error_description=Changed+their+mind";
  expect((await failure2(app.auth.finishSignIn())).code).toBe("access_denied");
});

/** The module of a tab has an error class of its own. */
async function failure2(work: Promise<unknown>): Promise<any> {
  return work.then(() => Promise.reject(new Error("It should have failed")), (reason) => reason);
}

test("a mistake in the app's code doesn't end the live updates", async () => {
  const quiet = spyOn(console, "error").mockImplementation(() => {});
  const text = 'event: rows\ndata: {"query":"q0","key":["id"],"rows":[{"id":1}],"has_more":false}\n\n';
  const { app, sent } = standIn(() => new Response(new ReadableStream({ start: (controller) => controller.enqueue(new TextEncoder().encode(text.replace("q0", "q0") + text.replace("q0", "q1"))) })));
  let other = 0;
  const stops = [
    app.live.rows(app.from("orders"), () => {
      throw new Error("mine");
    }),
    app.live.rows(app.from("orders"), () => other++),
  ];
  await until(() => other === 1);
  stops.forEach((stop) => stop());
  expect(sent.length).toBe(1);
  expect(quiet).toHaveBeenCalledTimes(1);
  quiet.mockRestore();
});

test("a broken saved session is none", () => {
  for (const text of ["{", "5", "{}"]) {
    const app = createClient({ url: "http://stacship.test", key: "stacship_public_1", store: { get: () => text, set: () => {} } });
    expect(app.auth.user).toBeNull();
  }
});

test("nothing that is logged has the key", () => {
  const app = createClient({ url: "http://stacship.test", key: "stacship_secret_hidden_1234567890" });
  expect(Bun.inspect([app, app.from("orders"), app.files("photos")], { depth: 10 })).not.toMatch(/hidden|567890/);
});
