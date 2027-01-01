<script setup lang="ts">
withDefaults(defineProps<{ tone?: 'neutral' | 'running' | 'success' | 'warning' | 'danger' }>(), { tone: 'neutral' });

const tones = {
    neutral: 'bg-surface text-muted',
    running: 'bg-surface text-ink',
    success: 'bg-success-soft text-success',
    warning: 'bg-warning-soft text-warning',
    danger: 'bg-danger-soft text-danger',
};
</script>

<template>
    <span
        class="inline-flex items-center gap-1.5 rounded-md px-2 py-0.5 text-sm font-medium whitespace-nowrap"
        :class="tones[tone]"
    >
        <span v-if="tone === 'running'" class="bg-accent ring-ink/20 size-2 rounded-full ring-1" aria-hidden="true" />
        <slot />
    </span>
</template>
