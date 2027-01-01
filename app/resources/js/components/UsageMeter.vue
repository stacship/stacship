<script setup lang="ts">
import { computed } from 'vue';

import type { Used } from '@/types';

const props = defineProps<{
    label: string;
    value: Used;
    format: (value: number) => string;
    /** What happens when it's used up. */
    full?: string;
    hideLabel?: boolean;
}>();

// The same as when the team's owners get an email...
const state = computed(() => {
    const percent = props.value.percent ?? 0;

    return percent >= 100 ? 'full' : percent >= 80 ? 'almost' : 'fine';
});
const text = computed(() =>
    props.value.limit === null
        ? props.format(props.value.used)
        : `${props.format(props.value.used)} of ${props.format(props.value.limit)}`,
);
</script>

<template>
    <div class="grid content-start gap-2 text-sm">
        <div v-if="!hideLabel" class="flex flex-wrap items-baseline justify-between gap-x-4">
            <span class="text-muted">{{ label }}</span>
            <span v-if="state === 'full'" class="text-danger">Used up</span>
            <span v-else-if="state === 'almost'" class="text-warning">Almost used up</span>
        </div>
        <p :class="hideLabel ? '' : 'text-lg font-medium tracking-tight'" class="tabular-nums">
            {{ text }}
            <span v-if="hideLabel && state === 'full'" class="text-danger">· used up</span>
            <span v-else-if="hideLabel && state === 'almost'" class="text-warning">· almost used up</span>
        </p>
        <div
            v-if="value.limit !== null"
            role="meter"
            :aria-label="label"
            :aria-valuenow="Math.min(value.percent ?? 0, 100)"
            :aria-valuetext="text"
            aria-valuemin="0"
            aria-valuemax="100"
            class="h-1.5 overflow-hidden rounded-full"
            :class="{ fine: 'bg-line', almost: 'bg-warning-soft', full: 'bg-danger-soft' }[state]"
        >
            <div
                class="h-full rounded-full"
                :class="{ fine: 'bg-ink', almost: 'bg-warning', full: 'bg-danger' }[state]"
                :style="{ width: `${Math.min(value.percent ?? 0, 100)}%`, minWidth: value.used > 0 ? '0.375rem' : 0 }"
            />
        </div>
        <p v-if="full && state !== 'fine'" class="text-muted leading-relaxed">{{ full }}</p>
    </div>
</template>
