// Written by `stacship sdk`. Don't edit this file, because the next `stacship sdk` replaces it. StacShip's SDK has the MIT license.
/* eslint-disable */

class StacShipError extends Error {
  name = "StacShipError";
  code;
  fix;
  status;
  retryAfter;
  constructor(code, message, fix, status = 0, retryAfter) {
    super(message);
    this.code = code;
    this.fix = fix;
    this.status = status;
    this.retryAfter = retryAfter;
  }
}
var TRIES = 4;
var EARLY = 30000;
var LONGEST = 60000;
var LONGEST_PAUSE = 10;
var UNTOUCHED = ["project_busy", "table_locked"];
var inBrowser = typeof document !== "undefined" || typeof globalThis.importScripts === "function";
function pause(ms, signal) {
  return new Promise((done, fail) => {
    signal?.throwIfAborted();
    const stop = () => {
      clearTimeout(timer);
      fail(signal.reason);
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", stop);
      done();
    }, ms);
    signal?.addEventListener("abort", stop, { once: true });
  });
}
function randomId() {
  const text = Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, "0")).join("");
  return text.replace(/^(.{8})(.{4}).(.{3}).(.{3})(.{12})$/, "$1-$2-4$3-a$4-$5");
}
function query(values) {
  const given = Object.entries(values).filter(([, value]) => value !== undefined && value !== null);
  return given.length ? `?${new URLSearchParams(given.map(([name, value]) => [name, String(value)]))}` : "";
}
function memory() {
  let kept = null;
  return { get: () => kept, set: (value) => void (kept = value) };
}
function browserStore(name) {
  try {
    localStorage.getItem(name);
  } catch {
    return memory();
  }
  return {
    get: () => localStorage.getItem(name),
    set: (value) => value === null ? localStorage.removeItem(name) : localStorage.setItem(name, value)
  };
}

class Http {
  url;
  store;
  fetch;
  renewing;
  known;
  listeners = new Set;
  #name;
  #options;
  constructor(options) {
    this.#options = options;
    if (inBrowser && options.key.startsWith("stacship_secret_")) {
      throw new StacShipError("secret_key_in_app", "This is a secret key. Everyone who opens the page could read it and reach all data.", "Use the project's public key here, and revoke this one if the page was ever online.");
    }
    this.url = `${options.url.replace(/\/+$/, "")}/api/v1`;
    this.#name = `stacship.${new URL(options.url).host}.${options.key.slice(-12)}`;
    this.fetch = options.fetch ?? ((url, init) => fetch(url, init));
    const usesBrowser = !options.store && typeof localStorage !== "undefined" && inBrowser;
    this.store = options.store ?? (usesBrowser ? browserStore(this.#name) : memory());
    this.known = this.describe();
    if (usesBrowser)
      addEventListener("storage", (event) => [this.#name, null].includes(event.key) && this.tell());
  }
  nameOf(what) {
    return `${this.#name}.${what}`;
  }
  session() {
    try {
      const saved = JSON.parse(this.store.get() ?? "null");
      return saved?.refresh_token ? saved : null;
    } catch {
      return null;
    }
  }
  save(session) {
    this.store.set(session && JSON.stringify({ ...session, ends: Date.now() + session.expires_in * 1000 }));
    this.tell();
  }
  saveUser(user) {
    const saved = this.session();
    if (saved?.user.id !== user.id)
      return;
    this.store.set(JSON.stringify({ ...saved, user }));
    this.tell();
  }
  onChange(listener) {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  }
  describe() {
    return JSON.stringify(this.session()?.user ?? null);
  }
  tell() {
    const now = this.describe();
    if (now === this.known)
      return;
    this.known = now;
    for (const listener of [...this.listeners])
      listener(JSON.parse(now));
  }
  inTurn(work) {
    const locks = inBrowser ? navigator.locks : undefined;
    return locks ? locks.request(this.#name, work) : work();
  }
  async token(refused) {
    if (this.#options.token)
      return this.#options.token;
    const saved = this.session();
    if (!saved || isGood(saved, refused))
      return saved?.access_token;
    this.renewing ??= this.inTurn(() => this.renew(refused)).finally(() => this.renewing = undefined);
    return this.renewing;
  }
  async renew(refused) {
    const saved = this.session();
    if (!saved || isGood(saved, refused))
      return saved?.access_token;
    const isSame = () => this.session()?.refresh_token === saved.refresh_token;
    const body = { refresh_token: saved.refresh_token };
    try {
      const next = await this.send("/auth/refresh", { method: "POST", body, alone: true, repeat: true });
      if (isSame())
        this.save(next);
      return next.access_token;
    } catch (error) {
      if (!(error instanceof StacShipError))
        throw error;
      const isOver = [400, 401, 403].includes(error.status) && !error.code.startsWith("key_");
      if (isOver && isSame())
        this.save(null);
      if (!isOver && saved.access_token !== refused && saved.ends > Date.now())
        return saved.access_token;
      throw error;
    }
  }
  async send(path, ask = {}) {
    return this.attempt(path, ask, (answer) => answer.json());
  }
  open(path, ask) {
    return this.attempt(path, ask);
  }
  async attempt(path, ask, read) {
    const { method = "GET", signal } = ask;
    const body = ask.body === undefined ? undefined : JSON.stringify(ask.body);
    const isSafe = method === "GET" || ask.repeat || ask.idempotencyKey !== undefined;
    const person = this.session()?.user.id;
    let refused;
    for (let turn = 1;; turn++) {
      signal?.throwIfAborted();
      const token = ask.alone ? undefined : await this.token(refused);
      if (!ask.alone && this.session()?.user.id !== person) {
        throw new StacShipError("signed_out", "Someone signed in or out before this was sent.", "Try it again if it still makes sense.");
      }
      const headers = { apikey: this.#options.key };
      if (token)
        headers["Authorization"] = `Bearer ${token}`;
      if (body !== undefined)
        headers["Content-Type"] = "application/json";
      if (ask.idempotencyKey !== undefined)
        headers["Idempotency-Key"] = ask.idempotencyKey;
      const clock = new AbortController;
      const stop = () => clock.abort(signal.reason);
      signal?.addEventListener("abort", stop, { once: true });
      const timer = setTimeout(() => clock.abort(), LONGEST);
      let answer;
      let error;
      try {
        answer = await this.fetch(this.url + path, {
          method,
          headers,
          signal: clock.signal,
          ...body !== undefined && { body }
        });
        if (answer.ok)
          return read ? await read(answer) : answer;
        error = await describe(answer);
      } catch {
        signal?.throwIfAborted();
        if (isSafe && turn < TRIES) {
          await pause(250 * 2 ** turn * (0.5 + Math.random()), signal);
          continue;
        }
        throw new StacShipError("no_connection", `${new URL(this.url).host} didn't answer.`, isSafe ? "Check the connection and try again." : "Check the connection. It may have been done, so look before you try again.");
      } finally {
        clearTimeout(timer);
        if (read || error)
          signal?.removeEventListener("abort", stop);
      }
      if (error.code === "token_invalid" && token && !refused && !this.#options.token && !ask.alone) {
        refused = token;
        continue;
      }
      const wasUntouched = answer.status === 429 || UNTOUCHED.includes(error.code);
      const isPassing = wasUntouched || isSafe && [502, 503, 504].includes(answer.status);
      const seconds = error.retryAfter ?? turn;
      if (!isPassing || turn >= TRIES || seconds > LONGEST_PAUSE)
        throw error;
      await pause(seconds * 1000 * (1 + Math.random() / 4), signal);
    }
  }
}
function isGood(session, refused) {
  return session.access_token !== refused && session.ends - Date.now() > EARLY;
}
async function describe(answer) {
  const after = Number(answer.headers.get("retry-after") ?? NaN);
  const found = await answer.json().then((body) => body?.error, () => {
    return;
  });
  const { code = "server_error", message = `The server answered with ${answer.status}.`, fix = "Try again later." } = found ?? {};
  return new StacShipError(code, message, fix, answer.status, Number.isFinite(after) ? after : undefined);
}

class Agents {
  http;
  live;
  constructor(http, live) {
    this.http = http;
    this.live = live;
  }
  start(agent, input = {}, { idempotencyKey = randomId(), as, signal } = {}) {
    const body = { input, ...as && { as } };
    return this.http.send(`/agents/${encodeURIComponent(agent)}/runs`, { method: "POST", body, idempotencyKey, signal });
  }
  get(run, options = {}) {
    return this.http.send(`/runs/${encodeURIComponent(run)}`, options);
  }
  async wait(run, options = {}) {
    const isOver = ({ status }) => ["completed", "failed", "cancelled"].includes(status);
    await this.live.until((show, fail) => this.live.run(run, show, fail), isOver, options.signal);
    return this.get(run, options);
  }
  list(filter = {}) {
    const { signal, ...rest } = filter;
    return this.http.send(`/runs${query(rest)}`, { signal });
  }
  cancel(run) {
    return this.http.send(`/runs/${encodeURIComponent(run)}/cancel`, { method: "POST" });
  }
  retry(run) {
    return this.http.send(`/runs/${encodeURIComponent(run)}/retry`, { method: "POST" });
  }
  events(run, filter = {}) {
    const { signal, ...rest } = filter;
    return this.http.send(`/runs/${encodeURIComponent(run)}/events${query(rest)}`, { signal });
  }
  decide(run, approval, body) {
    const path = `/runs/${encodeURIComponent(run)}/approvals/${encodeURIComponent(approval)}`;
    return this.http.send(path, { method: "POST", body });
  }
}

class Auth {
  http;
  constructor(http) {
    this.http = http;
  }
  get user() {
    return this.http.session()?.user ?? null;
  }
  onChange(listener) {
    const stop = this.http.onChange(listener);
    listener(this.user);
    return stop;
  }
  token() {
    return this.http.token();
  }
  signUp(body) {
    return this.ask("/auth/sign-up", body);
  }
  verify(body) {
    return this.begin("/auth/verify", body);
  }
  signIn(body) {
    return this.begin("/auth/sign-in", body);
  }
  signInWithToken(body) {
    return this.begin("/auth/sign-in/token", body);
  }
  forgotPassword(body) {
    return this.ask("/auth/forgot-password", body);
  }
  resetPassword(body) {
    return this.begin("/auth/reset-password", body);
  }
  async signInWith(provider, redirect_url) {
    if (!inBrowser || !globalThis.crypto?.subtle) {
      throw new StacShipError("not_possible_here", "This only works on a website with HTTPS, or on localhost.", "Open the page with HTTPS. Outside of browsers, use `signInWithToken`.");
    }
    const code_verifier = encode(crypto.getRandomValues(new Uint8Array(32)));
    const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(code_verifier));
    const code_challenge = encode(new Uint8Array(hash));
    const { url } = await this.ask("/auth/sign-in/web", { provider, redirect_url, code_challenge });
    sessionStorage.setItem(this.http.nameOf("verifier"), code_verifier);
    location.assign(url);
  }
  async finishSignIn() {
    const body = this.cameBack();
    return body && this.begin("/auth/sign-in/code", body);
  }
  async finishAdding(body = {}) {
    const found = this.cameBack();
    return found && this.addProvider({ ...found, ...body });
  }
  cameBack() {
    const address = new URL(location.href);
    const [code, error] = [address.searchParams.get("code"), address.searchParams.get("error")];
    const name = this.http.nameOf("verifier");
    const code_verifier = sessionStorage.getItem(name);
    if (!code_verifier || !code && !error)
      return null;
    sessionStorage.removeItem(name);
    const message = address.searchParams.get("error_description") ?? "The sign-in didn't finish.";
    for (const used of ["code", "error", "error_description"])
      address.searchParams.delete(used);
    history.replaceState(history.state, "", address);
    if (!code)
      throw new StacShipError(error, message, "Let the person try again.");
    return { code, code_verifier };
  }
  async signOut({ everywhere = false } = {}) {
    await this.http.inTurn(async () => {
      const session = this.http.session();
      this.http.save(null);
      if (!session)
        return;
      const body = { refresh_token: session.refresh_token, everywhere };
      await this.http.send("/auth/sign-out", { method: "POST", body, alone: true, repeat: true });
    });
  }
  load() {
    return this.keep(this.http.send("/auth/user"));
  }
  changePassword(body) {
    return this.http.send("/auth/user/password", { method: "POST", body });
  }
  changeEmail(body) {
    return this.http.send("/auth/user/email", { method: "POST", body });
  }
  confirmEmail(body) {
    return this.keep(this.http.send("/auth/user/email/confirm", { method: "POST", body }));
  }
  addProvider(body) {
    return this.keep(this.http.send("/auth/user/providers", { method: "POST", body }));
  }
  removeProvider(provider, body = {}) {
    return this.keep(this.http.send(`/auth/user/providers/${provider}`, { method: "DELETE", body }));
  }
  async deleteAccount(body = {}) {
    await this.http.send("/auth/user", { method: "DELETE", body });
    this.http.save(null);
  }
  ask(path, body) {
    return this.http.send(path, { method: "POST", body, alone: true });
  }
  async begin(path, body) {
    const session = await this.ask(path, body);
    this.http.save(session);
    return session.user;
  }
  async keep(asked) {
    const user = await asked;
    this.http.saveUser(user);
    return user;
  }
}
function encode(bytes) {
  return btoa(String.fromCharCode(...bytes)).replace(/[+/=]/g, (sign) => ({ "+": "-", "/": "_" })[sign] ?? "");
}

class People {
  http;
  constructor(http) {
    this.http = http;
  }
  list(filter = {}) {
    const { signal, ...rest } = filter;
    return this.http.send(`/auth/users${query(rest)}`, { signal });
  }
  get(id) {
    return this.http.send(`/auth/users/${encodeURIComponent(id)}`);
  }
  create(body) {
    return this.http.send("/auth/users", { method: "POST", body });
  }
  update(id, body) {
    return this.http.send(`/auth/users/${encodeURIComponent(id)}`, { method: "PATCH", body });
  }
  delete(id) {
    return this.http.send(`/auth/users/${encodeURIComponent(id)}`, { method: "DELETE" });
  }
}

var TRIES2 = 3;
var EARLY2 = 60000;
var MOST_KNOWN = 1000;

class Addresses {
  known = new Map;
  constructor(http) {
    let person = http.session()?.user.id;
    http.onChange((user) => {
      if (user?.id !== person)
        this.known.clear();
      person = user?.id;
    });
  }
  async get(path, ask) {
    const file = await this.known.get(path);
    if (file && (!file.url_expires_at || Date.parse(file.url_expires_at) - Date.now() > EARLY2))
      return file;
    const asked = ask();
    if (this.known.size >= MOST_KNOWN)
      this.known.clear();
    this.known.set(path, asked);
    asked.catch(() => this.known.delete(path));
    return asked;
  }
  forget(path) {
    this.known.delete(path);
  }
}

class Bucket {
  http;
  addresses;
  name;
  constructor(http, addresses, name) {
    this.http = http;
    this.addresses = addresses;
    this.name = name;
  }
  at(path = "") {
    return ["/storage", ...[this.name, ...path ? path.split("/") : []].map(encodeURIComponent)].join("/");
  }
  async upload(path, content, options = {}) {
    const { signal, onProgress } = options;
    const file = content instanceof Blob ? content : new Blob([content]);
    const type = options.type ?? (file.type || "application/octet-stream");
    const body = { path, size: file.size, type, replace: options.replace ?? false };
    const upload = await this.http.send(this.at(), { method: "POST", body, repeat: true, signal });
    onProgress?.(0);
    for (let turn = 1;; turn++) {
      const status = await put(upload, file, signal, onProgress).catch(() => 0);
      signal?.throwIfAborted();
      if (status >= 200 && status < 300)
        break;
      if (turn >= TRIES2 || status >= 400 && status < 500) {
        throw new StacShipError(status ? "upload_incomplete" : "no_connection", status ? `The storage refused the file with ${status}.` : "The file didn't get to the storage.", "Check the connection and upload the file again.", status);
      }
      await pause(500 * 2 ** turn, signal);
    }
    const stored = await this.http.send(`/uploads/${upload.id}`, { method: "POST", repeat: true, signal });
    this.addresses.forget(this.at(path));
    onProgress?.(1);
    return stored;
  }
  get(path, options = {}) {
    return this.http.send(this.at(path), options);
  }
  async url(path) {
    const { url } = await this.addresses.get(this.at(path), () => this.get(path));
    if (!url) {
      throw new StacShipError("not_found", "The content of this file is gone.", "Upload it again, with `replace`.", 404);
    }
    return url;
  }
  async download(path, { signal } = {}) {
    const url = await this.url(path);
    try {
      const answer = await fetch(url, signal ? { signal } : {});
      if (answer.ok)
        return await answer.blob();
    } catch {
      signal?.throwIfAborted();
    }
    this.addresses.forget(this.at(path));
    throw new StacShipError("no_connection", "The file didn't arrive.", "Check the connection and try again.");
  }
  list(filter = {}) {
    const { signal, ...rest } = filter;
    return this.http.send(this.at() + query(rest), { signal });
  }
  async delete(path) {
    const deleted = await this.http.send(this.at(path), { method: "DELETE" });
    this.addresses.forget(this.at(path));
    return deleted;
  }
}
async function put(upload, file, signal, onProgress) {
  const headers = Object.entries(upload.headers).filter(([name]) => !["host", "content-length"].includes(name.toLowerCase()));
  if (!onProgress || typeof XMLHttpRequest === "undefined") {
    const answer = await fetch(upload.url, { method: upload.method, headers, body: file, signal: signal ?? null });
    return answer.status;
  }
  return new Promise((done, fail) => {
    const request = new XMLHttpRequest;
    const stop = () => request.abort();
    request.upload.onprogress = ({ loaded, total }) => onProgress(total ? Math.min(loaded / total, 0.99) : 0);
    request.onload = () => done(request.status);
    request.onerror = request.onabort = fail;
    request.onloadend = () => signal?.removeEventListener("abort", stop);
    request.open(upload.method, upload.url);
    for (const [name, value] of headers)
      request.setRequestHeader(name, value);
    signal?.addEventListener("abort", stop, { once: true });
    request.send(file);
  });
}

class Queue {
  http;
  live;
  constructor(http, live) {
    this.http = http;
    this.live = live;
  }
  add(name, input = {}, { idempotencyKey = randomId(), signal, ...when } = {}) {
    return this.http.send("/jobs", { method: "POST", body: { name, input, ...when }, idempotencyKey, signal });
  }
  get(job, options = {}) {
    return this.http.send(`/jobs/${encodeURIComponent(job)}`, options);
  }
  async wait(job, options = {}) {
    const isOver = ({ status }) => ["succeeded", "dead", "cancelled"].includes(status);
    await this.live.until((show, fail) => this.live.job(job, show, fail), isOver, options.signal);
    return this.get(job, options);
  }
  list(filter = {}) {
    const { signal, ...rest } = filter;
    return this.http.send(`/jobs${query(rest)}`, { signal });
  }
  cancel(job) {
    return this.http.send(`/jobs/${encodeURIComponent(job)}/cancel`, { method: "POST" });
  }
  retry(job) {
    return this.http.send(`/jobs/${encodeURIComponent(job)}/retry`, { method: "POST" });
  }
  async work(workers, { atOnce = 1, signal } = {}) {
    const active = new Set;
    while (!signal?.aborted) {
      const body = { names: Object.keys(workers), limit: Math.min(atOnce - active.size, 20) };
      let jobs = [];
      try {
        ({ jobs } = await this.http.send("/jobs/claim", { method: "POST", body }));
      } catch (error) {
        if (!(error instanceof StacShipError) || error.status >= 400 && error.status < 500 && error.status !== 429) {
          await Promise.all(active);
          throw error;
        }
      }
      for (const job of jobs) {
        const done = this.do(job, workers[job.name]).finally(() => active.delete(done));
        active.add(done);
      }
      if (active.size >= atOnce)
        await Promise.race(active);
      else if (jobs.length === 0)
        await pause(5000, signal).catch(() => {});
    }
    await Promise.all(active);
  }
  async do(job, work) {
    const path = `/jobs/${job.id}`;
    const stop = new AbortController;
    const report = async (body) => {
      try {
        await this.http.send(`${path}/complete`, { method: "POST", body: { attempt: job.attempt, ...body }, repeat: true });
      } catch (error) {
        if (error instanceof StacShipError && error.code === "job_conflict")
          return;
        console.error(`StacShip didn't learn how job ${job.id} ended. It will be tried again.`, error);
      }
    };
    const beat = Math.max((Date.parse(job.lease_until) - Date.now()) / 3, 1000);
    const timer = setInterval(() => {
      const body = { attempt: job.attempt };
      this.http.send(`${path}/heartbeat`, { method: "POST", body, repeat: true }).catch((error) => {
        if (error instanceof StacShipError && error.code === "job_conflict")
          stop.abort(error);
      });
    }, beat);
    try {
      const result = await work({ ...job, signal: stop.signal });
      if (!stop.signal.aborted)
        await report({ result: result ?? null });
    } catch (error) {
      if (!stop.signal.aborted)
        await report({ error: error instanceof Error ? error.message : String(error) });
    } finally {
      clearInterval(timer);
    }
  }
}
var OLDEST = 300;
async function readJob(request, secret) {
  const [id, time, signatures] = ["webhook-id", "webhook-timestamp", "webhook-signature"].map((name) => request.headers.get(name) ?? "");
  const body = await request.text();
  const bytes = (text) => Uint8Array.from(atob(text), (char) => char.charCodeAt(0));
  const key = await crypto.subtle.importKey("raw", bytes(secret.replace(/^whsec_/, "")), { name: "HMAC", hash: "SHA-256" }, false, ["verify"]);
  const content = new TextEncoder().encode(`${id}.${time}.${body}`);
  let isRight = false;
  for (const signature of signatures.split(" ").filter((part) => part.startsWith("v1,"))) {
    const given = await Promise.resolve().then(() => bytes(signature.slice(3))).catch(() => new Uint8Array);
    isRight ||= await crypto.subtle.verify("HMAC", key, given, content);
  }
  if (!isRight || !(Math.abs(Date.now() / 1000 - Number(time)) < OLDEST)) {
    throw new StacShipError("signature_invalid", "This call isn't from StacShip, or it's too old.", "Answer with 401. If StacShip did send it, check STACSHIP_JOB_SECRET.", 401);
  }
  return JSON.parse(body);
}

var PARAMETERS = ["select", "order", "limit", "offset", "count"];
var quoted = (text) => `"${text.replace(/["\\]/g, "\\$&")}"`;
var nameOf = (column) => /^\w+$/.test(column) && !PARAMETERS.includes(column) ? column : quoted(column);

class Query {
  http;
  table;
  sorts = [];
  most = 100;
  filters = [];
  columns;
  skipped;
  counts;
  hasLimit = false;
  options = {};
  constructor(http, table) {
    this.http = http;
    this.table = table;
  }
  with(changes) {
    return Object.assign(Object.create(Object.getPrototypeOf(this)), this, changes);
  }
  where(column, operator, value, not = false) {
    return this.with({ filters: [...this.filters, [nameOf(column), `${not ? "not." : ""}${operator}.${value}`]] });
  }
  select(...columns) {
    return this.with({ columns: columns.map(nameOf).join(",") });
  }
  eq(column, value) {
    return value === null ? this.where(column, "is", "null") : this.where(column, "eq", String(value));
  }
  neq(column, value) {
    return value === null ? this.where(column, "is", "null", true) : this.where(column, "neq", String(value));
  }
  gt(column, value) {
    return this.where(column, "gt", String(value));
  }
  gte(column, value) {
    return this.where(column, "gte", String(value));
  }
  lt(column, value) {
    return this.where(column, "lt", String(value));
  }
  lte(column, value) {
    return this.where(column, "lte", String(value));
  }
  like(column, pattern) {
    return this.where(column, "like", pattern);
  }
  ilike(column, pattern) {
    return this.where(column, "ilike", pattern);
  }
  in(column, values) {
    return this.where(column, "in", `(${values.map((value) => quoted(String(value))).join(",")})`);
  }
  notIn(column, values) {
    return this.where(column, "in", `(${values.map((value) => quoted(String(value))).join(",")})`, true);
  }
  order(column, direction = "asc", nulls) {
    const down = direction === "desc";
    const nullsFirst = nulls ? nulls === "first" : down;
    return this.with({ sorts: [...this.sorts, { column, down, nullsFirst }] });
  }
  limit(rows) {
    return this.with({ most: rows, hasLimit: true });
  }
  offset(rows) {
    return this.with({ skipped: rows });
  }
  count() {
    return this.with({ counts: true });
  }
  signal(signal) {
    return this.with({ options: { signal } });
  }
  address() {
    const order = this.sorts.map(({ column, down, nullsFirst }) => `${nameOf(column)}.${down ? "desc" : "asc"}${nullsFirst === down ? "" : nullsFirst ? ".nullsfirst" : ".nullslast"}`);
    const parameters = new URLSearchParams([...this.filters]);
    if (this.columns !== undefined)
      parameters.set("select", this.columns);
    if (order.length > 0)
      parameters.set("order", order.join(","));
    if (this.hasLimit)
      parameters.set("limit", String(this.most));
    if (this.skipped !== undefined)
      parameters.set("offset", String(this.skipped));
    if (this.counts)
      parameters.set("count", "true");
    const text = parameters.toString();
    return encodeURIComponent(this.table) + (text && `?${text}`);
  }
  then(done, failed) {
    const page = this.http.send(`/data/${this.address()}`, this.options).then(({ data, ...more }) => ({ rows: data, ...more }));
    return page.then(done, failed);
  }
  async first() {
    return (await this.limit(1)).rows[0] ?? null;
  }
  async insert(rows, returning) {
    const answer = await this.change("POST", rows, returning);
    if (!returning)
      return answer.affected;
    return Array.isArray(rows) ? answer.data : answer.data?.[0];
  }
  async update(change, returning) {
    const answer = await this.change("PATCH", change, returning);
    return returning ? answer.data : answer.affected;
  }
  async delete(returning) {
    const answer = await this.change("DELETE", undefined, returning);
    return returning ? answer.data : answer.affected;
  }
  change(method, body, returning) {
    const columns = returning && (returning === "*" ? "*" : returning.map(nameOf).join(","));
    return this.http.send(`/data/${this.with({ columns }).address()}`, { method, body, ...this.options });
  }
}
function compare(a, b, sorts) {
  for (const { column, down, nullsFirst } of sorts) {
    const [x, y] = [a[column] ?? null, b[column] ?? null];
    if (x === y)
      continue;
    if (x === null || y === null)
      return x === null === nullsFirst ? -1 : 1;
    if (x < y || x > y)
      return x < y === down ? 1 : -1;
  }
  return 0;
}

var ROOM = { queries: 10, runs: 50, jobs: 50 };
var SILENCE = 40000;
var LONGEST_PAUSE2 = 15000;

class Live {
  http;
  connections = new Set;
  constructor(http) {
    this.http = http;
    let person = http.session()?.user.id;
    http.onChange((user) => {
      if (user?.id === person)
        return;
      const was = person;
      person = user?.id;
      for (const connection of this.connections)
        connection.changePerson(was !== undefined);
    });
  }
  rows(query2, show, failed) {
    return this.list("rows", query2.address(), query2.most, (a, b) => compare(a, b, query2.sorts), show, failed);
  }
  files(bucket, show, options = {}) {
    const { failed, ...filter } = options;
    const sorts = [{ column: "path", down: false, nullsFirst: false }];
    return this.list("files", bucket + query(filter), filter.limit ?? 100, (a, b) => compare(a, b, sorts), show, failed);
  }
  run(id, show, failed) {
    return this.one("runs", id, show, failed);
  }
  job(id, show, failed) {
    return this.one("jobs", id, show, failed);
  }
  until(watch, right, signal) {
    return new Promise((done, fail) => {
      signal?.throwIfAborted();
      const end = (finish) => {
        signal?.removeEventListener("abort", abort);
        stop();
        finish();
      };
      const abort = () => end(() => fail(signal.reason));
      const stop = watch((value) => right(value) && end(done), (error) => end(() => fail(error)));
      signal?.addEventListener("abort", abort, { once: true });
    });
  }
  one(kind, what, show, fail = report) {
    let now;
    return this.add({ kind, what, fail, hear: ({ data }) => now = data, show: () => now && show(now), forget: () => {} });
  }
  list(kind, what, most, sort, show, fail = report) {
    let [key, rows] = [[], new Map];
    let end;
    let countAtFirst = 0;
    let canSort = true;
    let isOld = false;
    const keyOf = (row) => JSON.stringify(key.map((column) => row[column]));
    const order = (a, b) => sort(a, b) || compare(a, b, key.map((column) => ({ column, down: false, nullsFirst: false })));
    const watch = {
      kind,
      what,
      fail,
      hear({ name, data }) {
        if (name === "rows") {
          const first = data;
          key = first.key;
          const all = first.rows;
          rows = new Map(all.map((row) => [keyOf(row), row]));
          countAtFirst = all.length;
          end = first.has_more ? all.at(-1) : undefined;
          canSort = all.every((row, place) => place === 0 || order(all[place - 1], row) < 0);
          isOld = false;
        } else if (name === "row") {
          const row = data.row;
          const known = rows.get(keyOf(row));
          if (!canSort && (!known || sort(known, row) !== 0))
            isOld = true;
          rows.set(keyOf(row), row);
        } else if (name === "gone") {
          rows.delete(keyOf(data.key));
          if (!canSort && end)
            isOld = true;
        }
      },
      show: () => {
        let sorted = [...rows.values()];
        if (canSort) {
          sorted.sort(order);
          if (end) {
            const last = end;
            sorted = sorted.filter((row) => order(row, last) <= 0);
            isOld = sorted.length < countAtFirst;
          }
        }
        if (isOld)
          this.find(watch)?.restart();
        if (canSort || !isOld)
          show(sorted.slice(0, most));
      },
      forget: () => {
        [rows, end] = [new Map, undefined];
        show([]);
      }
    };
    return this.add(watch);
  }
  find(watch) {
    return [...this.connections].find((connection) => connection.has(watch));
  }
  add(watch) {
    let connection = [...this.connections].find((connection2) => connection2.hasRoom(watch.kind));
    if (!connection) {
      connection = new Connection(this.http, () => this.connections.delete(connection));
      this.connections.add(connection);
    }
    connection.add(watch);
    return () => connection.remove(watch);
  }
}
function report(error) {
  console.error("StacShip can't show live updates:", error);
}
function safely(work) {
  try {
    work();
  } catch (error) {
    console.error(error);
  }
}

class Connection {
  http;
  empty;
  watches = new Map;
  number = 0;
  now;
  isPlanned = false;
  constructor(http, empty) {
    this.http = http;
    this.empty = empty;
  }
  has(watch) {
    return [...this.watches.values()].includes(watch);
  }
  hasRoom(kind) {
    const count = (...kinds) => [...this.watches.values()].filter((watch) => kinds.includes(watch.kind)).length;
    return kind === "rows" || kind === "files" ? count("rows", "files") < ROOM.queries : count(kind) < ROOM[kind];
  }
  add(watch) {
    this.watches.set(`q${this.number++}`, watch);
    this.restart();
  }
  remove(watch) {
    for (const [name, known] of this.watches)
      if (known === watch)
        this.watches.delete(name);
    if (this.watches.size > 0)
      return;
    this.now?.abort();
    this.now = undefined;
    this.empty();
  }
  changePerson(wasSomeone) {
    if (wasSomeone)
      for (const watch of [...this.watches.values()])
        safely(() => watch.forget());
    this.restart();
  }
  restart() {
    if (this.isPlanned)
      return;
    this.isPlanned = true;
    queueMicrotask(() => {
      this.isPlanned = false;
      this.now?.abort();
      if (this.watches.size === 0)
        return;
      this.now = new AbortController;
      this.stay(this.now.signal).catch((error) => console.error(error));
    });
  }
  async stay(signal) {
    for (let failures = 0;!signal.aborted; ) {
      const [person, started] = [this.http.session()?.user.id, Date.now()];
      let seconds = 0;
      try {
        await this.listen(new Map(this.watches), signal);
      } catch (error) {
        if (signal.aborted || this.http.session()?.user.id !== person)
          return;
        const refusal = error instanceof StacShipError && error.status >= 400 && error.status < 500 && error.status !== 429;
        if (refusal) {
          await this.dropWrong(error, signal);
          if (this.watches.size === 0)
            return this.empty();
        }
        seconds = error instanceof StacShipError && error.retryAfter || 0;
      }
      failures = Date.now() - started > 5000 ? 0 : failures + 1;
      const ms = Math.min(500 * 2 ** failures, LONGEST_PAUSE2) * (0.5 + Math.random());
      await this.rest(Math.max(seconds * 1000, ms), signal);
    }
  }
  async rest(ms, signal) {
    const online = new AbortController;
    const wake = () => online.abort();
    signal.addEventListener("abort", wake, { once: true });
    if (inBrowser)
      addEventListener("online", wake, { once: true });
    await pause(ms, online.signal).catch(() => {});
    signal.removeEventListener("abort", wake);
    if (inBrowser)
      removeEventListener("online", wake);
  }
  async dropWrong(error, signal) {
    const drop = (name, watch, reason) => {
      if (this.watches.delete(name))
        safely(() => watch.fail(reason));
    };
    const all = [...this.watches];
    if (all.length === 1)
      return drop(...all[0], error);
    for (const [name, watch] of all) {
      try {
        const alone = new AbortController;
        const answer = await this.open(new Map([[name, watch]]), alone.signal);
        alone.abort();
        await answer.body?.cancel().catch(() => {});
      } catch (reason) {
        if (signal.aborted)
          return;
        if (reason instanceof StacShipError && reason.status >= 400 && reason.status < 500 && reason.status !== 429)
          drop(name, watch, reason);
      }
    }
  }
  open(watches, signal) {
    const body = {};
    for (const [name, { kind, what }] of watches) {
      if (kind === "rows" || kind === "files")
        (body[kind] ??= {})[name] = what;
      else if (!(body[kind] ??= []).includes(what))
        body[kind].push(what);
    }
    return this.http.open("/live", { method: "POST", body, signal });
  }
  async listen(watches, signal) {
    const dead = new AbortController;
    const stop = () => dead.abort(signal.reason);
    signal.addEventListener("abort", stop, { once: true });
    let timer;
    try {
      const answer = await this.open(watches, dead.signal);
      const reader = answer.body.getReader();
      const decoder = new TextDecoder;
      for (let text = "";; ) {
        clearTimeout(timer);
        timer = setTimeout(() => dead.abort(), SILENCE);
        const { done, value } = await reader.read();
        if (done || signal.aborted)
          return;
        const parts = (text + decoder.decode(value, { stream: true })).split(`

`);
        text = parts.pop();
        this.tell(watches, parts.flatMap(parse));
      }
    } finally {
      clearTimeout(timer);
      dead.abort();
      signal.removeEventListener("abort", stop);
    }
  }
  tell(watches, events) {
    const heard = new Set;
    for (const event of events) {
      for (const [name, watch] of watches) {
        const isFor = event.name === "run" || event.name === "job" ? watch.kind === `${event.name}s` && watch.what === event.data.id : name === event.data.query;
        if (!isFor || this.watches.get(name) !== watch)
          continue;
        watch.hear(event);
        heard.add(watch);
      }
    }
    for (const watch of heard)
      if (this.has(watch))
        safely(() => watch.show());
  }
}
function parse(text) {
  const found = /^event: (\w+)\ndata: (.*)$/m.exec(text);
  return found ? [{ name: found[1], data: JSON.parse(found[2]) }] : [];
}

function createClient(options) {
  const http = new Http(options);
  const live = new Live(http);
  const addresses = new Addresses(http);
  return {
    auth: new Auth(http),
    users: new People(http),
    agents: new Agents(http, live),
    jobs: new Queue(http, live),
    live,
    from: (table) => new Query(http, table),
    files: (bucket) => new Bucket(http, addresses, bucket)
  };
}
export {
  readJob,
  createClient,
  StacShipError
};
