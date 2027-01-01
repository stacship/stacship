import type { RunEvent, RunStatus } from '@/types';

export type StepPart = { kind: 'text'; text: string; finished: boolean } | { kind: 'log'; message: string };
export type Entry = { key: number; at: string } & (
    | {
          kind: 'step';
          name: string;
          tries: number;
          status: 'running' | 'finished' | 'failed';
          error: string | null;
          until: string | null;
          parts: StepPart[];
      }
    | { kind: 'log'; message: string }
    | { kind: 'sleep'; until: string }
    | { kind: 'approval_asked'; name: string }
    | { kind: 'approval_decided'; name: string; approved: boolean; reason: string | null; by: string | null }
    | { kind: 'ended'; status: RunStatus; reason: string | null }
);
type Step = Extract<Entry, { kind: 'step' }>;

/** Add an event to what is shown of a run. */
export function add(entries: Entry[], event: RunEvent) {
    const base = { key: entries.length, at: event.at };
    const lastStep = (name?: string) =>
        entries.findLast((entry): entry is Step => entry.kind === 'step' && (!name || entry.name === name));
    const running = lastStep();
    const open = running?.status === 'running' ? running : undefined;

    switch (event.kind) {
        case 'step_started': {
            const { name, try: tries } = event.data;
            const earlier = tries > 1 ? lastStep(name) : undefined;
            if (earlier) {
                // Finished answers of the model were saved. It writes the interrupted one again...
                const parts = earlier.parts.filter((part) => part.kind === 'log' || part.finished);
                Object.assign(earlier, { tries, status: 'running', error: null, until: null, parts });
            } else {
                entries.push({
                    ...base,
                    kind: 'step',
                    name,
                    tries,
                    status: 'running',
                    error: null,
                    until: null,
                    parts: [],
                });
            }
            break;
        }
        case 'step_finished':
        case 'step_failed': {
            const step = lastStep(event.data.name);
            if (step) {
                step.status = event.kind === 'step_failed' ? 'failed' : 'finished';
                step.error = event.kind === 'step_failed' ? event.data.error : null;
                step.until = event.at;
            }
            break;
        }
        case 'text': {
            const part = open?.parts.at(-1);
            if (part?.kind === 'text' && !part.finished) {
                part.text += event.data.text;
            } else {
                open?.parts.push({ kind: 'text', text: event.data.text, finished: false });
            }
            break;
        }
        case 'model_answered':
            for (const part of open?.parts ?? []) {
                if (part.kind === 'text') {
                    part.finished = true;
                }
            }
            break;
        case 'log':
            if (open) {
                open.parts.push({ kind: 'log', message: event.data.message });
            } else {
                entries.push({ ...base, kind: 'log', message: event.data.message });
            }
            break;
        case 'sleeping':
            entries.push({ ...base, kind: 'sleep', until: event.data.until });
            break;
        case 'approval_asked':
            entries.push({ ...base, kind: 'approval_asked', name: event.data.name });
            break;
        case 'approval_decided':
            entries.push({ ...base, kind: 'approval_decided', ...event.data });
            break;
        case 'ended':
            entries.push({ ...base, kind: 'ended', ...event.data });
            break;
        case 'status':
            break;
    }
}
