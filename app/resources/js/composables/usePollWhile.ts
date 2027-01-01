import { usePoll } from '@inertiajs/vue3';
import { watch } from 'vue';

/** Reload the given props every two seconds, for as long as `busy` returns true. */
export function usePollWhile(busy: () => boolean, only: string[]) {
    const { start, stop } = usePoll(2000, { only }, { autoStart: false });

    watch(busy, (isBusy) => (isBusy ? start() : stop()), { immediate: true });
}
