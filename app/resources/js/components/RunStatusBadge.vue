<script setup lang="ts">
import AppBadge from '@/components/AppBadge.vue';
import type { RunStatus } from '@/types';

defineProps<{ status: RunStatus; needsApproval?: boolean }>();

const badges = {
    pending: { tone: 'neutral', label: 'In line' },
    running: { tone: 'running', label: 'Running' },
    waiting: { tone: 'neutral', label: 'Waiting' },
    completed: { tone: 'success', label: 'Completed' },
    failed: { tone: 'danger', label: 'Failed' },
    cancelled: { tone: 'neutral', label: 'Cancelled' },
} as const;
</script>

<template>
    <AppBadge v-if="needsApproval" tone="warning">Needs approval</AppBadge>
    <AppBadge v-else :tone="badges[status].tone">{{ badges[status].label }}</AppBadge>
</template>
