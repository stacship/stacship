import type { LiveGone, LiveJob, LiveQueries, LiveRow, LiveRows, LiveRun, StoredFile } from "./api.js";
import { type Http, StacShipError, inBrowser, pause, query } from "./http.js";
import { type Query, type TableTypes, compare } from "./rows.js";

/** A file in a live list. Ask for its address with `files(bucket).url(path)`. */
export type LiveFile = Omit<StoredFile, "bucket" | "url" | "url_expires_at">;
export type Stop = () => void;

type Kind = "rows" | "files" | "runs" | "jobs";
type Event = { name: string; data: any };
type Failed = (error: StacShipError) => void;

/** One thing that someone watches. */
interface Watch {
  kind: Kind;
  /** The query, or the ID of the run or job. */
  what: string;
  hear(event: Event): void;
  /** All events that came together were heard. */
  show(): void;
  /** Someone else is signed in. */
  forget(): void;
  fail: Failed;
}

/** What the server takes in one connection. */
const ROOM = { queries: 10, runs: 50, jobs: 50 };
/** The server sends something every 15 seconds, so after this time the connection is dead. In milliseconds. */
const SILENCE = 40_000;
const LONGEST_PAUSE = 15_000;

/** Shows what matches now, and again after every change. Everything that's watched shares a connection. */
export class Live {
  private readonly connections = new Set<Connection>();

  /** @internal */
  constructor(private readonly http: Http) {
    let person = http.session()?.user.id;
    http.onChange((user) => {
      if (user?.id === person) return;
      const was = person;
      person = user?.id;
      for (const connection of this.connections) connection.changePerson(was !== undefined);
    });
  }

  /**
   * Calls `show` with the list as the query sorts it, now and after each change. The table has to be in `[live]` of
   * `stacship.toml`. It connects again by itself. `failed` is only called when that wouldn't help, for example with a
   * column that doesn't exist, and nothing comes after it.
   */
  rows<Types extends TableTypes, Row>(query: Query<Types, Row>, show: (rows: Row[]) => void, failed?: Failed): Stop {
    return this.list("rows", query.address(), query.most, (a, b) => compare(a, b, query.sorts), show, failed);
  }

  /** Like `rows`, for the files of a bucket, sorted by path. `storage.files` has to be in `[live]`. */
  files(bucket: string, show: (files: LiveFile[]) => void, options: { prefix?: string; limit?: number; failed?: Failed } = {}): Stop {
    const { failed, ...filter } = options;
    const sorts = [{ column: "path", down: false, nullsFirst: false }];

    return this.list("files", bucket + query(filter), filter.limit ?? 100, (a, b) => compare(a, b, sorts), show, failed);
  }

  /** Calls `show` with a run, now and whenever its status changes. `agents.get` has the result. */
  run(id: string, show: (run: LiveRun) => void, failed?: Failed): Stop {
    return this.one("runs", id, show, failed);
  }

  /** The same for a job. Only with a secret key. */
  job(id: string, show: (job: LiveJob) => void, failed?: Failed): Stop {
    return this.one("jobs", id, show, failed);
  }

  /** @internal Wait until what's watched is `right`. */
  until<T>(watch: (show: (value: T) => void, failed: Failed) => Stop, right: (value: T) => boolean, signal?: AbortSignal): Promise<void> {
    return new Promise((done, fail) => {
      signal?.throwIfAborted();
      const end = (finish: () => void) => {
        signal?.removeEventListener("abort", abort);
        stop();
        finish();
      };
      const abort = () => end(() => fail(signal!.reason));
      const stop = watch(
        (value) => right(value) && end(done),
        (error) => end(() => fail(error)),
      );
      signal?.addEventListener("abort", abort, { once: true });
    });
  }

  private one<T>(kind: Kind, what: string, show: (value: T) => void, fail: Failed = report): Stop {
    let now: T | undefined;

    return this.add({ kind, what, fail, hear: ({ data }) => (now = data), show: () => now && show(now), forget: () => {} });
  }

  private list<Row>(kind: Kind, what: string, most: number, sort: (a: Row, b: Row) => number, show: (rows: Row[]) => void, fail: Failed = report): Stop {
    let [key, rows]: [string[], Map<string, Row>] = [[], new Map()];
    /** The last row of the first list, if there were more. Nobody knows what is after it. */
    let end: Row | undefined;
    let countAtFirst = 0;
    /** Whether we sort like the server. Not with enums, for example, whose order only Postgres knows. */
    let canSort = true;
    let isOld = false;
    const keyOf = (row: any) => JSON.stringify(key.map((column) => row[column]));
    // Like the server, which sorts by the key at last...
    const order = (a: Row, b: Row) => sort(a, b) || compare(a, b, key.map((column) => ({ column, down: false, nullsFirst: false })));
    const watch: Watch = {
      kind,
      what,
      fail,
      hear({ name, data }) {
        if (name === "rows") {
          const first = data as LiveRows;
          key = first.key;
          const all = first.rows as Row[];
          rows = new Map(all.map((row) => [keyOf(row), row]));
          countAtFirst = all.length;
          end = first.has_more ? all.at(-1) : undefined;
          canSort = all.every((row, place) => place === 0 || order(all[place - 1]!, row) < 0);
          isOld = false;
        } else if (name === "row") {
          const row = (data as LiveRow).row as Row;
          const known = rows.get(keyOf(row));
          if (!canSort && (!known || sort(known, row) !== 0)) isOld = true;
          rows.set(keyOf(row), row);
        } else if (name === "gone") {
          rows.delete(keyOf((data as LiveGone).key));
          if (!canSort && end) isOld = true;
        }
      },
      show: () => {
        let sorted = [...rows.values()];
        if (canSort) {
          sorted.sort(order);
          if (end) {
            const last = end;
            sorted = sorted.filter((row) => order(row, last) <= 0);
            // Rows left, and those that take their place never came...
            isOld = sorted.length < countAtFirst;
          }
        }
        if (isOld) this.find(watch)?.restart();
        if (canSort || !isOld) show(sorted.slice(0, most));
      },
      forget: () => {
        [rows, end] = [new Map(), undefined];
        show([]);
      },
    };

    return this.add(watch);
  }

  private find(watch: Watch): Connection | undefined {
    return [...this.connections].find((connection) => connection.has(watch));
  }

  private add(watch: Watch): Stop {
    let connection = [...this.connections].find((connection) => connection.hasRoom(watch.kind));
    if (!connection) {
      connection = new Connection(this.http, () => this.connections.delete(connection!));
      this.connections.add(connection);
    }
    connection.add(watch);

    return () => connection.remove(watch);
  }
}

function report(error: StacShipError): void {
  console.error("StacShip can't show live updates:", error);
}

/** Calls the app's code. A mistake in it mustn't end the connection. */
function safely(work: () => void): void {
  try {
    work();
  } catch (error) {
    console.error(error);
  }
}

class Connection {
  private readonly watches = new Map<string, Watch>();
  private number = 0;
  private now: AbortController | undefined;
  private isPlanned = false;

  constructor(
    private readonly http: Http,
    private readonly empty: () => void,
  ) {}

  has(watch: Watch): boolean {
    return [...this.watches.values()].includes(watch);
  }

  hasRoom(kind: Kind): boolean {
    const count = (...kinds: Kind[]) => [...this.watches.values()].filter((watch) => kinds.includes(watch.kind)).length;

    return kind === "rows" || kind === "files" ? count("rows", "files") < ROOM.queries : count(kind) < ROOM[kind];
  }

  add(watch: Watch): void {
    this.watches.set(`q${this.number++}`, watch);
    this.restart();
  }

  /** The connection stays open for the others, and forgets this one when it connects again. */
  remove(watch: Watch): void {
    for (const [name, known] of this.watches) if (known === watch) this.watches.delete(name);
    if (this.watches.size > 0) return;
    this.now?.abort();
    this.now = undefined;
    this.empty();
  }

  changePerson(wasSomeone: boolean): void {
    if (wasSomeone) for (const watch of [...this.watches.values()]) safely(() => watch.forget());
    this.restart();
  }

  /** Connect with everything that's watched now. Once, even if several are added at the same time. */
  restart(): void {
    if (this.isPlanned) return;
    this.isPlanned = true;
    queueMicrotask(() => {
      this.isPlanned = false;
      this.now?.abort();
      if (this.watches.size === 0) return;
      this.now = new AbortController();
      this.stay(this.now.signal).catch((error) => console.error(error));
    });
  }

  private async stay(signal: AbortSignal): Promise<void> {
    for (let failures = 0; !signal.aborted; ) {
      const [person, started] = [this.http.session()?.user.id, Date.now()];
      let seconds = 0;
      try {
        await this.listen(new Map(this.watches), signal);
      } catch (error) {
        // Whoever stopped it or signed out has started a new one, if there's still something to watch...
        if (signal.aborted || this.http.session()?.user.id !== person) return;
        const refusal = error instanceof StacShipError && error.status >= 400 && error.status < 500 && error.status !== 429;
        if (refusal) {
          await this.dropWrong(error, signal);
          if (this.watches.size === 0) return this.empty();
        }
        seconds = (error instanceof StacShipError && error.retryAfter) || 0;
      }
      // It usually ends after some minutes. One that ends at once is a failure, too...
      failures = Date.now() - started > 5000 ? 0 : failures + 1;
      const ms = Math.min(500 * 2 ** failures, LONGEST_PAUSE) * (0.5 + Math.random());
      await this.rest(Math.max(seconds * 1000, ms), signal);
    }
  }

  /** A pause that also ends when the device is online again. */
  private async rest(ms: number, signal: AbortSignal): Promise<void> {
    const online = new AbortController();
    const wake = () => online.abort();
    signal.addEventListener("abort", wake, { once: true });
    if (inBrowser) addEventListener("online", wake, { once: true });
    await pause(ms, online.signal).catch(() => {});
    signal.removeEventListener("abort", wake);
    if (inBrowser) removeEventListener("online", wake);
  }

  /** The server refuses all of it when one is wrong. Find out which, tell them, and go on with the others. */
  private async dropWrong(error: StacShipError, signal: AbortSignal): Promise<void> {
    const drop = (name: string, watch: Watch, reason: StacShipError) => {
      if (this.watches.delete(name)) safely(() => watch.fail(reason));
    };
    const all = [...this.watches];
    if (all.length === 1) return drop(...all[0]!, error);
    for (const [name, watch] of all) {
      try {
        const alone = new AbortController();
        const answer = await this.open(new Map([[name, watch]]), alone.signal);
        alone.abort();
        await answer.body?.cancel().catch(() => {});
      } catch (reason) {
        if (signal.aborted) return;
        if (reason instanceof StacShipError && reason.status >= 400 && reason.status < 500 && reason.status !== 429) drop(name, watch, reason);
      }
    }
  }

  private open(watches: Map<string, Watch>, signal: AbortSignal): Promise<Response> {
    const body: LiveQueries = {};
    for (const [name, { kind, what }] of watches) {
      if (kind === "rows" || kind === "files") (body[kind] ??= {})[name] = what;
      else if (!(body[kind] ??= []).includes(what)) body[kind].push(what);
    }

    return this.http.open("/live", { method: "POST", body, signal });
  }

  /** Until the server ends the connection. */
  private async listen(watches: Map<string, Watch>, signal: AbortSignal): Promise<void> {
    const dead = new AbortController();
    const stop = () => dead.abort(signal.reason);
    signal.addEventListener("abort", stop, { once: true });
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      const answer = await this.open(watches, dead.signal);
      const reader = answer.body!.getReader();
      const decoder = new TextDecoder();
      for (let text = ""; ; ) {
        clearTimeout(timer);
        timer = setTimeout(() => dead.abort(), SILENCE);
        const { done, value } = await reader.read();
        if (done || signal.aborted) return;
        const parts = (text + decoder.decode(value, { stream: true })).split("\n\n");
        text = parts.pop()!;
        this.tell(watches, parts.flatMap(parse));
      }
    } finally {
      clearTimeout(timer);
      dead.abort();
      signal.removeEventListener("abort", stop);
    }
  }

  private tell(watches: Map<string, Watch>, events: Event[]): void {
    const heard = new Set<Watch>();
    for (const event of events) {
      for (const [name, watch] of watches) {
        const isFor =
          event.name === "run" || event.name === "job"
            ? watch.kind === `${event.name}s` && watch.what === event.data.id
            : name === event.data.query;
        if (!isFor || this.watches.get(name) !== watch) continue;
        watch.hear(event);
        heard.add(watch);
      }
    }
    for (const watch of heard) if (this.has(watch)) safely(() => watch.show());
  }
}

/** One event. Lines without one only keep the connection open. */
function parse(text: string): Event[] {
  const found = /^event: (\w+)\ndata: (.*)$/m.exec(text);

  return found ? [{ name: found[1]!, data: JSON.parse(found[2]!) }] : [];
}
