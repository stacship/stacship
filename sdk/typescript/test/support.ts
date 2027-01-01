import { type Client, createClient, StacShipError } from "../dist/client.js";
import cases from "../../cases.json";

export { cases };
export const URL_OF_NOBODY = "http://stacship.test";

/** What a request was, for a stand-in of the server. */
export type Sent = { method: string; path: string; headers: Record<string, string>; body: any };

/** A client whose requests go to `answer`. */
export function standIn(answer: (sent: Sent, number: number, signal: AbortSignal) => Response | Promise<Response>, options = {}) {
  const sent: Sent[] = [];
  const app = createClient({
    url: URL_OF_NOBODY,
    key: "stacship_public_of_nobody",
    fetch: async (url, init) => {
      const request = {
        method: init.method!,
        path: url.slice(`${URL_OF_NOBODY}/api/v1`.length),
        headers: init.headers as Record<string, string>,
        body: init.body ? JSON.parse(init.body as string) : undefined,
      };
      sent.push(request);
      return answer(request, sent.length, init.signal!);
    },
    ...options,
  });

  return { app, sent };
}

export const user = (id: string) => ({ id, email: `${id}@example.test`, role: "user", blocked: false, has_password: true, providers: [], created_at: "2027-01-01T00:00:00Z" });
export const session = (id: string, number = 1) => ({ access_token: `access-${id}-${number}`, refresh_token: `refresh-${id}-${number}`, expires_in: 900, user: user(id) });

/** Applies the steps of a case, such as `["eq", "id", 5]`, to a query. */
export function build(app: Client<any>, table: string, steps: (string | unknown)[][]): any {
  return steps.reduce((query: any, [step, ...values]) => query[step as string](...values), app.from(table));
}

export async function failure(work: PromiseLike<unknown>): Promise<StacShipError> {
  try {
    await work;
  } catch (error) {
    if (error instanceof StacShipError) return error;
    throw error;
  }
  throw new Error("It should have failed");
}

/** Wait until `done` says something true. */
export async function until<T>(done: () => T | Promise<T>, what = String(done), seconds = 10): Promise<NonNullable<T>> {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await Bun.sleep(20)) {
    const found = await done();
    if (found) return found;
  }
  throw new Error(`Nothing after ${seconds} seconds: ${what}`);
}

/** Takes away what `browser` made. */
export const page = { undo() {} };

/** What a page has. Each `inBrowser` is another one that opens. */
export function browser() {
  const kept = { localStorage: new Map<string, string>(), sessionStorage: new Map<string, string>() };
  const listeners = new Set<(event: any) => void>();
  const store = (values: Map<string, string>) => ({
    getItem: (name: string) => values.get(name) ?? null,
    removeItem: (name: string) => void values.delete(name),
    setItem: (name: string, value: string) => void values.set(name, value),
  });
  let last: Promise<unknown> = Promise.resolve();
  const locks = { request: (_: string, work: () => Promise<unknown>) => (last = last.then(work, work)) };
  const values: Record<string, unknown> = {
    document: {},
    localStorage: store(kept.localStorage),
    sessionStorage: store(kept.sessionStorage),
    addEventListener: (_: string, listener: any) => listeners.add(listener),
    removeEventListener: (_: string, listener: any) => listeners.delete(listener),
    location: { href: "http://localhost:3000/", assign: (url: string) => (values["left"] = url) },
    history: { replaceState: (_: unknown, __: string, url: URL) => ((values["location"] as any).href = String(url)) },
  };
  const before = Object.keys(values).map((name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)] as const);
  for (const [name, value] of Object.entries(values)) Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  const hadLocks = Object.getOwnPropertyDescriptor(navigator, "locks");
  Object.defineProperty(navigator, "locks", { value: locks, configurable: true });
  page.undo = () => {
    for (const [name, value] of before) value ? Object.defineProperty(globalThis, name, value) : delete (globalThis as any)[name];
    hadLocks ? Object.defineProperty(navigator, "locks", hadLocks) : delete (navigator as any).locks;
  };

  return { kept, page: values, tell: () => listeners.forEach((listener) => listener({ key: null })) };
}
/** The SDK looks at the start whether it's in a browser. */
export const inBrowser = (): Promise<typeof import("../dist/client.js")> => import(`../dist/client.js?${Math.random()}`);
