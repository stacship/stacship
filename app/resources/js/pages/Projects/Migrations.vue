<script setup lang="ts">
import { useForm, usePage } from '@inertiajs/vue3';
import { computed } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppTable from '@/components/AppTable.vue';
import AppShell from '@/layouts/AppShell.vue';
import type { AppliedFile, Deploy, Project, Team } from '@/types';

const props = defineProps<{
    team: Team;
    project: Project;
    applied: AppliedFile[];
    waiting: Deploy | null;
    decided: Deploy[];
}>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}/deploys`;
const form = useForm({});
const error = computed(() => usePage().props.errors?.deploy);

const decide = (decision: 'approve' | 'reject') =>
    form.post(`${url}/${props.waiting?.id}/${decision}`, { preserveScroll: true });

/** The new files with their SQL, so it can be read before it's approved. */
const newFiles = computed(() => {
    const { plan, files } = props.waiting ?? {};
    return (plan?.files ?? []).flatMap((path) => {
        const [folder, name] = path.split(/\/(.*)/) as ['migrations' | 'policies', string];
        const sql = files?.[folder]?.[name];
        return sql === undefined ? [] : [{ path, sql }];
    });
});
const time = (value: string) => new Date(value).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
</script>

<template>
    <AppShell
        title="Migrations"
        description="What stacship deploy has applied to this project's database."
        :team="team"
        :project="project"
    >
        <div class="grid grid-cols-1 gap-6">
            <AppCard
                v-if="waiting"
                title="A deploy is waiting for approval"
                :description="`Sent with the key ${waiting.key_name}, ${time(waiting.created_at)}. Nothing has changed yet.`"
            >
                <div class="grid grid-cols-1 gap-5 text-sm">
                    <ul class="bg-danger-soft text-danger grid gap-1 rounded-lg px-4 py-3 font-medium">
                        <li v-for="item in waiting.plan.needs_approval" :key="item">{{ item }}</li>
                    </ul>
                    <div v-if="waiting.plan.changes.length > 0">
                        <h3 class="font-medium">Other changes</h3>
                        <ul class="text-muted mt-1 grid gap-1">
                            <li v-for="item in waiting.plan.changes" :key="item">{{ item }}</li>
                        </ul>
                    </div>
                    <div v-if="waiting.plan.notes.length > 0">
                        <h3 class="font-medium">Good to know</h3>
                        <ul class="text-muted mt-1 grid gap-1">
                            <li v-for="item in waiting.plan.notes" :key="item">{{ item }}</li>
                        </ul>
                    </div>
                    <details v-for="file in newFiles" :key="file.path" class="min-w-0">
                        <summary class="cursor-pointer font-mono break-all">{{ file.path }}</summary>
                        <pre class="border-line bg-surface mt-2 max-h-96 overflow-auto rounded-[10px] border p-3">{{
                            file.sql
                        }}</pre>
                    </details>
                    <p v-if="error" role="alert" class="text-danger">{{ error }}</p>
                    <div v-if="team.can_manage" class="flex flex-wrap gap-2">
                        <AppButton variant="danger" :disabled="form.processing" @click="decide('approve')">
                            Approve and apply
                        </AppButton>
                        <AppButton variant="secondary" :disabled="form.processing" @click="decide('reject')">
                            Reject
                        </AppButton>
                    </div>
                    <p v-else class="text-muted">An owner or admin of this team can approve it.</p>
                </div>
            </AppCard>

            <AppCard title="Applied files">
                <AppTable
                    :columns="[
                        { key: 'path', label: 'File' },
                        { key: 'applied_at', label: 'Applied' },
                    ]"
                    :rows="applied.map((file) => ({ ...file, id: file.path }))"
                    empty="Nothing yet. Run stacship deploy in your project's folder."
                >
                    <template #path="{ row }">
                        <span class="font-mono break-all">{{ row.path }}</span>
                    </template>
                    <template #applied_at="{ row }">
                        <span class="whitespace-nowrap">{{ time(row.applied_at) }}</span>
                    </template>
                </AppTable>
            </AppCard>

            <AppCard v-if="decided.length > 0" title="Approvals">
                <AppTable
                    :columns="[
                        { key: 'plan', label: 'Asked for' },
                        { key: 'status', label: 'Decision' },
                        { key: 'decided_by', label: 'By' },
                    ]"
                    :rows="decided"
                >
                    <template #plan="{ row }">
                        <p v-for="item in row.plan.needs_approval" :key="item">{{ item }}</p>
                    </template>
                    <template #status="{ row }">
                        <AppBadge :tone="row.status === 'approved' ? 'success' : 'neutral'">
                            {{ row.status === 'approved' ? 'Approved' : 'Rejected' }}
                        </AppBadge>
                    </template>
                    <template #decided_by="{ row }">
                        <p class="break-all">{{ row.decided_by }}</p>
                        <p class="text-muted whitespace-nowrap">{{ time(row.updated_at) }}</p>
                    </template>
                </AppTable>
            </AppCard>
        </div>
    </AppShell>
</template>
