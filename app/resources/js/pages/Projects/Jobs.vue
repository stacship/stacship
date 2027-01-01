<script setup lang="ts">
import { Link, router } from '@inertiajs/vue3';
import { computed, ref } from 'vue';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppSelect from '@/components/AppSelect.vue';
import AppTable from '@/components/AppTable.vue';
import JobsNav from '@/components/JobsNav.vue';
import JobStatusBadge from '@/components/JobStatusBadge.vue';
import { usePollWhile } from '@/composables/usePollWhile';
import AppShell from '@/layouts/AppShell.vue';
import { time } from '@/lib/format';
import { startedBy } from '@/lib/jobs';
import type { Job, JobStatus, Project, Team } from '@/types';

const props = defineProps<{
    team: Team;
    project: Project;
    filter: { name: string | null; status: JobStatus | null; is_first_page: boolean };
    names: string[];
    jobs: Job[];
    has_more: boolean;
}>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}/jobs`;
const name = ref(props.filter.name ?? '');
const status = ref<string>(props.filter.status ?? '');
const statuses = [
    { value: '', label: 'Any status' },
    { value: 'queued', label: 'In line' },
    { value: 'running', label: 'Running' },
    { value: 'succeeded', label: 'Done' },
    { value: 'dead', label: 'Dead' },
    { value: 'cancelled', label: 'Cancelled' },
];
// One that was removed from the project can still be in the address...
const names = computed(() => [
    { value: '', label: 'Any job' },
    ...[...new Set([...props.names, ...(props.filter.name ? [props.filter.name] : [])])]
        .sort()
        .map((value) => ({ value, label: value })),
]);
const page = (before?: string) => {
    const query = new URLSearchParams(
        Object.entries({ name: name.value, status: status.value, before: before ?? '' }).filter(([, value]) => value),
    ).toString();

    return query ? `${url}?${query}` : url;
};
const search = () => router.get(page(), {}, { preserveScroll: true });
const isFiltered = computed(() => props.filter.name !== null || props.filter.status !== null);
const isLater = (job: Job) => job.status === 'queued' && new Date(job.run_at) > new Date();

usePollWhile(
    () => props.jobs.some((job) => job.status === 'running' || (job.status === 'queued' && !isLater(job))),
    ['jobs', 'has_more'],
);
</script>

<template>
    <AppShell
        title="Jobs"
        description="Work for agents, your server and your workers. Finished jobs are kept for 30 days."
        :team="team"
        :project="project"
    >
        <JobsNav :team="team" :project="project" />
        <AppCard>
            <div class="mb-2 grid grid-cols-2 gap-3 sm:max-w-md">
                <AppSelect v-model="name" label="Job" hide-label :options="names" @update:model-value="search" />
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
                    { key: 'name', label: 'Job' },
                    { key: 'status', label: 'Status' },
                    { key: 'created_at', label: 'Queued', wide: true },
                    { key: 'attempts', label: 'Attempts', numeric: true },
                ]"
                :rows="jobs"
                :empty="isFiltered ? 'No jobs match.' : 'No jobs yet. Queue one with stacship jobs start <name>.'"
            >
                <template #name="{ row }">
                    <Link :href="`${url}/${row.id}`" class="font-mono font-medium break-all hover:underline">
                        {{ row.name }}
                    </Link>
                    <p class="text-muted wrap-anywhere">{{ startedBy(row.started_by) }}</p>
                    <p class="text-muted sm:hidden">{{ time(row.created_at) }}</p>
                </template>
                <template #created_at="{ row }">
                    <span class="text-muted whitespace-nowrap">{{ time(row.created_at) }}</span>
                </template>
                <template #status="{ row }">
                    <JobStatusBadge :status="row.status" />
                    <p v-if="isLater(row)" class="text-muted mt-1">From {{ time(row.run_at) }}</p>
                </template>
                <template #attempts="{ row }">
                    <span class="whitespace-nowrap">{{ row.attempts }} of {{ row.max_attempts }}</span>
                </template>
            </AppTable>
            <div v-if="has_more || !filter.is_first_page" class="mt-4 flex justify-between gap-2">
                <AppButton v-if="!filter.is_first_page" :href="page()" variant="secondary" size="sm">Newest</AppButton>
                <AppButton v-if="has_more" :href="page(jobs.at(-1)?.id)" variant="secondary" size="sm" class="ml-auto">
                    Older
                </AppButton>
            </div>
        </AppCard>
    </AppShell>
</template>
