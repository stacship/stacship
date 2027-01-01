// Written by `stacship sdk`. Don't edit this file, because the next `stacship sdk` replaces it. StacShip's SDK has the MIT license.
/* eslint-disable */

/** What programs decide on. New codes can be added, so handle ones you don't know by their status. */
type ErrorCode = "invalid_request" | "invalid_body" | "invalid_query" | "invalid_value" | "column_not_found" | "filter_required" | "answer_too_large" | "query_timeout" | "refused_by_database" | "read_only" | "invalid_files" | "sql_failed" | "login_expired" | "sign_in_failed" | "code_invalid" | "file_too_large" | "file_type_refused" | "key_missing" | "key_invalid" | "token_invalid" | "signature_invalid" | "scope_missing" | "permission_denied" | "recent_sign_in_required" | "email_not_confirmed" | "project_suspended" | "project_deleted" | "not_found" | "table_not_found" | "bucket_not_found" | "method_not_allowed" | "already_exists" | "reference_conflict" | "write_conflict" | "migration_changed" | "migration_missing" | "project_not_ready" | "agents_not_ready" | "run_conflict" | "job_conflict" | "storage_full" | "database_full" | "limit_reached" | "upload_incomplete" | "restore_running" | "body_too_large" | "rate_limited" | "server_error" | "project_busy" | "table_locked" | "provider_unreachable" | "storage_unreachable";
type ApiError = {
    code: ErrorCode;
    /** What went wrong. The text can change. */
    message: string;
    /** What to do about it. The text can change. */
    fix: string;
};
type Session = {
    /** Send it as `Authorization: Bearer`, next to the key in `apikey`. */
    access_token: string;
    /** Seconds until the access token expires. */
    expires_in: number;
    /** Gets new tokens from `/auth/refresh`. Keep it where only the app can read it. */
    refresh_token: string;
    user: User;
};
type CodeSent = {
    /** The address as it's saved, in small letters. */
    email: string;
    /** Seconds until the code expires. */
    expires_in: number;
};
type SessionsEnded = {
    sessions_ended: number;
};
type DeletedUser = {
    /** The ID the user had. */
    deleted: string;
};
type WebSignIn = {
    /** Send the browser here. */
    url: string;
    /** Seconds until the person has to be back. */
    expires_in: number;
};
type Users = {
    users: User[];
    /** How many there are on all pages. */
    total: number;
};
type Rows = {
    data: Row[];
    /** Whether there are rows after these. */
    has_more: boolean;
    /** All rows that match. Only with `count=true`. */
    total?: number;
};
type Changes = {
    /** How many rows were written. */
    affected: number;
    /** The rows as they are now, or as they were before they were deleted. Only with `select`. */
    data?: Row[];
};
type Upload = {
    /** Report the upload with this. */
    id: string;
    method: "PUT";
    /** Takes this one file. Whoever has it can upload, so don't log it. */
    url: string;
    /** Send all of these. */
    headers: Record<string, string>;
    /** The upload has to begin before this. */
    expires_at: string;
};
type Files = {
    files: StoredFile[];
    /** Send this as `after` to get the files after these. Null at the end. */
    next: string | null;
};
type DeletedFile = {
    /** The ID the file had. */
    deleted: string;
};
type NewRun = {
    /** What the agent takes, 1 MB at most. `GET /agents` has its JSON Schema. Without it, `{}`. */
    input?: unknown;
    /** `public` gives the run the permissions of a public key, so policies apply. Without it, a run has the permissions of the key that starts it. It can't be sent with a user's token, because the run then has that user's permissions. */
    as?: "public" | "service" | null;
};
type Runs = {
    runs: Run[];
    has_more: boolean;
};
/** With a public key or a user's token, only the required properties. */
type RunDetails = {
    id: string;
    agent: string;
    /** The version of the agents. A run stays on the one it started with. */
    version?: number;
    status: RunStatus;
    /** Whose permissions the run has in the database and for files. An agent with `skip_policies` can always do everything. */
    as?: "public" | "user" | "service";
    /** The user who started it. */
    user_id?: string | null;
    /** The key that started it, or `job` and the ID of the job that did. */
    key_name?: string;
    created_at: string;
    finished_at: string | null;
    /** What it started with. */
    input?: unknown;
    /** What the agent returned. Null until it completes. */
    output: unknown;
    /** Why it failed or who cancelled it. */
    error?: string | null;
    steps?: RunStep[];
    /** What the agent asked a person, in order. */
    approvals?: Approval[];
    /** The run's page in the dashboard, where the team watches it and decides what it asks. */
    url?: string;
};
type RunEvents = {
    events: RunEvent[];
    has_more: boolean;
};
type ApprovalDecision = {
    approved: boolean;
    /** Why it was rejected. The agent gets it. */
    reason?: string | null;
};
type NewJob = {
    /** An agent, or one of `[jobs]`. */
    name: string;
    /** Any JSON up to 256 KB. `{}` without it. An agent's input has to match its schema. */
    input?: unknown;
    /** When to start it, up to a year from now. Now without it. */
    run_at?: string | null;
    /** Higher ones go first, among the jobs of this project. */
    priority?: number;
};
type Jobs = {
    jobs: Job[];
    has_more: boolean;
};
type JobDetails = {
    id: string;
    /** An agent, or one of `[jobs]`. */
    name: string;
    status: JobStatus;
    priority: number;
    /** How often it was started. */
    attempts: number;
    /** After that many failed attempts, it's `dead`. */
    max_attempts: number;
    /** When it may start. After a failed attempt, when it's tried again. */
    run_at: string;
    /** Until when whoever does it has to report. */
    lease_until: string | null;
    /** Why the last attempt failed. */
    error: string | null;
    /** The run that an agent's job started. */
    run: string | null;
    /** The user whose permissions an agent gets. Null for a server, or for anyone with the public key. */
    user_id: string | null;
    started_by: {
        /** `change` is one of `[changes]`, and `sql` the function `stacship.start()` in the project's own SQL. */
        kind: "key" | "run" | "schedule" | "webhook" | "change" | "sql";
        /** The name of the key, schedule, webhook or change, or the ID of the run that called `run.start()`. */
        name: string;
    };
    created_at: string;
    finished_at: string | null;
    /** What it was queued with. */
    input: unknown;
    /** What the server or worker answered: JSON, or a text. Null if there is none, or if it was larger than 256 KB. */
    result: unknown;
    tries: JobAttempt[];
};
type ClaimJobs = {
    /** Only these jobs. All that wait for a worker without it. */
    names?: string[] | null;
    /** As many as this worker can start right away, because the time of each one starts now. */
    limit?: number;
};
type ClaimedJobs = {
    jobs: JobToDo[];
};
type JobReport = {
    /** The number that came with the job. */
    attempt: number;
    /** Any JSON up to 256 KB. Not together with `error`. */
    result?: unknown;
    /** Why it failed. */
    error?: string | null;
};
type JobLease = {
    lease_until: string;
};
type ReportedJob = {
    id: string;
    status: JobStatus;
    /** When it's tried again, if its status is `queued`. */
    run_at: string;
};
/** What to watch: at most 10 queries of `rows` and `files` together, 50 runs and 50 jobs. */
type LiveQueries = {
    /** Queries by a name of your choice. Each is a table with what `GET /data/{table}` takes, such as `orders?status=eq.open&order=created_at`, except `offset` and `count`. `limit` (100 without it, 1000 at most) is only for the first list. `select` has to include the primary key. */
    rows?: Record<string, string>;
    /** Files by a name of your choice, such as `photos?prefix=trips/`: a bucket, with `prefix` and `limit` if needed. */
    files?: Record<string, string>;
    /** IDs of runs. A user can only watch their own. */
    runs?: string[];
    /** IDs of jobs. Only for secret keys, without a user's token. */
    jobs?: string[];
};
/** The event `rows`: everything that matches now. It replaces what the query had before. */
type LiveRows = {
    /** The name that the query has in the request. */
    query: string;
    /** The columns of the primary key, which tell rows apart. For files `id`. */
    key: string[];
    rows: Record<string, unknown>[];
    /** Whether more rows match than `limit` allows. Changes to those arrive as well. */
    has_more: boolean;
};
/** The event `row`: a row that's new, or that has changed. For files it has `id`, `path`, `owner`, `size`, `type`, `created_at` and `updated_at`. */
type LiveRow = {
    /** The name that the query has in the request. */
    query: string;
    row: Record<string, unknown>;
};
/** The event `gone`: a row that was deleted, that doesn't match any more, or that this caller can't see any more. Only for rows that this connection has sent before. */
type LiveGone = {
    /** The name that the query has in the request. */
    query: string;
    /** The columns of the primary key with their values. For files `id`. */
    key: Record<string, unknown>;
};
/** The event `run`. `GET /runs/{run}` has the result. */
type LiveRun = {
    id: string;
    agent: string;
    status: RunStatus;
    created_at: string;
    finished_at: string | null;
};
/** The event `job`. `GET /jobs/{job}` has the result. */
type LiveJob = {
    id: string;
    name: string;
    status: JobStatus;
    attempts: number;
    error: string | null;
    /** The run that an agent's job started. */
    run: string | null;
    finished_at: string | null;
};
/** Who else can say who someone is. */
type Provider = "google" | "apple";
type User = {
    id: string;
    email: string;
    role: string;
    blocked: boolean;
    /** Whether they can sign in with a password. */
    has_password: boolean;
    /** What else they sign in with. */
    providers: Provider[];
    created_at: string;
};
/** Column names and values. */
type Row = Record<string, unknown>;
type StoredFile = {
    /** Stays the same when the file is replaced. Your tables can point to it with `REFERENCES storage.files(id)`. */
    id: string;
    bucket: string;
    path: string;
    /** The user who uploaded it. Null for a key. */
    owner: string | null;
    size: number;
    type: string;
    created_at: string;
    updated_at: string;
    /** Reads the file without a key. Null when its content is missing. */
    url: string | null;
    /** Null when the address lasts, as in public buckets. */
    url_expires_at: string | null;
};
/** With a user's token, only the required properties. */
type Run = {
    id: string;
    agent: string;
    /** The version of the agents. A run stays on the one it started with. */
    version?: number;
    status: RunStatus;
    /** Whose permissions the run has in the database and for files. An agent with `skip_policies` can always do everything. */
    as?: "public" | "user" | "service";
    /** The user who started it. */
    user_id?: string | null;
    /** The key that started it, or `job` and the ID of the job that did. */
    key_name?: string;
    created_at: string;
    finished_at: string | null;
};
/** A run is `waiting` while it sleeps, waits for its turn or for approval, or tries a step again later. */
type RunStatus = "pending" | "running" | "waiting" | "completed" | "failed" | "cancelled";
type RunStep = {
    name: string;
    kind: "step" | "sleep" | "approval";
    status: "pending" | "completed" | "failed";
    tries: number;
    /** Of the last try. */
    error: string | null;
    /** When a sleep ends, or a step is tried again. */
    wake_at: string | null;
    started_at: string;
    finished_at: string | null;
};
type Approval = {
    name: string;
    /** What the agent wants to do. */
    details: unknown;
    /** Null until someone decides. */
    approved: boolean | null;
    reason: string | null;
    /** The name of the key or person that sent the decision. */
    decided_by: string | null;
};
type RunEvent = {
    /** Null for `status`, and for an `ended` that wasn't saved. */
    id: number | null;
    /** `status` only comes while watching: at the start and when the run's status changes. A `step_started` with a higher `try` means that the step was interrupted: `text` since its last `model_answered` no longer counts, because the model writes it again. */
    kind: "step_started" | "step_finished" | "step_failed" | "text" | "model_answered" | "log" | "sleeping" | "approval_asked" | "approval_decided" | "ended" | "status";
    /** `step_started`: `name`, `try`. `step_finished`: `name`. `step_failed`: `name`, `error`. `text`: `text`, the next part of what a model writes. `model_answered`: `model`, `input_tokens`, `output_tokens`, `cost` in US dollars or null. `log`: `message`. `sleeping`: `until`. `approval_asked`: `name`, `details`. `approval_decided`: `name`, `approved`, `reason`, `by`. `ended`: `status`, `reason`. `status`: `status`. */
    data: Record<string, unknown>;
    at: string;
};
type Job = {
    id: string;
    /** An agent, or one of `[jobs]`. */
    name: string;
    status: JobStatus;
    priority: number;
    /** How often it was started. */
    attempts: number;
    /** After that many failed attempts, it's `dead`. */
    max_attempts: number;
    /** When it may start. After a failed attempt, when it's tried again. */
    run_at: string;
    /** Until when whoever does it has to report. */
    lease_until: string | null;
    /** Why the last attempt failed. */
    error: string | null;
    /** The run that an agent's job started. */
    run: string | null;
    /** The user whose permissions an agent gets. Null for a server, or for anyone with the public key. */
    user_id: string | null;
    started_by: {
        /** `change` is one of `[changes]`, and `sql` the function `stacship.start()` in the project's own SQL. */
        kind: "key" | "run" | "schedule" | "webhook" | "change" | "sql";
        /** The name of the key, schedule, webhook or change, or the ID of the run that called `run.start()`. */
        name: string;
    };
    created_at: string;
    finished_at: string | null;
};
/** A failed attempt puts a job back to `queued`, and the last one makes it `dead`. */
type JobStatus = "queued" | "running" | "succeeded" | "dead" | "cancelled";
type JobAttempt = {
    attempt: number;
    started_at: string;
    finished_at: string | null;
    /** Null while it runs. `lease_expired` means that nobody reported in time. */
    outcome: "succeeded" | "failed" | "timed_out" | "lease_expired" | null;
    error: string | null;
};
/** What a worker gets, and also the body that StacShip sends to your server. There, the header `webhook-id` has the job's ID, and `webhook-signature` proves that it's from StacShip, in the format of Standard Webhooks. */
type JobToDo = {
    /** The same for every attempt. */
    id: string;
    name: string;
    /** Send it back with each report. */
    attempt: number;
    /** Report or send a heartbeat before this. */
    lease_until: string;
    /** What it was queued with. */
    input: unknown;
};
/** What requests take, by the name of the operation. */
type Bodies = {
    signUp: {
        email: string;
    };
    verifySignUp: {
        email: string;
        /** The six digits in the email. They work once, for 10 minutes and 5 tries. */
        code: string;
        password: string;
    };
    signIn: {
        email: string;
        password: string;
    };
    signInWithToken: {
        provider: Provider;
        /** The ID token that Google or Apple gave the app. It's a JWT, not the access token. */
        id_token: string;
        /** What the app gave Google or Apple for this sign-in, before hashing it. Apple's token must have it if the app sent one there. */
        nonce?: string;
    };
    signInWithCode: {
        /** What the browser brought to the `redirect_url`. It works once, for 2 minutes. */
        code: string;
        /** The secret whose hash started the sign-in. */
        code_verifier: string;
    };
    startWebSignIn: {
        provider: Provider;
        /** One of `redirect_urls` in `[auth]`, exactly as it is there. */
        redirect_url: string;
        code_challenge: string;
    };
    refreshSession: {
        /** From signing in, or from the last refresh. */
        refresh_token: string;
    };
    signOut: {
        /** From signing in, or from the last refresh. */
        refresh_token: string;
        everywhere?: boolean;
    };
    forgotPassword: {
        email: string;
    };
    resetPassword: {
        email: string;
        /** The six digits in the email. They work once, for 10 minutes and 5 tries. */
        code: string;
        password: string;
    };
    deleteAccount: {
        /** The user's password, if they have one. Without one, they must have signed in during the last 10 minutes. */
        password?: string;
    };
    changePassword: {
        /** The user's password, if they have one. Without one, they must have signed in during the last 10 minutes. */
        current_password?: string;
        password: string;
    };
    changeEmail: {
        email: string;
        /** The user's password, if they have one. Without one, they must have signed in during the last 10 minutes. */
        password?: string;
    };
    confirmEmail: {
        /** The six digits in the email. They work once, for 10 minutes and 5 tries. */
        code: string;
    };
    addProvider: {
        provider: Provider;
        /** The ID token that Google or Apple gave the app. It's a JWT, not the access token. */
        id_token: string;
        /** What the app gave Google or Apple for this sign-in, before hashing it. Apple's token must have it if the app sent one there. */
        nonce?: string;
        /** The user's password, if they have one. */
        password?: string;
    } | {
        /** What the browser brought to the `redirect_url`. It works once, for 2 minutes. */
        code: string;
        /** The secret whose hash started the sign-in. */
        code_verifier: string;
        /** The user's password, if they have one. */
        password?: string;
    };
    removeProvider: {
        /** The user's password, if they have one. */
        password?: string;
    };
    createUser: {
        email: string;
        password?: string | null;
        /** What policies read with `auth.user_role()`. The user can't change it. */
        role?: string | null;
    };
    updateUser: {
        /** What policies read with `auth.user_role()`. The user can't change it. */
        role?: string;
        blocked?: boolean;
    };
};
/** Signing up, in and out, and what people do with their own account. */
declare class Auth {
    private readonly http;
    /** Who is signed in, as far as this app knows. `load()` asks the server. */
    get user(): User | null;
    /** Calls `listener` with who is signed in, now and whenever that changes, also in another tab. Returns how to stop. */
    onChange(listener: (user: User | null) => void): () => void;
    /** An access token that still works, to send to a server of your own. `undefined` when nobody is signed in. */
    token(): Promise<string | undefined>;
    /** Send a code to an address. `verify` makes the account. */
    signUp(body: Bodies["signUp"]): Promise<CodeSent>;
    /** Make the account with the code from the email, and sign in. */
    verify(body: Bodies["verifySignUp"]): Promise<User>;
    signIn(body: Bodies["signIn"]): Promise<User>;
    /** With the ID token that Google's or Apple's own kit gave the app. */
    signInWithToken(body: Bodies["signInWithToken"]): Promise<User>;
    /** Send a code for a new password. The answer is the same if there is no such account. */
    forgotPassword(body: Bodies["forgotPassword"]): Promise<CodeSent>;
    /** Set a new password with the code from the email, and sign in. */
    resetPassword(body: Bodies["resetPassword"]): Promise<User>;
    /**
     * Leave the page to sign in at Google or Apple. The person comes back to `redirect_url`, which has to be one of
     * `redirect_urls` in `[auth]`. Call `finishSignIn` there.
     */
    signInWith(provider: Provider, redirect_url: string): Promise<void>;
    /**
     * Call this when the page at `redirect_url` opens. Returns who signed in, or `null` if nobody came back from there.
     * Throws `access_denied` if the person changed their mind.
     */
    finishSignIn(): Promise<User | null>;
    /** Like `finishSignIn`, but adds the account at Google or Apple to the person who is signed in already. */
    finishAdding(body?: {
        password?: string;
    }): Promise<User | null>;
    private cameBack;
    /** Sign out here, or `everywhere`. Here it works even without a connection, and then throws `no_connection`. */
    signOut({ everywhere }?: {
        everywhere?: boolean;
    }): Promise<void>;
    /** Ask the server who is signed in, with their current role. */
    load(): Promise<User>;
    /** Ends all other sessions of this person. */
    changePassword(body: Bodies["changePassword"]): Promise<SessionsEnded>;
    /** Send a code to the new address. */
    changeEmail(body: Bodies["changeEmail"]): Promise<CodeSent>;
    confirmEmail(body: Bodies["confirmEmail"]): Promise<User>;
    /** Add Google or Apple, with an ID token. On a website, use `signInWith` and `finishAdding`. */
    addProvider(body: Bodies["addProvider"]): Promise<User>;
    removeProvider(provider: Provider, body?: Bodies["removeProvider"]): Promise<User>;
    /** Delete the account, with the rows that point to it with `ON DELETE CASCADE`. */
    deleteAccount(body?: Bodies["deleteAccount"]): Promise<void>;
    private ask;
    private begin;
    private keep;
}
/** Everyone who has an account in the app. Only for a secret key with the scope `auth:users`. */
declare class People {
    private readonly http;
    /** The newest first. `search` finds a part of the address or an ID, `email` only the whole address. */
    list(filter?: {
        search?: string;
        email?: string;
        limit?: number;
        offset?: number;
    } & CallOptions): Promise<Users>;
    get(id: string): Promise<User>;
    /** No email is sent. Without a password, they choose one with `forgotPassword`. */
    create(body: Bodies["createUser"]): Promise<User>;
    update(id: string, body: Bodies["updateUser"]): Promise<User>;
    delete(id: string): Promise<DeletedUser>;
}
/** For an app without `tables.ts`. */
type AnyTables = Record<string, {
    Row: Record<string, any>;
    Insert: Record<string, any>;
    Update: Record<string, any>;
}>;
/** A project, seen from an app or a server. */
interface Client<Tables> {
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
declare function createClient<Tables extends Record<keyof Tables, TableTypes> = AnyTables>(options: ClientOptions): Client<Tables>;
interface UploadOptions extends CallOptions {
    /** Such as `image/png`. What the file itself says without it. */
    type?: string;
    /** Replace a file that is there. Without it, that's `already_exists`. */
    replace?: boolean;
    /** Called with a number from 0 to 1. In between only in browsers. */
    onProgress?: (share: number) => void;
}
/** The files of one bucket. */
declare class Bucket {
    private readonly http;
    private readonly addresses;
    private readonly name;
    private at;
    /** Upload a file. It exists once this returns, all of it or nothing. */
    upload(path: string, content: Blob | ArrayBuffer | Uint8Array | string, options?: UploadOptions): Promise<StoredFile>;
    /** What is known about a file, with an address that works for 10 minutes. */
    get(path: string, options?: CallOptions): Promise<StoredFile>;
    /** An address of the file for `<img src>` or a link. It's kept and used again until it ends. */
    url(path: string): Promise<string>;
    /** The content of a file. */
    download(path: string, { signal }?: CallOptions): Promise<Blob>;
    /** In the order of their paths, 100 without `limit`. Send `next` as `after` for the following ones. */
    list(filter?: {
        prefix?: string;
        after?: string | null;
        limit?: number;
    } & CallOptions): Promise<Files>;
    delete(path: string): Promise<DeletedFile>;
}
/** What the SDK itself finds out, before or instead of an answer. */
type OwnCode = "no_connection" | "signed_out" | "secret_key_in_app" | "not_possible_here";
/** Every call that doesn't work throws this. Decide on `code`; the texts can change. */
declare class StacShipError extends Error {
    readonly name = "StacShipError";
    /** New codes can be added, so handle ones you don't know by `status`. */
    readonly code: ErrorCode | OwnCode | (string & {});
    /** What to do about it, for people and coding agents. */
    readonly fix: string;
    /** Of the answer, or 0 if there was none. */
    readonly status: number;
    /** For `rate_limited`: how many seconds to wait. */
    readonly retryAfter: number | undefined;
    constructor(code: ErrorCode | OwnCode | (string & {}), message: string, fix: string, status?: number, retryAfter?: number);
}
/** Where a session is kept, as a text. `localStorage` in browsers, and only in memory elsewhere. */
interface SessionStore {
    get(): string | null;
    set(value: string | null): void;
}
interface ClientOptions {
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
interface CallOptions {
    signal?: AbortSignal | undefined;
}
/** A job that a worker does. `signal` says when it doesn't count any more. */
type Work = (job: JobToDo & {
    signal: AbortSignal;
}) => unknown;
/** Work in the background. Only for secret keys. */
declare class Queue {
    private readonly http;
    private readonly live;
    /** Queue an agent, or one of `[jobs]`. The same `idempotencyKey` gives the same job. */
    add(name: string, input?: unknown, { idempotencyKey, signal, ...when }?: {
        idempotencyKey?: string;
    } & Pick<NewJob, "run_at" | "priority"> & CallOptions): Promise<JobDetails>;
    get(job: string, options?: CallOptions): Promise<JobDetails>;
    /** Wait until a job has ended, and return it. An agent's job ends when its run has started. */
    wait(job: string, options?: CallOptions): Promise<JobDetails>;
    /** The newest first. */
    list(filter?: {
        name?: string;
        status?: JobStatus;
        before?: string;
        limit?: number;
    } & CallOptions): Promise<Jobs>;
    cancel(job: string): Promise<JobDetails>;
    /** Try a dead one again. */
    retry(job: string): Promise<JobDetails>;
    /**
     * Do jobs that have no `url` in `stacship.toml`, `atOnce` at a time, until `signal` says stop. What a function
     * returns is the job's result, and what it throws its error. A job can be done twice, so look at its `id`.
     */
    work(workers: Record<string, Work>, { atOnce, signal }?: {
        atOnce?: number;
    } & CallOptions): Promise<void>;
    private do;
}
/**
 * The job that StacShip sends to your server. Throws `signature_invalid` when the request isn't from StacShip, or is
 * too old. `secret` is `STACSHIP_JOB_SECRET`.
 */
declare function readJob(request: Request, secret: string): Promise<JobToDo>;
/** A file in a live list. Ask for its address with `files(bucket).url(path)`. */
type LiveFile = Omit<StoredFile, "bucket" | "url" | "url_expires_at">;
type Stop = () => void;
type Failed = (error: StacShipError) => void;
/** Shows what matches now, and again after every change. Everything that's watched shares a connection. */
declare class Live {
    private readonly http;
    private readonly connections;
    /**
     * Calls `show` with the list as the query sorts it, now and after each change. The table has to be in `[live]` of
     * `stacship.toml`. It connects again by itself. `failed` is only called when that wouldn't help, for example with a
     * column that doesn't exist, and nothing comes after it.
     */
    rows<Types extends TableTypes, Row>(query: Query<Types, Row>, show: (rows: Row[]) => void, failed?: Failed): Stop;
    /** Like `rows`, for the files of a bucket, sorted by path. `storage.files` has to be in `[live]`. */
    files(bucket: string, show: (files: LiveFile[]) => void, options?: {
        prefix?: string;
        limit?: number;
        failed?: Failed;
    }): Stop;
    /** Calls `show` with a run, now and whenever its status changes. `agents.get` has the result. */
    run(id: string, show: (run: LiveRun) => void, failed?: Failed): Stop;
    /** The same for a job. Only with a secret key. */
    job(id: string, show: (job: LiveJob) => void, failed?: Failed): Stop;
    private one;
    private list;
    private find;
    private add;
}
/** What one table has: a row as it's read, what a new one needs, and what can be changed. */
interface TableTypes {
    Row: object;
    Insert: object;
    Update: object;
}
/** The names of columns. */
type Column<Row> = keyof Row & string;
/** What a column can be compared with. */
type Comparable<Value> = Extract<Value, string | number | boolean>;
interface Page<Row> {
    rows: Row[];
    /** Whether there are rows after these. */
    has_more: boolean;
    /** All rows that match. Only after `count()`. */
    total?: number;
}
/**
 * Rows of a table, narrowed down step by step. Each step returns a new query, so one can be kept and used again.
 * Nothing is sent until it's awaited.
 */
declare class Query<Types extends TableTypes, Row = Types["Row"]> implements PromiseLike<Page<Row>> {
    private readonly http;
    private readonly table;
    private readonly filters;
    private readonly columns;
    private readonly skipped;
    private readonly counts;
    private readonly hasLimit;
    private readonly options;
    private with;
    private where;
    /** Only these columns. All of them without it. */
    select<Name extends Column<Row>>(...columns: Name[]): Query<Types, Pick<Row, Name>>;
    /** Equal. `null` finds the empty ones. */
    eq<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]> | null): this;
    /** Not equal. Empty ones aren't found, except that `null` finds all that aren't empty. */
    neq<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]> | null): this;
    gt<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]>): this;
    gte<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]>): this;
    lt<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]>): this;
    lte<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]>): this;
    /** `*` stands for any text, as in `*soup*`. */
    like(column: Column<Types["Row"]>, pattern: string): this;
    /** Like `like`, but small and capital letters are the same. */
    ilike(column: Column<Types["Row"]>, pattern: string): this;
    /** One of these. */
    in<Name extends Column<Types["Row"]>>(column: Name, values: readonly Comparable<Types["Row"][Name]>[]): this;
    /** None of these. */
    notIn<Name extends Column<Types["Row"]>>(column: Name, values: readonly Comparable<Types["Row"][Name]>[]): this;
    /** Sort by a column. A second call sorts those that are equal. Empty ones are last, or first with `desc`. */
    order(column: Column<Types["Row"]>, direction?: "asc" | "desc", nulls?: "first" | "last"): this;
    /** 100 without it, 1,000 at most. */
    limit(rows: number): this;
    offset(rows: number): this;
    /** Adds `total`. It reads all rows that match, so leave it out if you don't show it. */
    count(): this;
    /** Stop waiting when this signal says so. */
    signal(signal: AbortSignal): this;
    /** Reads the rows. `await` calls it. */
    then<Done = Page<Row>, Failed = never>(done?: ((page: Page<Row>) => Done | PromiseLike<Done>) | null, failed?: ((reason: unknown) => Failed | PromiseLike<Failed>) | null): Promise<Done | Failed>;
    /** The first row that matches, or `null`. */
    first(): Promise<Row | null>;
    /**
     * Add a row, or several at once. Returns how many, or with `returning` the rows as they are now. For those, policies
     * have to let the person read them.
     */
    insert(rows: Types["Insert"] | readonly Types["Insert"][]): Promise<number>;
    insert(row: Types["Insert"], returning: "*"): Promise<Types["Row"]>;
    insert<Name extends Column<Types["Row"]>>(row: Types["Insert"], returning: Name[]): Promise<Pick<Types["Row"], Name>>;
    insert(rows: readonly Types["Insert"][], returning: "*"): Promise<Types["Row"][]>;
    insert<Name extends Column<Types["Row"]>>(rows: readonly Types["Insert"][], returning: Name[]): Promise<Pick<Types["Row"], Name>[]>;
    /** Change all rows that match. Needs a filter. Returns how many, or with `returning` the rows as they are now. */
    update(change: Types["Update"]): Promise<number>;
    update(change: Types["Update"], returning: "*"): Promise<Types["Row"][]>;
    update<Name extends Column<Types["Row"]>>(change: Types["Update"], returning: Name[]): Promise<Pick<Types["Row"], Name>[]>;
    /** Delete all rows that match. Needs a filter. Returns how many, or with `returning` the rows as they were. */
    delete(): Promise<number>;
    delete(returning: "*"): Promise<Types["Row"][]>;
    delete<Name extends Column<Types["Row"]>>(returning: Name[]): Promise<Pick<Types["Row"], Name>[]>;
    private change;
}
/** A run whose agent returns `Output`. */
type RunOf<Output> = Omit<RunDetails, "output"> & {
    output: Output | null;
};
/** Starts agents and follows their runs. */
declare class Agents {
    private readonly http;
    private readonly live;
    /**
     * Start an agent. The run goes on in the backend, also when the app closes. The same `idempotencyKey` gives the same
     * run, so use one of your own if the app could start it again for the same reason.
     */
    start<Output = unknown>(agent: string, input?: unknown, { idempotencyKey, as, signal }?: {
        idempotencyKey?: string;
        as?: NonNullable<NewRun["as"]>;
    } & CallOptions): Promise<RunOf<Output>>;
    get<Output = unknown>(run: string, options?: CallOptions): Promise<RunOf<Output>>;
    /** Wait until a run has ended, however long that takes, and return it. Its `status` says whether it worked. */
    wait<Output = unknown>(run: string, options?: CallOptions): Promise<RunOf<Output>>;
    /** The newest first. */
    list(filter?: {
        agent?: string;
        status?: RunStatus;
        before?: string;
        limit?: number;
    } & CallOptions): Promise<Runs>;
    cancel(run: string): Promise<RunDetails>;
    /** Continue a failed run with the step that failed. Only with a secret key. */
    retry(run: string): Promise<RunDetails>;
    /** What happened in a run. Only with a secret key. */
    events(run: string, filter?: {
        after?: number;
        kind?: string;
        limit?: number;
    } & CallOptions): Promise<RunEvents>;
    /** Answer what an agent asks a person. Only with a secret key that has the scope `agents:approve`. */
    decide(run: string, approval: string, body: ApprovalDecision): Promise<RunDetails>;
}
export { createClient, StacShipError, readJob };
export type { ErrorCode, ApiError, Session, CodeSent, SessionsEnded, DeletedUser, WebSignIn, Users, Rows, Changes, Upload, Files, DeletedFile, NewRun, Runs, RunDetails, RunEvents, ApprovalDecision, NewJob, Jobs, JobDetails, ClaimJobs, ClaimedJobs, JobReport, JobLease, ReportedJob, LiveQueries, LiveRows, LiveRow, LiveGone, LiveRun, LiveJob, Provider, User, Row, StoredFile, Run, RunStatus, RunStep, Approval, RunEvent, Job, JobStatus, JobAttempt, JobToDo, Bodies, Auth, People, AnyTables, Client, UploadOptions, Bucket, OwnCode, SessionStore, ClientOptions, CallOptions, Work, Queue, LiveFile, Stop, Live, TableTypes, Column, Comparable, Page, Query, RunOf, Agents };
