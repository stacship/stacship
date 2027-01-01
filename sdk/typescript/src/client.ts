import { Agents } from "./runs.js";
import { Auth, People } from "./auth.js";
import { Addresses, Bucket } from "./files.js";
import { type ClientOptions, Http } from "./http.js";
import { Queue } from "./jobs.js";
import { Live } from "./live.js";
import { Query, type TableTypes } from "./rows.js";

export { StacShipError } from "./http.js";
export { readJob } from "./jobs.js";

/** For an app without `tables.ts`. */
export type AnyTables = Record<string, { Row: Record<string, any>; Insert: Record<string, any>; Update: Record<string, any> }>;

/** A project, seen from an app or a server. */
export interface Client<Tables> {
  readonly auth: Auth;
  /** The people who have an account in the app. Only for secret keys. */
  readonly users: People;
  readonly agents: Agents;
  readonly jobs: Queue;
  readonly live: Live;
  /** The rows of a table or view. */
  from<Name extends keyof Tables & string>(table: Name): Query<Tables[Name] & TableTypes>;
  /** The files of a bucket. */
  files(bucket: string): Bucket;
}

/**
 * Connect to a project. In an app, make one for the whole app. On a server that acts for users, make one for each
 * request, with `token`.
 */
export function createClient<Tables extends Record<keyof Tables, TableTypes> = AnyTables>(options: ClientOptions): Client<Tables> {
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
    files: (bucket) => new Bucket(http, addresses, bucket),
  };
}
