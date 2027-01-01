<script setup lang="ts">
import { Link, router } from '@inertiajs/vue3';
import { computed, ref } from 'vue';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppSelect from '@/components/AppSelect.vue';
import AppTable from '@/components/AppTable.vue';
import RunStatusBadge from '@/components/RunStatusBadge.vue';
import { usePollWhile } from '@/composables/usePollWhile';
import AppShell from '@/layouts/AppShell.vue';
import { duration, time } from '@/lib/format';
import type { Project, Run, RunStatus, Team, WaitingApproval } from '@/types';

const props = defineProps<{
    team: Team;
    project: Project;
    waiting: WaitingApproval[];
    filter: { agent: string | null; status: RunStatus | null; is_first_page: boolean };
    agents: string[];
    runs: Run[];
    has_more: boolean;
}>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}/runs`;
const agent = ref(props.filter.agent ?? '');
const status = ref<string>(props.filter.status ?? '');
const statuses = [
    { value: '', label: 'Any status' },
    { value: 'running', label: 'Running' },
    { value: 'pending', label: 'In line' },
    { value: 'waiting', label: 'Waiting' },
    { value: 'completed', label: 'Completed' },
    { value: 'failed', label: 'Failed' },
    { value: 'cancelled', label: 'Cancelled' },
];
// One that was removed from the project can still be in the address...
const agents = computed(() => [
    { value: '', label: 'Any agent' },
    ...[...new Set([...props.agents, ...(props.filter.agent ? [props.filter.agent] : [])])].map((name) => ({
        value: name,
        label: name,
    })),
]);
const page = (before?: string) => {
    const query = new URLSearchParams(
        Object.entries({ agent: agent.value, status: status.value, before: before ?? '' }).filter(([, value]) => value),
    ).toString();

    return query ? `${url}?${query}` : url;
};
const search = () => router.get(page(), {}, { preserveScroll: true });
const isFiltered = computed(() => props.filter.agent !== null || props.filter.status !== null);
const asking = computed(() => new Set(props.waiting.map(({ run }) => run)));

usePollWhile(
    () => props.runs.some((run) => ['pending', 'running'].includes(run.status)),
    ['runs', 'waiting', 'has_more'],
);
</script>

<template>
    <AppShell title="Runs" description="Details are kept for 30 days after a run ends." :team="team" :project="project">
        <div class="grid grid-cols-1 gap-6">
            <AppCard
                v-if="waiting.length > 0"
                title="Waiting for approval"
                description="These agents go on once someone decides."
                class="border-warning!"
            >
                <ul class="divide-line -my-3 divide-y text-sm">
                    <li
                        v-for="item in waiting"
                        :key="`${item.run} ${item.approval}`"
                        class="flex items-center justify-between gap-4 py-3"
                    >
                        <div class="min-w-0">
                            <p class="font-medium wrap-anywhere">{{ item.approval }}</p>
                            <p class="text-muted font-mono break-all">{{ item.agent }}</p>
                        </div>
                        <AppButton :href="`${url}/${item.run}`" variant="secondary" size="sm">Review</AppButton>
                    </li>
                </ul>
            </AppCard>

            <AppCard>
                <div class="mb-2 grid grid-cols-2 gap-3 sm:max-w-md">
                    <AppSelect
                        v-model="agent"
                        label="Agent"
                        hide-label
                        :options="agents"
                        @update:model-value="search"
                    />
                    <AppSelect
                        v-model="status"
                        label="Status"
                        hide-label
                        :options="statuses"
                        @update:model-value="search"
                    />
                </div>
                <AppTable
                    :columns="[
                        { key: 'agent', label: 'Agent' },
                        { key: 'status', label: 'Status' },
                        { key: 'created_at', label: 'Started', wide: true },
                        { key: 'took', label: 'Took', numeric: true, wide: true },
                    ]"
                    :rows="runs"
                    :empty="
                        isFiltered
                            ? 'No runs match.'
                            : 'No runs yet. Start an agent with POST /api/v1/agents/{name}/runs.'
                    "
                >
                    <template #agent="{ row }">
                        <Link :href="`${url}/${row.id}`" class="font-mono font-medium break-all hover:underline">
                            {{ row.agent }}
                        </Link>
                        <p class="text-muted sm:hidden">{{ time(row.created_at) }}</p>
                        <p v-if="row.finished_at" class="text-muted sm:hidden">
                            Took {{ duration(row.created_at, row.finished_at) }}
                        </p>
                    </template>
                    <template #created_at="{ row }">
                        <span class="text-muted whitespace-nowrap">{{ time(row.created_at) }}</span>
                    </template>
                    <template #status="{ row }">
                        <RunStatusBadge :status="row.status" :needs-approval="asking.has(row.id)" />
                    </template>
                    <template #took="{ row }">
                        <span class="whitespace-nowrap">
                            {{ row.finished_at ? duration(row.created_at, row.finished_at) : '' }}
                        </span>
                    </template>
                </AppTable>
                <div v-if="has_more || !filter.is_first_page" class="mt-4 flex justify-between gap-2">
                    <AppButton v-if="!props.filter.is_first_page" :href="page()" variant="secondary" size="sm">
                        Newest
                    </AppButton>
                    <AppButton
                        v-if="has_more"
                        :href="page(runs.at(-1)?.id)"
                        variant="secondary"
                        size="sm"
                        class="ml-auto"
                    >
                        Older
                    </AppButton>
                </div>
            </AppCard>
        </div>
    </AppShell>
</template>
