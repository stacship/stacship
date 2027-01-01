// Written by `scripts/sdk-build.sh` from `app/openapi.json`. Don't edit this file.

/** What programs decide on. New codes can be added, so handle ones you don't know by their status. */
export type ErrorCode = "invalid_request" | "invalid_body" | "invalid_query" | "invalid_value" | "column_not_found" | "filter_required" | "answer_too_large" | "query_timeout" | "refused_by_database" | "read_only" | "invalid_files" | "sql_failed" | "login_expired" | "sign_in_failed" | "code_invalid" | "file_too_large" | "file_type_refused" | "key_missing" | "key_invalid" | "token_invalid" | "signature_invalid" | "scope_missing" | "permission_denied" | "recent_sign_in_required" | "email_not_confirmed" | "project_suspended" | "project_deleted" | "not_found" | "table_not_found" | "bucket_not_found" | "method_not_allowed" | "already_exists" | "reference_conflict" | "write_conflict" | "migration_changed" | "migration_missing" | "project_not_ready" | "agents_not_ready" | "run_conflict" | "job_conflict" | "storage_full" | "database_full" | "limit_reached" | "upload_incomplete" | "restore_running" | "body_too_large" | "rate_limited" | "server_error" | "project_busy" | "table_locked" | "provider_unreachable" | "storage_unreachable";

export type ApiError = {
  code: ErrorCode;
  /** What went wrong. The text can change. */
  message: string;
  /** What to do about it. The text can change. */
  fix: string;
};

export type Session = {
  /** Send it as `Authorization: Bearer`, next to the key in `apikey`. */
  access_token: string;
  /** Seconds until the access token expires. */
  expires_in: number;
  /** Gets new tokens from `/auth/refresh`. Keep it where only the app can read it. */
  refresh_token: string;
  user: User;
};

export type CodeSent = {
  /** The address as it's saved, in small letters. */
  email: string;
  /** Seconds until the code expires. */
  expires_in: number;
};

export type SessionsEnded = {
  sessions_ended: number;
};

export type DeletedUser = {
  /** The ID the user had. */
  deleted: string;
};

export type WebSignIn = {
  /** Send the browser here. */
  url: string;
  /** Seconds until the person has to be back. */
  expires_in: number;
};

export type Users = {
  users: User[];
  /** How many there are on all pages. */
  total: number;
};

export type Rows = {
  data: Row[];
  /** Whether there are rows after these. */
  has_more: boolean;
  /** All rows that match. Only with `count=true`. */
  total?: number;
};

export type Changes = {
  /** How many rows were written. */
  affected: number;
  /** The rows as they are now, or as they were before they were deleted. Only with `select`. */
  data?: Row[];
};

export type Upload = {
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

export type Files = {
  files: StoredFile[];
  /** Send this as `after` to get the files after these. Null at the end. */
  next: string | null;
};

export type DeletedFile = {
  /** The ID the file had. */
  deleted: string;
};

export type NewRun = {
  /** What the agent takes, 1 MB at most. `GET /agents` has its JSON Schema. Without it, `{}`. */
  input?: unknown;
  /** `public` gives the run the permissions of a public key, so policies apply. Without it, a run has the permissions of the key that starts it. It can't be sent with a user's token, because the run then has that user's permissions. */
  as?: "public" | "service" | null;
};

export type Runs = {
  runs: Run[];
  has_more: boolean;
};

/** With a public key or a user's token, only the required properties. */
export type RunDetails = {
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

export type RunEvents = {
  events: RunEvent[];
  has_more: boolean;
};

export type ApprovalDecision = {
  approved: boolean;
  /** Why it was rejected. The agent gets it. */
  reason?: string | null;
};

export type NewJob = {
  /** An agent, or one of `[jobs]`. */
  name: string;
  /** Any JSON up to 256 KB. `{}` without it. An agent's input has to match its schema. */
  input?: unknown;
  /** When to start it, up to a year from now. Now without it. */
  run_at?: string | null;
  /** Higher ones go first, among the jobs of this project. */
  priority?: number;
};

export type Jobs = {
  jobs: Job[];
  has_more: boolean;
};

export type JobDetails = {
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

export type ClaimJobs = {
  /** Only these jobs. All that wait for a worker without it. */
  names?: string[] | null;
  /** As many as this worker can start right away, because the time of each one starts now. */
  limit?: number;
};

export type ClaimedJobs = {
  jobs: JobToDo[];
};

export type JobReport = {
  /** The number that came with the job. */
  attempt: number;
  /** Any JSON up to 256 KB. Not together with `error`. */
  result?: unknown;
  /** Why it failed. */
  error?: string | null;
};

export type JobLease = {
  lease_until: string;
};

export type ReportedJob = {
  id: string;
  status: JobStatus;
  /** When it's tried again, if its status is `queued`. */
  run_at: string;
};

/** What to watch: at most 10 queries of `rows` and `files` together, 50 runs and 50 jobs. */
export type LiveQueries = {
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
export type LiveRows = {
  /** The name that the query has in the request. */
  query: string;
  /** The columns of the primary key, which tell rows apart. For files `id`. */
  key: string[];
  rows: Record<string, unknown>[];
  /** Whether more rows match than `limit` allows. Changes to those arrive as well. */
  has_more: boolean;
};

/** The event `row`: a row that's new, or that has changed. For files it has `id`, `path`, `owner`, `size`, `type`, `created_at` and `updated_at`. */
export type LiveRow = {
  /** The name that the query has in the request. */
  query: string;
  row: Record<string, unknown>;
};

/** The event `gone`: a row that was deleted, that doesn't match any more, or that this caller can't see any more. Only for rows that this connection has sent before. */
export type LiveGone = {
  /** The name that the query has in the request. */
  query: string;
  /** The columns of the primary key with their values. For files `id`. */
  key: Record<string, unknown>;
};

/** The event `run`. `GET /runs/{run}` has the result. */
export type LiveRun = {
  id: string;
  agent: string;
  status: RunStatus;
  created_at: string;
  finished_at: string | null;
};

/** The event `job`. `GET /jobs/{job}` has the result. */
export type LiveJob = {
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
export type Provider = "google" | "apple";

export type User = {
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
export type Row = Record<string, unknown>;

export type StoredFile = {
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
export type Run = {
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
export type RunStatus = "pending" | "running" | "waiting" | "completed" | "failed" | "cancelled";

export type RunStep = {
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

export type Approval = {
  name: string;
  /** What the agent wants to do. */
  details: unknown;
  /** Null until someone decides. */
  approved: boolean | null;
  reason: string | null;
  /** The name of the key or person that sent the decision. */
  decided_by: string | null;
};

export type RunEvent = {
  /** Null for `status`, and for an `ended` that wasn't saved. */
  id: number | null;
  /** `status` only comes while watching: at the start and when the run's status changes. A `step_started` with a higher `try` means that the step was interrupted: `text` since its last `model_answered` no longer counts, because the model writes it again. */
  kind: "step_started" | "step_finished" | "step_failed" | "text" | "model_answered" | "log" | "sleeping" | "approval_asked" | "approval_decided" | "ended" | "status";
  /** `step_started`: `name`, `try`. `step_finished`: `name`. `step_failed`: `name`, `error`. `text`: `text`, the next part of what a model writes. `model_answered`: `model`, `input_tokens`, `output_tokens`, `cost` in US dollars or null. `log`: `message`. `sleeping`: `until`. `approval_asked`: `name`, `details`. `approval_decided`: `name`, `approved`, `reason`, `by`. `ended`: `status`, `reason`. `status`: `status`. */
  data: Record<string, unknown>;
  at: string;
};

export type Job = {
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
export type JobStatus = "queued" | "running" | "succeeded" | "dead" | "cancelled";

export type JobAttempt = {
  attempt: number;
  started_at: string;
  finished_at: string | null;
  /** Null while it runs. `lease_expired` means that nobody reported in time. */
  outcome: "succeeded" | "failed" | "timed_out" | "lease_expired" | null;
  error: string | null;
};

/** What a worker gets, and also the body that StacShip sends to your server. There, the header `webhook-id` has the job's ID, and `webhook-signature` proves that it's from StacShip, in the format of Standard Webhooks. */
export type JobToDo = {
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
export type Bodies = {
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
