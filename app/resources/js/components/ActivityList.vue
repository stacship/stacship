<script setup lang="ts">
import AppTable from '@/components/AppTable.vue';
import { time } from '@/lib/format';
import type { ActivityEntry } from '@/types';

/** `own` is for a person's own account, where nobody else does anything. */
const props = defineProps<{ entries: ActivityEntry[]; own?: boolean; empty: string }>();

const columns = [
    { key: 'summary', label: 'What' },
    ...(props.own ? [] : [{ key: 'actor', label: 'Who' }]),
    { key: 'ip', label: 'From', wide: true },
    { key: 'created_at', label: 'When', wide: true },
];

function via({ kind, via }: ActivityEntry['actor']) {
    if (kind === 'key') {
        return via ? `Key …${via}` : 'Key';
    }

    return via ? `Command line “${via}”` : null;
}
</script>

<template>
    <AppTable :columns="columns" :rows="entries" :empty="empty">
        <template #summary="{ row }">
            <p class="wrap-anywhere">{{ row.summary }}</p>
            <p v-if="row.project" class="text-muted wrap-anywhere">{{ row.project.name }}</p>
            <p class="text-muted sm:hidden">
                {{ time(row.created_at) }}<template v-if="row.ip"> from {{ row.ip }}</template>
            </p>
        </template>
        <template #actor="{ row }">
            <p class="font-medium wrap-anywhere">{{ row.actor.name }}</p>
            <p v-if="row.actor.email" class="text-muted wrap-anywhere">{{ row.actor.email }}</p>
            <p v-if="via(row.actor)" class="text-muted wrap-anywhere">{{ via(row.actor) }}</p>
        </template>
        <template #ip="{ row }">
            <span class="text-muted font-mono break-all">{{ row.ip }}</span>
        </template>
        <template #created_at="{ row }">
            <span class="text-muted whitespace-nowrap">{{ time(row.created_at) }}</span>
        </template>
    </AppTable>
</template>
