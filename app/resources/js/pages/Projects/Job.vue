<script setup lang="ts">
import { Link, useForm } from '@inertiajs/vue3';
import { computed } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import JobStatusBadge from '@/components/JobStatusBadge.vue';
import JsonView from '@/components/JsonView.vue';
import { usePollWhile } from '@/composables/usePollWhile';
import AppShell from '@/layouts/AppShell.vue';
import { duration, time } from '@/lib/format';
import { startedBy } from '@/lib/jobs';
import type { JobDetails, Project, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project; job: JobDetails }>();

const project = `/teams/${props.team.slug}/projects/${props.project.reference}`;
const url = `${project}/jobs/${props.job.id}`;
const outcomes = {
    succeeded: { tone: 'success', label: 'Done' },
    failed: { tone: 'danger', label: 'Failed' },
    timed_out: { tone: 'danger', label: 'No answer in time' },
    lease_expired: { tone: 'danger', label: 'Nobody reported back' },
} as const;

const form = useForm<{ job?: string }>({});
const act = (action: 'cancel' | 'retry') => form.post(`${url}/${action}`, { preserveScroll: true });

const facts = computed(() => [
    { label: 'Queued', value: time(props.job.created_at) },
    { label: 'Started by', value: startedBy(props.job.started_by) },
    ...(props.job.status === 'queued' ? [{ label: 'Next attempt', value: `From ${time(props.job.run_at)}` }] : []),
    ...(props.job.finished_at ? [{ label: 'Ended', value: time(props.job.finished_at) }] : []),
    ...(props.job.user_id ? [{ label: 'For the user', value: props.job.user_id }] : []),
    ...(props.job.priority === 0 ? [] : [{ label: 'Priority', value: String(props.job.priority) }]),
    { label: 'Attempts', value: `${props.job.attempts} of ${props.job.max_attempts}` },
]);
const from = computed(() => (props.job.started_by.kind === 'run' ? props.job.started_by.name : null));

usePollWhile(() => ['queued', 'running'].includes(props.job.status), ['job']);
</script>

<template>
    <AppShell
        :title="job.name"
        code
        :team="team"
        :project="props.project"
        :back="{ label: 'All jobs', href: `${project}/jobs` }"
    >
        <template #status>
            <span role="status"><JobStatusBadge :status="job.status" /></span>
        </template>
        <template v-if="team.can_manage && ['queued', 'dead'].includes(job.status)" #actions>
            <AppButton
                v-if="job.status === 'queued'"
                variant="secondary"
                :disabled="form.processing"
                @click="act('cancel')"
            >
                Cancel job
            </AppButton>
            <AppButton v-else variant="secondary" :disabled="form.processing" @click="act('retry')">
                Try again
            </AppButton>
        </template>
        <p v-if="form.errors.job" role="alert" class="text-danger mb-6 text-sm">{{ form.errors.job }}</p>

        <div class="grid grid-cols-1 items-start gap-6 lg:grid-cols-[1fr_20rem]">
            <div class="grid min-w-0 gap-6">
                <AppCard v-if="job.run" title="It started a run">
                    <template #actions>
                        <AppButton :href="`${project}/runs/${job.run}`" variant="secondary" size="sm">
                            Show run
                        </AppButton>
                    </template>
                    <p class="text-muted text-sm">
                        The job is done with that. Whether the agent finished its work is on the run's page.
                    </p>
                </AppCard>
                <AppCard title="Attempts">
                    <ol class="divide-line -my-3 divide-y text-sm">
                        <li v-for="attempt in job.tries" :key="attempt.attempt" class="py-3">
                            <div class="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
                                <span class="flex items-center gap-3">
                                    <span class="tabular-nums">{{ attempt.attempt }}</span>
                                    <AppBadge v-if="attempt.outcome" :tone="outcomes[attempt.outcome].tone">
                                        {{ outcomes[attempt.outcome].label }}
                                    </AppBadge>
                                    <AppBadge v-else tone="running">Running</AppBadge>
                                </span>
                                <span class="text-muted">
                                    {{ time(attempt.started_at) }}
                                    <template v-if="attempt.finished_at">
                                        · {{ duration(attempt.started_at, attempt.finished_at) }}
                                    </template>
                                </span>
                            </div>
                            <p v-if="attempt.error" class="text-danger mt-2 wrap-anywhere whitespace-pre-wrap">
                                {{ attempt.error }}
                            </p>
                        </li>
                        <li v-if="job.tries.length === 0" class="text-muted py-3">
                            {{ job.status === 'cancelled' ? 'It was cancelled before the first one.' : 'None yet.' }}
                        </li>
                    </ol>
                </AppCard>
                <AppCard title="Input"><JsonView :value="job.input" /></AppCard>
            </div>
            <div class="grid min-w-0 gap-6">
                <AppCard v-if="job.status === 'succeeded' && !job.run" title="Result">
                    <JsonView :value="job.result" />
                </AppCard>
                <AppCard title="Details">
                    <dl class="grid gap-3 text-sm">
                        <div v-for="fact in facts" :key="fact.label">
                            <dt class="text-muted">{{ fact.label }}</dt>
                            <dd class="wrap-anywhere">{{ fact.value }}</dd>
                        </div>
                    </dl>
                    <AppButton v-if="from" :href="`${project}/runs/${from}`" variant="secondary" size="sm" class="mt-4">
                        Show that agent's run
                    </AppButton>
                </AppCard>
            </div>
        </div>
    </AppShell>
</template>
