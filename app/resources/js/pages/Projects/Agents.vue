<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';
import { ref } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppDialog from '@/components/AppDialog.vue';
import AppTable from '@/components/AppTable.vue';
import ModelUsage from '@/components/ModelUsage.vue';
import AppShell from '@/layouts/AppShell.vue';
import type { Agent, AgentVersion, Project, Team, Usage } from '@/types';

const props = defineProps<{
    team: Team;
    project: Project;
    usage: Usage;
    agents: Agent[];
    versions: AgentVersion[];
}>();

const form = useForm({});
const chosen = ref<AgentVersion | null>(null);
const activate = () =>
    form.post(
        `/teams/${props.team.slug}/projects/${props.project.reference}/agent-versions/${chosen.value?.id}/activate`,
        { preserveScroll: true, onSuccess: () => (chosen.value = null) },
    );
const time = (value: string) => new Date(value).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
</script>

<template>
    <AppShell
        title="Agents"
        description="What new runs use. Agents come from agents/ in your project's folder."
        :team="team"
        :project="project"
    >
        <div class="grid grid-cols-1 gap-6">
            <AppCard>
                <AppTable
                    :columns="[
                        { key: 'name', label: 'Agent' },
                        { key: 'public', label: 'Can be started with' },
                    ]"
                    :rows="agents.map((agent) => ({ ...agent, id: agent.name }))"
                    empty="No agents yet. Add one to agents/ and run stacship deploy."
                >
                    <template #name="{ row }">
                        <p class="font-mono break-all">{{ row.name }}</p>
                        <p class="text-muted whitespace-pre-line">{{ row.description }}</p>
                    </template>
                    <template #public="{ row }">
                        <div class="flex flex-wrap gap-1.5">
                            <AppBadge :tone="row.public ? 'warning' : 'neutral'">
                                {{ row.public ? 'Any key' : row.signed_in ? 'Signed-in users' : 'Secret keys' }}
                            </AppBadge>
                            <AppBadge v-if="row.skips_policies" tone="warning">Skips policies</AppBadge>
                        </div>
                    </template>
                </AppTable>
            </AppCard>

            <ModelUsage
                v-if="agents.length > 0 || usage.models.length > 0"
                :usage="usage"
                :team="team"
                :project="project"
            />

            <AppCard
                v-if="versions.length > 0"
                title="Versions"
                description="Going back changes the agents only. Tables, policies and running agents stay as they are."
            >
                <AppTable
                    :columns="[
                        { key: 'number', label: 'Version' },
                        { key: 'deployed_at', label: 'Last deployed' },
                        { key: 'action', label: '' },
                    ]"
                    :rows="versions"
                >
                    <template #number="{ row }">
                        <p class="font-medium">{{ row.number }}</p>
                        <p class="text-muted font-mono break-all">{{ row.agents.join(', ') }}</p>
                    </template>
                    <template #deployed_at="{ row }">
                        <p class="whitespace-nowrap">{{ row.deployed_at ? time(row.deployed_at) : '' }}</p>
                        <p class="text-muted break-all">Sent with {{ row.key_name }}</p>
                    </template>
                    <template #action="{ row }">
                        <AppBadge v-if="row.active" tone="success">Active</AppBadge>
                        <AppButton v-else-if="team.can_manage" variant="secondary" @click="chosen = row">
                            Use this version
                        </AppButton>
                    </template>
                </AppTable>
            </AppCard>
        </div>

        <AppDialog
            :open="chosen !== null"
            :title="`Use version ${chosen?.number}?`"
            @update:open="(open) => open || (chosen = null)"
        >
            <div class="grid gap-5 text-sm">
                <p class="text-muted leading-relaxed">
                    New runs use {{ chosen?.agents.join(', ') }} from this version. Running agents finish on theirs.
                </p>
                <ul
                    v-if="chosen?.needs_approval.length"
                    class="bg-danger-soft text-danger grid gap-1 rounded-lg px-4 py-3 font-medium"
                >
                    <li v-for="item in chosen.needs_approval" :key="item">{{ item }}</li>
                </ul>
                <div class="flex justify-end gap-2">
                    <AppButton variant="secondary" @click="chosen = null">Cancel</AppButton>
                    <AppButton
                        :variant="chosen?.needs_approval.length ? 'danger' : 'primary'"
                        :disabled="form.processing"
                        @click="activate"
                    >
                        Use version {{ chosen?.number }}
                    </AppButton>
                </div>
            </div>
        </AppDialog>
    </AppShell>
</template>
