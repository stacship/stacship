<script setup lang="ts">
import { router, useForm } from '@inertiajs/vue3';
import { computed, reactive, ref, watch } from 'vue';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppDialog from '@/components/AppDialog.vue';
import ApprovalRequest from '@/components/ApprovalRequest.vue';
import JsonView from '@/components/JsonView.vue';
import RunStatusBadge from '@/components/RunStatusBadge.vue';
import RunTimeline from '@/components/RunTimeline.vue';
import { useRunEvents } from '@/composables/useRunEvents';
import AppShell from '@/layouts/AppShell.vue';
import { count, duration, money, time } from '@/lib/format';
import { add, type Entry } from '@/lib/timeline';
import type { Project, RunDetails, RunEvent, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project; run: RunDetails }>();

const runs = `/teams/${props.team.slug}/projects/${props.project.reference}/runs`;
const url = `${runs}/${props.run.id}`;
const hasEnded = computed(() => ['completed', 'failed', 'cancelled'].includes(props.run.status));
const waiting = computed(() => (hasEnded.value ? [] : props.run.approvals.filter(({ approved }) => approved === null)));

const entries = reactive<Entry[]>([]);
const used = reactive({ tokens: 0, cost: 0, hasUnknownCost: false });

/** Whether the event says something that the page's own data doesn't know yet. */
function isNews(event: RunEvent) {
    const approval = (name: string) => props.run.approvals.find((approval) => approval.name === name);
    switch (event.kind) {
        case 'status':
            return event.data.status !== props.run.status;
        case 'ended':
            // An earlier end of a run that was tried again is followed by its status...
            return !hasEnded.value;
        case 'approval_asked':
            return !approval(event.data.name);
        case 'approval_decided':
            return approval(event.data.name)?.approved === null;
        default:
            return false;
    }
}

let reload: number | undefined;
const { lost, connect } = useRunEvents(`${url}/events`, (event) => {
    add(entries, event);
    if (event.kind === 'model_answered') {
        used.tokens += event.data.input_tokens + event.data.output_tokens;
        used.cost += event.data.cost ?? 0;
        used.hasUnknownCost ||= event.data.cost === null;
    }
    if (isNews(event)) {
        clearTimeout(reload);
        reload = window.setTimeout(() => router.reload({ only: ['run'] }), 200);
    }
});
// Someone tried a failed run again...
watch(hasEnded, (ended) => ended || connect());

const isCancelling = ref(false);
const form = useForm<{ run?: string }>({});
const act = (action: 'cancel' | 'retry') =>
    form.post(`${url}/${action}`, { preserveScroll: true, onSuccess: () => (isCancelling.value = false) });

const facts = computed(() => [
    { label: 'Started', value: time(props.run.created_at) },
    ...(props.run.finished_at ? [{ label: 'Took', value: duration(props.run.created_at, props.run.finished_at) }] : []),
    { label: 'Started with', value: props.run.key_name },
    ...(props.run.user_id ? [{ label: 'For the user', value: props.run.user_id }] : []),
    {
        label: 'Can use',
        value: { service: 'Every row', user: 'What policies allow this user', public: 'What policies allow' }[
            props.run.as
        ],
    },
    { label: 'Version', value: String(props.run.version) },
    ...(used.tokens > 0
        ? [
              {
                  label: 'Models',
                  value: `${count(used.tokens)} tokens, ${used.hasUnknownCost ? 'unknown cost' : money(used.cost)}`,
              },
          ]
        : []),
]);
</script>

<template>
    <AppShell :title="run.agent" code :team="team" :project="project" :back="{ label: 'All runs', href: runs }">
        <template #status>
            <span role="status"><RunStatusBadge :status="run.status" :needs-approval="waiting.length > 0" /></span>
        </template>
        <template v-if="team.can_manage && (!hasEnded || run.status === 'failed')" #actions>
            <AppButton v-if="!hasEnded" variant="secondary" @click="isCancelling = true">Cancel run</AppButton>
            <AppButton v-else variant="secondary" :disabled="form.processing" @click="act('retry')">
                Try again
            </AppButton>
        </template>
        <p v-if="form.errors.run" role="alert" class="text-danger mb-6 text-sm">{{ form.errors.run }}</p>

        <div class="grid grid-cols-1 items-start gap-6 lg:grid-cols-[1fr_20rem]">
            <div class="grid min-w-0 gap-6">
                <ApprovalRequest
                    v-for="approval in waiting"
                    :key="approval.name"
                    :approval="approval"
                    :agent="run.agent"
                    :url="url"
                    :can-decide="team.can_manage"
                />
                <AppCard v-if="run.status === 'failed' && run.error" title="What went wrong">
                    <p class="text-danger text-sm wrap-anywhere whitespace-pre-wrap">{{ run.error }}</p>
                </AppCard>
                <AppCard title="What happened">
                    <RunTimeline :entries="entries" :has-ended="hasEnded" />
                    <p v-if="entries.length === 0" class="text-muted text-sm">
                        {{ hasEnded ? 'Nothing was recorded.' : 'Nothing yet. This page updates by itself.' }}
                    </p>
                    <p v-if="lost" role="alert" class="text-danger mt-4 text-sm">
                        The connection was lost. Trying again every few seconds.
                    </p>
                </AppCard>
            </div>
            <div class="grid min-w-0 gap-6">
                <AppCard v-if="run.status === 'completed'" title="Output"><JsonView :value="run.output" /></AppCard>
                <AppCard title="Details">
                    <dl class="grid gap-3.5 text-sm">
                        <div v-for="fact in facts" :key="fact.label">
                            <dt class="text-muted">{{ fact.label }}</dt>
                            <dd class="wrap-anywhere">{{ fact.value }}</dd>
                        </div>
                    </dl>
                </AppCard>
                <AppCard title="Input"><JsonView :value="run.input" /></AppCard>
            </div>
        </div>

        <AppDialog v-model:open="isCancelling" title="Cancel this run?">
            <div class="grid gap-5 text-sm">
                <p class="text-muted leading-relaxed">
                    It stops at once and can't go on later. What it already did, such as rows it saved, stays.
                </p>
                <div class="flex justify-end gap-2">
                    <AppButton variant="secondary" @click="isCancelling = false">Keep running</AppButton>
                    <AppButton variant="danger" :disabled="form.processing" @click="act('cancel')">
                        Cancel run
                    </AppButton>
                </div>
            </div>
        </AppDialog>
    </AppShell>
</template>
