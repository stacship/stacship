import type { ClaimedJobs, JobDetails, JobLease, Jobs, JobStatus, JobToDo, NewJob, ReportedJob } from "./api.js";
import { type CallOptions, type Http, StacShipError, pause, query, randomId } from "./http.js";
import type { Live } from "./live.js";

/** A job that a worker does. `signal` says when it doesn't count any more. */
export type Work = (job: JobToDo & { signal: AbortSignal }) => unknown;

/** Work in the background. Only for secret keys. */
export class Queue {
  /** @internal */
  constructor(
    private readonly http: Http,
    private readonly live: Live,
  ) {}

  /** Queue an agent, or one of `[jobs]`. The same `idempotencyKey` gives the same job. */
  add(
    name: string,
    input: unknown = {},
    { idempotencyKey = randomId(), signal, ...when }: { idempotencyKey?: string } & Pick<NewJob, "run_at" | "priority"> & CallOptions = {},
  ): Promise<JobDetails> {
    return this.http.send("/jobs", { method: "POST", body: { name, input, ...when }, idempotencyKey, signal });
  }

  get(job: string, options: CallOptions = {}): Promise<JobDetails> {
    return this.http.send(`/jobs/${encodeURIComponent(job)}`, options);
  }

  /** Wait until a job has ended, and return it. An agent's job ends when its run has started. */
  async wait(job: string, options: CallOptions = {}): Promise<JobDetails> {
    const isOver = ({ status }: { status: JobStatus }) => ["succeeded", "dead", "cancelled"].includes(status);
    await this.live.until((show, fail) => this.live.job(job, show, fail), isOver, options.signal);

    return this.get(job, options);
  }

  /** The newest first. */
  list(filter: { name?: string; status?: JobStatus; before?: string; limit?: number } & CallOptions = {}): Promise<Jobs> {
    const { signal, ...rest } = filter;

    return this.http.send(`/jobs${query(rest)}`, { signal });
  }

  cancel(job: string): Promise<JobDetails> {
    return this.http.send(`/jobs/${encodeURIComponent(job)}/cancel`, { method: "POST" });
  }
  /** Try a dead one again. */
  retry(job: string): Promise<JobDetails> {
    return this.http.send(`/jobs/${encodeURIComponent(job)}/retry`, { method: "POST" });
  }

  /**
   * Do jobs that have no `url` in `stacship.toml`, `atOnce` at a time, until `signal` says stop. What a function
   * returns is the job's result, and what it throws its error. A job can be done twice, so look at its `id`.
   */
  async work(workers: Record<string, Work>, { atOnce = 1, signal }: { atOnce?: number } & CallOptions = {}): Promise<void> {
    const active = new Set<Promise<void>>();
    while (!signal?.aborted) {
      const body = { names: Object.keys(workers), limit: Math.min(atOnce - active.size, 20) };
      let jobs: JobToDo[] = [];
      try {
        ({ jobs } = await this.http.send<ClaimedJobs>("/jobs/claim", { method: "POST", body }));
      } catch (error) {
        // It goes on by itself after a while without a connection, but not with a wrong key...
        if (!(error instanceof StacShipError) || (error.status >= 400 && error.status < 500 && error.status !== 429)) {
          await Promise.all(active);
          throw error;
        }
      }
      for (const job of jobs) {
        const done: Promise<void> = this.do(job, workers[job.name]!).finally(() => active.delete(done));
        active.add(done);
      }
      if (active.size >= atOnce) await Promise.race(active);
      else if (jobs.length === 0) await pause(5000, signal).catch(() => {});
    }
    await Promise.all(active);
  }

  private async do(job: JobToDo, work: Work): Promise<void> {
    const path = `/jobs/${job.id}`;
    const stop = new AbortController();
    const report = async (body: object) => {
      try {
        await this.http.send<ReportedJob>(`${path}/complete`, { method: "POST", body: { attempt: job.attempt, ...body }, repeat: true });
      } catch (error) {
        // Someone else does it now, or it's done because only the answer got lost...
        if (error instanceof StacShipError && error.code === "job_conflict") return;
        console.error(`StacShip didn't learn how job ${job.id} ended. It will be tried again.`, error);
      }
    };
    // Twice before the lease ends...
    const beat = Math.max((Date.parse(job.lease_until) - Date.now()) / 3, 1000);
    const timer = setInterval(() => {
      const body = { attempt: job.attempt };
      this.http.send<JobLease>(`${path}/heartbeat`, { method: "POST", body, repeat: true }).catch((error: unknown) => {
        if (error instanceof StacShipError && error.code === "job_conflict") stop.abort(error);
      });
    }, beat);
    try {
      const result = await work({ ...job, signal: stop.signal });
      if (!stop.signal.aborted) await report({ result: result ?? null });
    } catch (error) {
      if (!stop.signal.aborted) await report({ error: error instanceof Error ? error.message : String(error) });
    } finally {
      clearInterval(timer);
    }
  }
}

/** How old a call may be, in seconds. */
const OLDEST = 300;

/**
 * The job that StacShip sends to your server. Throws `signature_invalid` when the request isn't from StacShip, or is
 * too old. `secret` is `STACSHIP_JOB_SECRET`.
 */
export async function readJob(request: Request, secret: string): Promise<JobToDo> {
  const [id, time, signatures] = ["webhook-id", "webhook-timestamp", "webhook-signature"].map((name) => request.headers.get(name) ?? "");
  const body = await request.text();
  const bytes = (text: string) => Uint8Array.from(atob(text), (char) => char.charCodeAt(0));
  const key = await crypto.subtle.importKey("raw", bytes(secret.replace(/^whsec_/, "")), { name: "HMAC", hash: "SHA-256" }, false, ["verify"]);
  const content = new TextEncoder().encode(`${id}.${time}.${body}`);
  let isRight = false;
  for (const signature of signatures!.split(" ").filter((part) => part.startsWith("v1,"))) {
    const given = await Promise.resolve().then(() => bytes(signature.slice(3))).catch(() => new Uint8Array());
    isRight ||= await crypto.subtle.verify("HMAC", key, given, content);
  }
  if (!isRight || !(Math.abs(Date.now() / 1000 - Number(time)) < OLDEST)) {
    throw new StacShipError("signature_invalid", "This call isn't from StacShip, or it's too old.", "Answer with 401. If StacShip did send it, check STACSHIP_JOB_SECRET.", 401);
  }

  return JSON.parse(body);
}
