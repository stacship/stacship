import { onBeforeUnmount, onMounted, ref } from 'vue';

import type { RunEvent } from '@/types';

const kinds: RunEvent['kind'][] = [
    'step_started',
    'step_finished',
    'step_failed',
    'text',
    'model_answered',
    'log',
    'sleeping',
    'approval_asked',
    'approval_decided',
    'ended',
    'status',
];

/**
 * Receive everything that happened in a run, and then what happens, until it ends.
 *
 * Nobody watches a hidden page, so it disconnects then and catches up when it's shown again.
 */
export function useRunEvents(url: string, receive: (event: RunEvent) => void) {
    const lost = ref(false);
    let source: EventSource | undefined;
    let again: number | undefined;
    let last = 0;
    let hasEnded = false;

    function disconnect() {
        clearTimeout(again);
        source?.close();
        source = undefined;
    }

    /** Does nothing while connected, so it's safe to call when the run goes on after it had ended. */
    function connect() {
        if (source || document.hidden) {
            return;
        }
        clearTimeout(again);
        const opened = new EventSource(`${url}?after=${last}`);
        source = opened;
        opened.addEventListener('open', () => (lost.value = false));
        for (const kind of kinds) {
            opened.addEventListener(kind, (message) => {
                const event: RunEvent = JSON.parse((message as MessageEvent<string>).data);
                last = event.id ?? last;
                // More can follow the end of a failed run that was tried again...
                hasEnded = event.kind === 'ended';
                receive(event);
            });
        }
        // The server closes the connection after the end. Otherwise the browser connects again by itself, unless the
        // server refused...
        opened.addEventListener('error', () => {
            if (hasEnded) {
                disconnect();
            } else if (opened.readyState === EventSource.CLOSED) {
                disconnect();
                lost.value = true;
                again = window.setTimeout(connect, 5000);
            }
        });
    }

    const follow = () => (document.hidden ? disconnect() : hasEnded || connect());
    onMounted(() => {
        connect();
        document.addEventListener('visibilitychange', follow);
    });
    onBeforeUnmount(() => {
        disconnect();
        document.removeEventListener('visibilitychange', follow);
    });

    return { lost, connect };
}
