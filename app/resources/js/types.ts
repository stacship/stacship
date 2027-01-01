export type Role = 'owner' | 'admin' | 'viewer';

/** `TeamView` in src/http/handlers/teams.rs */
export type Team = { name: string; slug: string; role: Role; can_manage: boolean; suspended: string | null };

/** `ProjectStatus` in src/models/project.rs */
export type ProjectStatus =
    | 'provisioning'
    | 'ready'
    | 'failed'
    | 'suspended'
    | 'restoring'
    | 'deleted'
    | 'deleting'
    | 'deletion_failed';

export type Project = { id: number; name: string; reference: string; status: ProjectStatus; created_at: string };

/** `ProjectBackup` in src/models/project_backup.rs */
export type Backup = {
    id: number;
    why: 'daily' | 'before_restore';
    size: number;
    database_size: number;
    taken_at: string;
};

/** `ProjectRestore` in src/models/project_restore.rs */
export type Restore = {
    id: number;
    backup_taken_at: string;
    before_id: number | null;
    requested_by: string;
    status: 'running' | 'done' | 'failed';
    missing_files: number | null;
    problem: string | null;
    created_at: string;
    finished_at: string | null;
};

/** `Overview` in src/services/restores.rs */
export type BackupOverview = { available: boolean; days: number; backups: Backup[]; restores: Restore[] };

/** `Space` in src/services/storage_space.rs */
export type Space = { used: string; limit: string | null; almost_full: boolean };

/** `KeyKind`, `Scope` and `ApiKey` in src/models/api_key.rs */
export type KeyKind = 'public' | 'secret';
export type Scope =
    | 'data:read'
    | 'data:write'
    | 'deploy'
    | 'agents:run'
    | 'agents:approve'
    | 'auth:users'
    | 'storage:read'
    | 'storage:write'
    | 'jobs:read'
    | 'jobs:write'
    | 'jobs:work';
export type ApiKey = {
    id: number;
    name: string;
    kind: KeyKind;
    ending: string;
    scopes: Scope[];
    last_used_at: string | null;
    expires_at: string | null;
};

/** `Plan` in src/services/deploys.rs and `Deploy` in src/models/deploy.rs */
export type Plan = { files: string[]; changes: string[]; needs_approval: string[]; notes: string[] };
export type Deploy = {
    id: number;
    key_name: string;
    plan: Plan;
    files: { migrations: Record<string, string>; policies: Record<string, string>; agents?: string | null } | null;
    status: 'waiting' | 'approved' | 'rejected';
    decided_by: string | null;
    created_at: string;
    updated_at: string;
};
/** `AgentInfo` in crates/protocol and `VersionView` in src/http/handlers/agents.rs */
export type Agent = {
    name: string;
    description: string;
    public: boolean;
    signed_in: boolean;
    skips_policies: boolean;
};
export type AgentVersion = {
    id: number;
    number: number;
    agents: string[];
    key_name: string;
    deployed_at: string | null;
    active: boolean;
    needs_approval: string[];
};
/** `TeamPlan` in src/services/plans.rs. Null on a server without plans. */
export type TeamPlan = { plan: string | null; until: string | null };

/** `Used`, `Usage` and `Day` in src/services/limits.rs. Sizes are in bytes, and computing in seconds. */
export type Used = { used: number; limit: number | null; percent: number | null };
export type UsageDay = {
    day: string;
    requests: number;
    refused_requests: number;
    emails: number;
    computing: number;
    database_size: number | null;
    files_size: number | null;
};
export type ProjectUsage = TeamPlan & {
    month: string;
    database: Used;
    files: Used;
    computing: Used;
    requests: { today: number; this_month: number; refused: number; limit_a_second: number | null };
    emails: number;
    days: UsageDay[];
};

/** `Month` and `Model` in src/services/usage.rs. Money is in dollars. */
export type Usage = {
    month: string;
    cost: number;
    has_unknown_costs: boolean;
    limit: number | null;
    prices_checked_on: string;
    models: { model: string; turns: number; input_tokens: number; output_tokens: number; cost: number | null }[];
};
/** `Run`, `Details`, `Approval` and `Waiting` in src/services/runs.rs */
export type RunStatus = 'pending' | 'running' | 'waiting' | 'completed' | 'failed' | 'cancelled';
export type Run = {
    id: string;
    agent: string;
    version: number;
    status: RunStatus;
    as: 'public' | 'user' | 'service';
    user_id: string | null;
    key_name: string;
    created_at: string;
    finished_at: string | null;
};
export type Approval = {
    name: string;
    details: unknown;
    approved: boolean | null;
    reason: string | null;
    decided_by: string | null;
};
export type RunDetails = Run & { input: unknown; output: unknown; error: string | null; approvals: Approval[] };
export type WaitingApproval = { run: string; agent: string; approval: string };

/** `RunEvent` in src/services/run_events.rs. What each kind has in `data` is described in openapi.json. */
export type RunEvent = { id: number | null; at: string } & (
    | { kind: 'step_started'; data: { name: string; try: number } }
    | { kind: 'step_finished'; data: { name: string } }
    | { kind: 'step_failed'; data: { name: string; error: string } }
    | { kind: 'text'; data: { text: string } }
    | {
          kind: 'model_answered';
          data: { model: string; input_tokens: number; output_tokens: number; cost: number | null };
      }
    | { kind: 'log'; data: { message: string } }
    | { kind: 'sleeping'; data: { until: string } }
    | { kind: 'approval_asked'; data: { name: string; details: unknown } }
    | { kind: 'approval_decided'; data: { name: string; approved: boolean; reason: string | null; by: string | null } }
    | { kind: 'ended'; data: { status: RunStatus; reason: string | null } }
    | { kind: 'status'; data: { status: RunStatus } }
);

/** `Job`, `Details` and `Attempt` in src/services/project_jobs.rs */
export type JobStatus = 'queued' | 'running' | 'succeeded' | 'dead' | 'cancelled';
export type Job = {
    id: string;
    name: string;
    status: JobStatus;
    priority: number;
    attempts: number;
    max_attempts: number;
    run_at: string;
    error: string | null;
    run: string | null;
    user_id: string | null;
    started_by: { kind: 'key' | 'run' | 'schedule' | 'webhook' | 'change' | 'sql'; name: string };
    created_at: string;
    finished_at: string | null;
};
export type JobAttempt = {
    attempt: number;
    started_at: string;
    finished_at: string | null;
    outcome: 'succeeded' | 'failed' | 'timed_out' | 'lease_expired' | null;
    error: string | null;
};
export type JobDetails = Job & { input: unknown; result: unknown; tries: JobAttempt[] };

/** `Schedule` in src/services/schedules.rs */
export type Schedule = {
    name: string;
    cron: string;
    timezone: string;
    starts: string;
    next_at: string | null;
    last_at: string | null;
    last_job: string | null;
    last_error: string | null;
    paused_at: string | null;
    paused_by: string | null;
};

/** `Webhook` in src/services/webhooks.rs */
export type Webhook = {
    name: string;
    url: string;
    verify: 'stripe' | 'github' | 'meta' | 'slack' | 'shopify' | 'standard' | 'hmac';
    secret: string;
    starts: string;
    missing_secrets: string[];
    last_at: string | null;
    last_job: string | null;
    refused_at: string | null;
    refused_why: string | null;
};

/** `Overview` in src/services/work_settings.rs */
export type JobSettings = {
    jobs: { name: string; url: string | null; timeout: string; attempts: number; at_once: number | null }[];
    changes: Record<string, { table: string; on: ('insert' | 'update' | 'delete')[]; when?: string; starts: string }>;
    live_tables: string[];
    has_secret: boolean;
    old_secret_until: string | null;
};

/** `Secret` in src/models/secret.rs. Its value never leaves the server. */
export type Secret = { id: number; name: string; host: string | null; webhook: boolean; updated_at: string };

/** `EndUser` in src/services/end_users.rs. Someone who signs in to the project's app, not to StacShip. */
export type AppUser = {
    id: string;
    email: string;
    role: string;
    blocked: boolean;
    has_password: boolean;
    providers: Provider[];
    created_at: string;
};
export type Provider = 'google' | 'apple';

/** `Overview` in src/services/auth_settings.rs */
export type SignInSettings = {
    name: string;
    sender: string | null;
    sign_up: boolean;
    redirect_urls: string[];
    providers: { name: Provider; client_ids: string[]; callback_url: string }[];
    issuers: { url: string; audience?: string; keys?: string }[];
    public_keys_url: string;
    notes: string[];
};

/** `BucketSummary` and `Listed` in src/services/files.rs. Sizes are in bytes. */
export type Bucket = {
    name: string;
    public: boolean;
    max_size: number;
    types: string[];
    files: number;
    size: number;
    removed: boolean;
};
export type StoredFile = {
    id: string;
    path: string;
    owner: string | null;
    size: number;
    type: string;
    updated_at: string;
};

export const providers: Record<Provider, string> = { google: 'Google', apple: 'Apple' };

export type AppliedFile = { path: string; applied_at: string };

/** `TableSummary` and `Rows` in src/services/tables.rs */
export type TableSummary = { name: string; secured: boolean; policies: number };
export type Rows = {
    columns: { name: string; data_type: string }[];
    rows: (string | null)[][];
    page: number;
    has_more: boolean;
};

/** `Output` in src/services/sql.rs */
export type SqlOutput = { columns: string[]; rows: (string | null)[][]; total: number } | { affected: number };

/** `Entry` in src/services/audit.rs */
export type ActivityEntry = {
    id: number;
    action: string;
    summary: string;
    /** As it was called then. It may be gone. */
    project: { reference: string; name: string } | null;
    actor: { kind: 'person' | 'key' | 'stacship'; name: string; email: string | null; via: string | null };
    ip: string | null;
    created_at: string;
};

export const roles: Record<Role, { label: string; description: string }> = {
    owner: { label: 'Owner', description: 'Everything, including deleting the team' },
    admin: { label: 'Admin', description: 'Manages projects, admins and viewers' },
    viewer: { label: 'Viewer', description: 'Sees the projects, changes nothing' },
};

declare module '@inertiajs/core' {
    interface InertiaConfig {
        sharedPageProps: {
            name: string;
            version: string;
            source: string;
            status: string | null;
            user: { name: string; email: string; confirmed: boolean } | null;
            teams: { name: string; slug: string }[];
        };
        flashDataType: {
            toast?: string;
            new_key?: { name: string; plain: string };
            new_secret?: { plain: string };
            recovery_codes?: string[] | null;
        };
    }
}
