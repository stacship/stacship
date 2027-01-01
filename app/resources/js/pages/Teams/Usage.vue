<script setup lang="ts">
import { Link } from '@inertiajs/vue3';

import AppCard from '@/components/AppCard.vue';
import AppTable from '@/components/AppTable.vue';
import UsageMeter from '@/components/UsageMeter.vue';
import PlanCard from '@/edition/PlanCard.vue';
import AppShell from '@/layouts/AppShell.vue';
import { bytes, seconds } from '@/lib/format';
import { projectUrl } from '@/lib/navigation';
import type { ProjectStatus, Team, TeamPlan, Used } from '@/types';

defineProps<{
    team: Team;
    plan: TeamPlan;
    total: Used;
    projects: {
        name: string;
        reference: string;
        status: ProjectStatus;
        database: Used;
        files: Used;
        computing: Used;
    }[];
}>();
</script>

<template>
    <AppShell title="Usage" description="What the team's projects use." :team="team">
        <div class="grid grid-cols-1 gap-6">
            <PlanCard v-if="plan.plan" :plan="plan" :projects="total" />
            <AppCard title="Projects">
                <AppTable
                    :columns="[
                        { key: 'name', label: 'Name' },
                        { key: 'database', label: 'Database' },
                        { key: 'files', label: 'Files', wide: true },
                        { key: 'computing', label: 'Computing this month', wide: true },
                    ]"
                    :rows="projects.map((project) => ({ ...project, id: project.reference }))"
                    empty="No projects yet"
                >
                    <template #name="{ row }">
                        <Link
                            :href="`${projectUrl(team, row.reference)}/usage`"
                            class="font-medium underline-offset-4 hover:underline"
                            >{{ row.name }}</Link
                        >
                        <!-- Their columns are only there on a computer. -->
                        <span
                            v-for="{ label, value } in [
                                { label: 'Files', value: row.files },
                                { label: 'Computing', value: row.computing },
                            ].filter(({ value }) => (value.percent ?? 0) >= 80)"
                            :key="label"
                            class="block sm:hidden"
                            :class="(value.percent ?? 0) >= 100 ? 'text-danger' : 'text-warning'"
                        >
                            {{ label }} {{ (value.percent ?? 0) >= 100 ? 'used up' : 'almost used up' }}
                        </span>
                    </template>
                    <template #database="{ row }">
                        <UsageMeter label="Database" hide-label :value="row.database" :format="bytes" />
                    </template>
                    <template #files="{ row }">
                        <UsageMeter label="Files" hide-label :value="row.files" :format="bytes" />
                    </template>
                    <template #computing="{ row }">
                        <UsageMeter label="Computing this month" hide-label :value="row.computing" :format="seconds" />
                    </template>
                </AppTable>
            </AppCard>
        </div>
    </AppShell>
</template>
