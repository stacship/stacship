<script setup lang="ts">
import AppBadge from '@/components/AppBadge.vue';
import type { JobStatus } from '@/types';

defineProps<{ status: JobStatus }>();

const badges = {
    queued: { tone: 'neutral', label: 'In line' },
    running: { tone: 'running', label: 'Running' },
    succeeded: { tone: 'success', label: 'Done' },
    dead: { tone: 'danger', label: 'Dead' },
    cancelled: { tone: 'neutral', label: 'Cancelled' },
} as const;
</script>

<template>
    <AppBadge :tone="badges[status].tone">{{ badges[status].label }}</AppBadge>
</template>
