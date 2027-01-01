<script setup lang="ts">
import { router } from '@inertiajs/vue3';
import { computed } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppSelect from '@/components/AppSelect.vue';
import DataGrid from '@/components/DataGrid.vue';
import AppShell from '@/layouts/AppShell.vue';
import type { Project, Rows, TableSummary, Team } from '@/types';

const props = defineProps<{
    team: Team;
    project: Project;
    tables: TableSummary[];
    table: string | null;
    rows: Rows | null;
}>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}/tables`;
const shown = computed(() => props.tables.find((table) => table.name === props.table));

function show(table: string, page = 1) {
    router.get(url, page > 1 ? { table, page } : { table }, { preserveScroll: true });
}
</script>

<template>
    <AppShell title="Tables" :team="team" :project="project">
        <AppCard v-if="!shown || !rows" title="No tables yet">
            <p class="text-muted text-sm leading-relaxed">
                Add a migration to your project's <code class="font-mono">migrations</code> folder and run
                <code class="font-mono">stacship deploy</code>{{ team.can_manage ? ', or use the SQL editor' : '' }}.
            </p>
        </AppCard>
        <div v-else class="grid grid-cols-1 gap-4">
            <div class="flex flex-wrap items-end justify-between gap-3">
                <div class="w-full max-w-64">
                    <AppSelect
                        :model-value="shown.name"
                        label="Table"
                        :options="tables.map(({ name }) => ({ value: name, label: name }))"
                        @update:model-value="show($event as string)"
                    />
                </div>
                <AppBadge v-if="!shown.secured" tone="danger">Open to public keys</AppBadge>
                <AppBadge v-else-if="shown.policies === 0" tone="warning">No policies, secret keys only</AppBadge>
                <AppBadge v-else tone="success">
                    {{ shown.policies === 1 ? '1 policy' : `${shown.policies} policies` }}
                </AppBadge>
            </div>
            <DataGrid :columns="rows.columns" :rows="rows.rows" :label="`Rows of ${shown.name}`" />
            <div v-if="rows.page > 1 || rows.has_more" class="flex items-center justify-between gap-3">
                <p class="text-muted text-sm">Page {{ rows.page }}</p>
                <div class="flex gap-2">
                    <AppButton
                        variant="secondary"
                        size="sm"
                        :disabled="rows.page === 1"
                        @click="show(shown.name, rows.page - 1)"
                    >
                        Previous
                    </AppButton>
                    <AppButton
                        variant="secondary"
                        size="sm"
                        :disabled="!rows.has_more"
                        @click="show(shown.name, rows.page + 1)"
                    >
                        Next
                    </AppButton>
                </div>
            </div>
        </div>
    </AppShell>
</template>
