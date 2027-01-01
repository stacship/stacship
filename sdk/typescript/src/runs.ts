import type { ApprovalDecision, NewRun, RunDetails, RunEvents, Runs, RunStatus } from "./api.js";
import { type CallOptions, type Http, query, randomId } from "./http.js";
import type { Live } from "./live.js";

/** A run whose agent returns `Output`. */
export type RunOf<Output> = Omit<RunDetails, "output"> & { output: Output | null };

/** Starts agents and follows their runs. */
export class Agents {
  /** @internal */
  constructor(
    private readonly http: Http,
    private readonly live: Live,
  ) {}

  /**
   * Start an agent. The run goes on in the backend, also when the app closes. The same `idempotencyKey` gives the same
   * run, so use one of your own if the app could start it again for the same reason.
   */
  start<Output = unknown>(
    agent: string,
    input: unknown = {},
    { idempotencyKey = randomId(), as, signal }: { idempotencyKey?: string; as?: NonNullable<NewRun["as"]> } & CallOptions = {},
  ): Promise<RunOf<Output>> {
    const body = { input, ...(as && { as }) };

    return this.http.send(`/agents/${encodeURIComponent(agent)}/runs`, { method: "POST", body, idempotencyKey, signal });
  }

  get<Output = unknown>(run: string, options: CallOptions = {}): Promise<RunOf<Output>> {
    return this.http.send(`/runs/${encodeURIComponent(run)}`, options);
  }

  /** Wait until a run has ended, however long that takes, and return it. Its `status` says whether it worked. */
  async wait<Output = unknown>(run: string, options: CallOptions = {}): Promise<RunOf<Output>> {
    const isOver = ({ status }: { status: RunStatus }) => ["completed", "failed", "cancelled"].includes(status);
    await this.live.until((show, fail) => this.live.run(run, show, fail), isOver, options.signal);

    return this.get(run, options);
  }

  /** The newest first. */
  list(filter: { agent?: string; status?: RunStatus; before?: string; limit?: number } & CallOptions = {}): Promise<Runs> {
    const { signal, ...rest } = filter;

    return this.http.send(`/runs${query(rest)}`, { signal });
  }

  cancel(run: string): Promise<RunDetails> {
    return this.http.send(`/runs/${encodeURIComponent(run)}/cancel`, { method: "POST" });
  }
  /** Continue a failed run with the step that failed. Only with a secret key. */
  retry(run: string): Promise<RunDetails> {
    return this.http.send(`/runs/${encodeURIComponent(run)}/retry`, { method: "POST" });
  }
  /** What happened in a run. Only with a secret key. */
  events(run: string, filter: { after?: number; kind?: string; limit?: number } & CallOptions = {}): Promise<RunEvents> {
    const { signal, ...rest } = filter;

    return this.http.send(`/runs/${encodeURIComponent(run)}/events${query(rest)}`, { signal });
  }
  /** Answer what an agent asks a person. Only with a secret key that has the scope `agents:approve`. */
  decide(run: string, approval: string, body: ApprovalDecision): Promise<RunDetails> {
    const path = `/runs/${encodeURIComponent(run)}/approvals/${encodeURIComponent(approval)}`;

    return this.http.send(path, { method: "POST", body });
  }
}
