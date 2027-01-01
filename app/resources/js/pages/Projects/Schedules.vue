<script setup lang="ts">
import { Link, useForm } from '@inertiajs/vue3';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppTable from '@/components/AppTable.vue';
import JobsNav from '@/components/JobsNav.vue';
import AppShell from '@/layouts/AppShell.vue';
import { time } from '@/lib/format';
import type { Project, Schedule, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project; schedules: Schedule[] }>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}/jobs`;
const form = useForm<{ schedule?: string }>({});
const act = (name: string, action: 'pause' | 'resume') =>
    form.post(`${url}/schedules/${name}/${action}`, { preserveScroll: true });
</script>

<template>
    <AppShell
        title="Jobs"
        description="Change these in [schedules] of stacship.toml, then run stacship deploy. Times here are yours."
        :team="team"
        :project="project"
    >
        <JobsNav :team="team" :project="project" />
        <AppCard>
            <p v-if="form.errors.schedule" role="alert" class="text-danger mb-3 text-sm">{{ form.errors.schedule }}</p>
            <AppTable
                :columns="[
                    { key: 'name', label: 'Schedule' },
                    { key: 'next', label: 'Next' },
                    { key: 'last', label: 'Last', wide: true },
                    ...(team.can_manage ? [{ key: 'actions', label: '', numeric: true }] : []),
                ]"
                :rows="schedules.map((schedule) => ({ ...schedule, id: schedule.name }))"
                empty="No schedules yet. Add [schedules.daily-report] to stacship.toml."
            >
                <template #name="{ row }">
                    <p class="font-mono font-medium break-all">{{ row.name }}</p>
                    <p class="text-muted">Starts <span class="font-mono break-all">{{ row.starts }}</span></p>
                    <p class="text-muted">
                        <span class="font-mono whitespace-nowrap">{{ row.cron }}</span> {{ row.timezone }}
                    </p>
                    <p v-if="row.last_error" class="text-danger wrap-anywhere sm:hidden">{{ row.last_error }}</p>
                </template>
                <template #next="{ row }">
                    <template v-if="row.paused_at">
                        <AppBadge tone="warning">Paused</AppBadge>
                        <p class="text-muted mt-1 wrap-anywhere">By {{ row.paused_by }}, {{ time(row.paused_at) }}</p>
                    </template>
                    <template v-else>{{ row.next_at ? time(row.next_at) : 'Never' }}</template>
                </template>
                <template #last="{ row }">
                    <Link
                        v-if="row.last_job && !row.last_error"
                        :href="`${url}/${row.last_job}`"
                        class="underline underline-offset-4"
                    >
                        {{ row.last_at ? time(row.last_at) : 'Job' }}
                    </Link>
                    <template v-else>{{ row.last_at ? time(row.last_at) : 'Not yet' }}</template>
                    <p v-if="row.last_error" class="text-danger mt-1 wrap-anywhere">{{ row.last_error }}</p>
                </template>
                <template #actions="{ row }">
                    <AppButton
                        variant="secondary"
                        size="sm"
                        :disabled="form.processing"
                        :aria-label="`${row.paused_at ? 'Resume' : 'Pause'} ${row.name}`"
                        @click="act(row.name, row.paused_at ? 'resume' : 'pause')"
                    >
                        {{ row.paused_at ? 'Resume' : 'Pause' }}
                    </AppButton>
                </template>
            </AppTable>
        </AppCard>
    </AppShell>
</template>
