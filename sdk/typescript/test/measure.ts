// 200 apps with the SDK, each with a person of its own who watches one list. `scripts/measure-live.sh sdk` runs it.
import { createClient } from "../src/client.js";

type Message = { id: number; owner: string; is_public: boolean; body: string };
type Tables = { messages: { Row: Message; Insert: Partial<Message>; Update: Partial<Message> } };

const PEOPLE = 200;
const ROWS = 60;
const { STACSHIP_URL: url = "", STACSHIP_PUBLIC_KEY: key = "", STACSHIP_SECRET_KEY: secret = "", SERVER = "", SERVER_PID = "" } = process.env;
const server = createClient<Tables>({ url, key: secret });
let web = Number(SERVER_PID);

const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));
const run = (...command: string[]) => new TextDecoder().decode(Bun.spawnSync(command).stdout).trim();
const memory = () => Math.round(Number(run("ps", "-o", "rss=", "-p", String(web))) / 1024);
const processor = () => run("ps", "-o", "time=", "-p", String(web)).split(":").reduce((all, part) => all * 60 + Number(part), 0);
const within = (times: number[], part: number) => `${Math.round(times.sort((a, b) => a - b)[Math.ceil(times.length * part) - 1]!)} ms`;

async function until(what: string, isTrue: () => boolean) {
  for (const end = Date.now() + 30_000; !isTrue(); await sleep(5)) if (Date.now() > end) throw new Error(`FAILED: ${what}`);
}

const password = crypto.randomUUID();
const ask = async (path: string, body: object) => {
  const answer = await fetch(`${url}/api/v1${path}`, { method: "POST", headers: { apikey: secret, "Content-Type": "application/json" }, body: JSON.stringify(body) });
  if (!answer.ok) throw new Error(`FAILED: ${path} ${answer.status}`);
  return answer.json() as Promise<any>;
};
const people: { id: string; session: object }[] = [];
await Promise.all(Array.from({ length: 4 }, async (_, part) => {
  for (let n = part; n < PEOPLE; n += 4) {
    const email = `app${n}@example.test`;
    const { id } = await ask("/auth/users", { email, password });
    people.push({ id, session: await ask("/auth/sign-in", { email, password }) });
  }
}));
await sleep(1000);
const before = memory();

// Every saved session has ended, like in the morning, so all of them are renewed first.
const lists: Message[][] = [];
const arrived: number[] = [];
let renewed = 0;
let failures = 0;
const began = performance.now();
const stops = people.map(({ session }, n) => {
  let saved: string | null = JSON.stringify({ ...session, ends: 0 });
  const app = createClient<Tables>({ url, key, store: { get: () => saved, set: (value) => { saved = value; renewed += 1; } } });
  let newest = 0;

  return app.live.rows(app.from("messages").order("id", "desc").limit(50), (rows) => {
    lists[n] = rows;
    for (const row of rows) if (row.id > newest && row.body.startsWith("at ")) arrived.push(Date.now() - Number(row.body.slice(3)));
    newest = Math.max(newest, rows[0]?.id ?? 0);
  }, () => { failures += 1; });
});
await until("not everyone has their list", () => lists.filter(Boolean).length === PEOPLE);
console.log(`${PEOPLE} apps renewed ${renewed} sessions and showed their list in ${((performance.now() - began) / 1000).toFixed(2)} s`);
await sleep(500);
console.log(`web server: ${before} MB before, ${memory()} MB with them`);

const used = processor();
await sleep(4000);
console.log(`  while nothing changes: ${(((processor() - used) / 4) * 100).toFixed(1)}% of a processor`);

// Half of the rows are for everyone, and half for one person.
for (let n = 0; n < ROWS; n++) {
  await server.from("messages").insert({ owner: people[n % PEOPLE]!.id, is_public: n % 2 === 0, body: `at ${Date.now()}` });
  await sleep(150);
}
const expected = (ROWS / 2) * PEOPLE + ROWS / 2;
await until(`${arrived.length} of ${expected} rows arrived`, () => arrived.length >= expected);
await sleep(300);
const isRight = () => people.every(({ id }, n) => {
  const right = Array.from({ length: ROWS }, (_, i) => i).filter((i) => i % 2 === 0 || people[i % PEOPLE]!.id === id).length;
  return lists[n]!.filter((row) => row.body.startsWith("at ")).length === right && lists[n]!.every((row) => row.is_public || row.owner === id);
});
if (arrived.length !== expected || !isRight()) throw new Error("FAILED: a list isn't right");
console.log(`${ROWS} new rows, 6 a second: half within ${within(arrived, 0.5)}, 95% within ${within(arrived, 0.95)}, all within ${within(arrived, 1)}, ${memory()} MB`);

// The server restarts, and all of them come back.
process.kill(web);
await until("the server didn't stop", () => run("ps", "-o", "pid=", "-p", String(web)) === "" || run("ps", "-o", "stat=", "-p", String(web)).startsWith("Z"));
await sleep(2000);
const again = Bun.spawn([SERVER, "serve", "--port", new URL(url).port], { stdout: "ignore", stderr: "ignore" });
web = again.pid;
try {
  while (!(await fetch(`${url}/up`).catch(() => undefined))?.ok) await sleep(20);
  const back = performance.now();
  await server.from("messages").insert({ owner: people[0]!.id, is_public: true, body: "after" });
  await until("not everyone came back", () => lists.every((rows) => rows[0]?.body === "after"));
  console.log(`server restarted: everyone has the next row ${((performance.now() - back) / 1000).toFixed(1)} s after it answered again, ${memory()} MB`);
  if (failures) throw new Error(`FAILED: ${failures} lists gave up`);
  for (const stop of stops) stop();
  await sleep(500);
  console.log(`after everyone left: ${memory()} MB`);
} finally {
  again.kill();
  await again.exited;
}
process.exit(0);
