import type { ErrorCode, Session, User } from "./api.js";

/** What the SDK itself finds out, before or instead of an answer. */
export type OwnCode = "no_connection" | "signed_out" | "secret_key_in_app" | "not_possible_here";

/** Every call that doesn't work throws this. Decide on `code`; the texts can change. */
export class StacShipError extends Error {
  override readonly name = "StacShipError";
  /** New codes can be added, so handle ones you don't know by `status`. */
  readonly code: ErrorCode | OwnCode | (string & {});
  /** What to do about it, for people and coding agents. */
  readonly fix: string;
  /** Of the answer, or 0 if there was none. */
  readonly status: number;
  /** For `rate_limited`: how many seconds to wait. */
  readonly retryAfter: number | undefined;

  constructor(code: ErrorCode | OwnCode | (string & {}), message: string, fix: string, status = 0, retryAfter?: number) {
    super(message);
    this.code = code;
    this.fix = fix;
    this.status = status;
    this.retryAfter = retryAfter;
  }
}

/** Where a session is kept, as a text. `localStorage` in browsers, and only in memory elsewhere. */
export interface SessionStore {
  get(): string | null;
  set(value: string | null): void;
}

export interface ClientOptions {
  /** The address of the StacShip server, such as `https://api.example.com`. */
  url: string;
  /** The project's public key in apps, or a secret key on a server. */
  key: string;
  /** Act as the user that this access token belongs to. For a server that got it with a request. */
  token?: string | undefined;
  store?: SessionStore | undefined;
  fetch?: ((url: string, options: RequestInit) => Promise<Response>) | undefined;
}

/** For calls that can take long. */
export interface CallOptions {
  signal?: AbortSignal | undefined;
}

/** @internal */
export type Saved = Session & { ends: number };

/** @internal */
export interface Ask extends CallOptions {
  method?: string;
  body?: unknown;
  /** Without the user's token. */
  alone?: boolean;
  /** Doing it twice is the same as doing it once. Always so for GET. */
  repeat?: boolean;
  idempotencyKey?: string | undefined;
}

const TRIES = 4;
/** A renewal starts this long before the token ends, in milliseconds. */
const EARLY = 30_000;
/** How long an answer may take. The server's own limits are shorter. */
const LONGEST = 60_000;
/** Whoever has to wait longer than this, in seconds, gets the error instead. */
const LONGEST_PAUSE = 10;
/** With these, the server did nothing. */
const UNTOUCHED = ["project_busy", "table_locked"];

/** @internal Browsers, with their workers. There, everyone can read the code and its keys. */
export const inBrowser = typeof document !== "undefined" || typeof (globalThis as any).importScripts === "function";

/** @internal */
export function pause(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((done, fail) => {
    signal?.throwIfAborted();
    const stop = () => {
      clearTimeout(timer);
      fail(signal!.reason);
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", stop);
      done();
    }, ms);
    signal?.addEventListener("abort", stop, { once: true });
  });
}

/** @internal `crypto.randomUUID` only exists on pages with HTTPS. */
export function randomId(): string {
  const text = Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, "0")).join("");

  return text.replace(/^(.{8})(.{4}).(.{3}).(.{3})(.{12})$/, "$1-$2-4$3-a$4-$5");
}

/** @internal An address's query without what wasn't given. */
export function query(values: object): string {
  const given = Object.entries(values).filter(([, value]) => value !== undefined && value !== null);

  return given.length ? `?${new URLSearchParams(given.map(([name, value]) => [name, String(value)]))}` : "";
}

function memory(): SessionStore {
  let kept: string | null = null;

  return { get: () => kept, set: (value) => void (kept = value) };
}

function browserStore(name: string): SessionStore {
  try {
    localStorage.getItem(name);
  } catch {
    // The person blocks it. They stay signed in until the page closes...
    return memory();
  }

  return {
    get: () => localStorage.getItem(name),
    set: (value) => (value === null ? localStorage.removeItem(name) : localStorage.setItem(name, value)),
  };
}

/** @internal Sends requests, and keeps the session that they need. */
export class Http {
  readonly url: string;
  private readonly store: SessionStore;
  private readonly fetch: NonNullable<ClientOptions["fetch"]>;
  private renewing: Promise<string | undefined> | undefined;
  private known: string | undefined;
  private readonly listeners = new Set<(user: User | null) => void>();

  // Private like this, `console.log` doesn't show them. Both have something of the key...
  readonly #name: string;
  readonly #options: ClientOptions;

  constructor(options: ClientOptions) {
    this.#options = options;
    if (inBrowser && options.key.startsWith("stacship_secret_")) {
      throw new StacShipError(
        "secret_key_in_app",
        "This is a secret key. Everyone who opens the page could read it and reach all data.",
        "Use the project's public key here, and revoke this one if the page was ever online.",
      );
    }
    this.url = `${options.url.replace(/\/+$/, "")}/api/v1`;
    this.#name = `stacship.${new URL(options.url).host}.${options.key.slice(-12)}`;
    this.fetch = options.fetch ?? ((url, init) => fetch(url, init));
    const usesBrowser = !options.store && typeof localStorage !== "undefined" && inBrowser;
    this.store = options.store ?? (usesBrowser ? browserStore(this.#name) : memory());
    this.known = this.describe();
    // Another tab signed in or out...
    if (usesBrowser) addEventListener("storage", (event) => [this.#name, null].includes(event.key) && this.tell());
  }

  /** For what else the browser keeps for this project. */
  nameOf(what: string): string {
    return `${this.#name}.${what}`;
  }

  session(): Saved | null {
    try {
      const saved = JSON.parse(this.store.get() ?? "null");
      return saved?.refresh_token ? saved : null;
    } catch {
      return null;
    }
  }

  save(session: Session | null): void {
    this.store.set(session && JSON.stringify({ ...session, ends: Date.now() + session.expires_in * 1000 }));
    this.tell();
  }

  saveUser(user: User): void {
    const saved = this.session();
    if (saved?.user.id !== user.id) return;
    this.store.set(JSON.stringify({ ...saved, user }));
    this.tell();
  }

  /** Called when someone else is signed in, or something about them changes. */
  onChange(listener: (user: User | null) => void): () => void {
    this.listeners.add(listener);

    return () => void this.listeners.delete(listener);
  }

  private describe(): string {
    return JSON.stringify(this.session()?.user ?? null);
  }

  private tell(): void {
    const now = this.describe();
    if (now === this.known) return;
    this.known = now;
    for (const listener of [...this.listeners]) listener(JSON.parse(now));
  }

  /** Only one at a time, also among the tabs of a browser. */
  inTurn<T>(work: () => Promise<T>): Promise<T> {
    const locks = inBrowser ? navigator.locks : undefined;

    return locks ? (locks.request(this.#name, work) as Promise<T>) : work();
  }

  /** The user's access token, renewed if it ends soon or the server refused it. */
  async token(refused?: string): Promise<string | undefined> {
    if (this.#options.token) return this.#options.token;
    const saved = this.session();
    if (!saved || isGood(saved, refused)) return saved?.access_token;
    this.renewing ??= this.inTurn(() => this.renew(refused)).finally(() => (this.renewing = undefined));

    return this.renewing;
  }

  private async renew(refused?: string): Promise<string | undefined> {
    // Read again, because another tab may have done it while this one waited for its turn...
    const saved = this.session();
    if (!saved || isGood(saved, refused)) return saved?.access_token;
    const isSame = () => this.session()?.refresh_token === saved.refresh_token;
    const body = { refresh_token: saved.refresh_token };
    try {
      const next = await this.send<Session>("/auth/refresh", { method: "POST", body, alone: true, repeat: true });
      if (isSame()) this.save(next);

      return next.access_token;
    } catch (error) {
      if (!(error instanceof StacShipError)) throw error;
      const isOver = [400, 401, 403].includes(error.status) && !error.code.startsWith("key_");
      if (isOver && isSame()) this.save(null);
      // Without a connection, the old one still works for its last seconds...
      if (!isOver && saved.access_token !== refused && saved.ends > Date.now()) return saved.access_token;
      throw error;
    }
  }

  /** Send a request and read its answer. */
  async send<T>(path: string, ask: Ask = {}): Promise<T> {
    return this.attempt(path, ask, (answer) => answer.json() as Promise<T>);
  }

  /** Send a request and return the answer as soon as it begins. */
  open(path: string, ask: Ask): Promise<Response> {
    return this.attempt(path, ask);
  }

  private attempt(path: string, ask: Ask): Promise<Response>;
  private attempt<T>(path: string, ask: Ask, read: (answer: Response) => Promise<T>): Promise<T>;
  private async attempt(path: string, ask: Ask, read?: (answer: Response) => Promise<unknown>): Promise<unknown> {
    const { method = "GET", signal } = ask;
    const body = ask.body === undefined ? undefined : JSON.stringify(ask.body);
    const isSafe = method === "GET" || ask.repeat || ask.idempotencyKey !== undefined;
    const person = this.session()?.user.id;
    let refused: string | undefined;

    for (let turn = 1; ; turn++) {
      signal?.throwIfAborted();
      const token = ask.alone ? undefined : await this.token(refused);
      // Never do with one person's permissions what another one asked for...
      if (!ask.alone && this.session()?.user.id !== person) {
        throw new StacShipError("signed_out", "Someone signed in or out before this was sent.", "Try it again if it still makes sense.");
      }
      const headers: Record<string, string> = { apikey: this.#options.key };
      if (token) headers["Authorization"] = `Bearer ${token}`;
      if (body !== undefined) headers["Content-Type"] = "application/json";
      if (ask.idempotencyKey !== undefined) headers["Idempotency-Key"] = ask.idempotencyKey;

      const clock = new AbortController();
      const stop = () => clock.abort(signal!.reason);
      signal?.addEventListener("abort", stop, { once: true });
      const timer = setTimeout(() => clock.abort(), LONGEST);
      let answer: Response;
      let error: StacShipError | undefined;
      try {
        answer = await this.fetch(this.url + path, {
          method,
          headers,
          signal: clock.signal,
          ...(body !== undefined && { body }),
        });
        if (answer.ok) return read ? await read(answer) : answer;
        error = await describe(answer);
      } catch {
        signal?.throwIfAborted();
        if (isSafe && turn < TRIES) {
          await pause(250 * 2 ** turn * (0.5 + Math.random()), signal);
          continue;
        }
        throw new StacShipError(
          "no_connection",
          `${new URL(this.url).host} didn't answer.`,
          isSafe ? "Check the connection and try again." : "Check the connection. It may have been done, so look before you try again.",
        );
      } finally {
        clearTimeout(timer);
        // An answer that goes on still has to end with the signal...
        if (read || error) signal?.removeEventListener("abort", stop);
      }

      if (error.code === "token_invalid" && token && !refused && !this.#options.token && !ask.alone) {
        refused = token;
        continue;
      }
      const wasUntouched = answer.status === 429 || UNTOUCHED.includes(error.code);
      const isPassing = wasUntouched || (isSafe && [502, 503, 504].includes(answer.status));
      const seconds = error.retryAfter ?? turn;
      if (!isPassing || turn >= TRIES || seconds > LONGEST_PAUSE) throw error;
      await pause(seconds * 1000 * (1 + Math.random() / 4), signal);
    }
  }
}

function isGood(session: Saved, refused?: string): boolean {
  return session.access_token !== refused && session.ends - Date.now() > EARLY;
}

/** The error that an answer has. A proxy in front of the server answers with something else. */
async function describe(answer: Response): Promise<StacShipError> {
  const after = Number(answer.headers.get("retry-after") ?? NaN);
  const found = await answer.json().then((body) => body?.error, () => undefined);
  const { code = "server_error", message = `The server answered with ${answer.status}.`, fix = "Try again later." } = found ?? {};

  return new StacShipError(code, message, fix, answer.status, Number.isFinite(after) ? after : undefined);
}
