<script setup lang="ts">
import AppBadge from '@/components/AppBadge.vue';
import { clock, duration, time } from '@/lib/format';
import type { Entry } from '@/lib/timeline';

const props = defineProps<{ entries: Entry[]; hasEnded: boolean }>();

/** The dot on the line. The text beside it says the same in words. */
function mark(entry: Entry) {
    if (entry.kind === 'step' && entry.status === 'failed') {
        return 'bg-danger';
    }
    if (entry.kind === 'step' && entry.status === 'running' && !props.hasEnded) {
        return 'bg-accent ring-ink/20 ring-1';
    }

    return entry.kind === 'approval_asked' ? 'bg-warning' : 'bg-muted';
}

const endings: Partial<Record<string, string>> = { completed: 'Completed', failed: 'Failed', cancelled: 'Cancelled' };
</script>

<template>
    <ol>
        <li
            v-for="entry in entries"
            :key="entry.key"
            class="group grid gap-x-4 gap-y-1 pb-5 text-sm last:pb-0 sm:grid-cols-[4.25rem_0.75rem_1fr]"
        >
            <time :datetime="entry.at" :title="time(entry.at)" class="text-muted whitespace-nowrap tabular-nums">
                {{ clock(entry.at) }}
            </time>
            <span class="relative max-sm:hidden" aria-hidden="true">
                <span class="bg-line absolute top-4 -bottom-6 left-[5px] w-px group-last:hidden" />
                <span class="absolute top-1.5 left-0.5 size-2 rounded-full" :class="mark(entry)" />
            </span>
            <div v-if="entry.kind === 'step'" class="min-w-0">
                <div class="flex flex-wrap items-center gap-x-2 gap-y-1">
                    <p class="font-medium wrap-anywhere">{{ entry.name }}</p>
                    <AppBadge v-if="entry.status === 'failed'" tone="danger">Failed</AppBadge>
                    <AppBadge v-else-if="entry.status === 'running'" :tone="hasEnded ? 'neutral' : 'running'">
                        {{ hasEnded ? 'Stopped' : 'Running' }}
                    </AppBadge>
                    <span v-else-if="entry.until" class="text-muted">{{ duration(entry.at, entry.until) }}</span>
                    <span v-if="entry.tries > 1" class="text-muted">Try {{ entry.tries }}</span>
                </div>
                <template v-for="(part, index) in entry.parts" :key="index">
                    <p v-if="part.kind === 'log'" class="text-muted mt-1 font-mono wrap-anywhere whitespace-pre-wrap">
                        {{ part.message }}
                    </p>
                    <p
                        v-else
                        class="border-line bg-surface mt-2 max-h-80 overflow-y-auto rounded-lg border px-3 py-2 leading-relaxed wrap-anywhere whitespace-pre-wrap"
                        tabindex="0"
                        aria-label="Written by the model"
                    >
                        {{ part.text }}
                    </p>
                </template>
                <p v-if="entry.error" class="text-danger mt-1 wrap-anywhere">{{ entry.error }}</p>
            </div>
            <p v-else-if="entry.kind === 'log'" class="text-muted min-w-0 font-mono wrap-anywhere whitespace-pre-wrap">
                {{ entry.message }}
            </p>
            <p v-else-if="entry.kind === 'sleep'" class="text-muted">Sleeps until {{ time(entry.until) }}</p>
            <p v-else-if="entry.kind === 'approval_asked'" class="wrap-anywhere">
                Asks for approval of <span class="font-medium">{{ entry.name }}</span>
            </p>
            <div v-else-if="entry.kind === 'approval_decided'" class="min-w-0 wrap-anywhere">
                <p>
                    {{ entry.approved ? 'Approved' : 'Rejected' }}
                    <span class="font-medium">{{ entry.name }}</span>
                    <template v-if="entry.by">, decided by {{ entry.by }}</template>
                </p>
                <p v-if="entry.reason" class="text-muted">{{ entry.reason }}</p>
            </div>
            <div v-else class="min-w-0 wrap-anywhere">
                <p class="font-medium">{{ endings[entry.status] ?? 'Ended' }}</p>
                <p v-if="entry.reason" class="text-muted">{{ entry.reason }}</p>
            </div>
        </li>
    </ol>
</template>
