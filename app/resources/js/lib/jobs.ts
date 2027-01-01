import type { Job } from '@/types';

/** What put the job in the queue. */
export function startedBy({ kind, name }: Job['started_by']) {
    return {
        key: `API key ${name}`,
        run: 'An agent',
        schedule: `Schedule ${name}`,
        webhook: `Webhook ${name}`,
        change: `Change ${name}`,
        sql: 'Your SQL',
    }[kind];
}
