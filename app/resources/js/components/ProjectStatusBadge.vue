<script setup lang="ts">
import AppBadge from '@/components/AppBadge.vue';
import type { ProjectStatus } from '@/types';

defineProps<{ status: ProjectStatus }>();

const badges = {
    provisioning: { tone: 'running', label: 'Setting up' },
    ready: { tone: 'success', label: 'Ready' },
    failed: { tone: 'danger', label: 'Setup failed' },
    suspended: { tone: 'danger', label: 'Suspended' },
    restoring: { tone: 'running', label: 'Restoring' },
    deleted: { tone: 'danger', label: 'Deleted' },
    deleting: { tone: 'running', label: 'Deleting' },
    deletion_failed: { tone: 'danger', label: 'Deletion failed' },
} as const;
</script>

<template>
    <AppBadge :tone="badges[status].tone">{{ badges[status].label }}</AppBadge>
</template>
