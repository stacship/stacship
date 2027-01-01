<script setup lang="ts">
import { computed } from 'vue';

import AppCard from '@/components/AppCard.vue';
import DailyChart from '@/components/DailyChart.vue';
import UsageMeter from '@/components/UsageMeter.vue';
import PlanNote from '@/edition/PlanNote.vue';
import AppShell from '@/layouts/AppShell.vue';
import { bytes, count, month, seconds } from '@/lib/format';
import { projectUrl } from '@/lib/navigation';
import type { Project, ProjectUsage, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project; usage: ProjectUsage }>();

const requests = computed(() =>
    props.usage.days.map(({ day, requests: value, refused_requests: refused }) => ({
        day,
        value,
        note: refused > 0 ? `${count(refused)} refused` : undefined,
    })),
);
const computing = computed(() => props.usage.days.map(({ day, computing: value }) => ({ day, value })));
</script>

<template>
    <AppShell title="Usage" :team="team" :project="project">
        <div class="grid grid-cols-1 gap-6">
            <AppCard title="Limits">
                <p v-if="usage.plan" class="text-muted -mt-3 mb-6 text-sm leading-relaxed">
                    <PlanNote :plan="usage" />
                </p>
                <div class="grid gap-x-8 gap-y-6 sm:grid-cols-3">
                    <UsageMeter
                        label="Database"
                        :value="usage.database"
                        :format="bytes"
                        full="Once it's full, nothing can be added or changed. Reading and deleting still work."
                    />
                    <UsageMeter
                        label="Files"
                        :value="usage.files"
                        :format="bytes"
                        full="Once it's full, there is no space for new files. Those that are there stay."
                    />
                    <UsageMeter
                        :label="`Agents computing in ${month(usage.month)}`"
                        :value="usage.computing"
                        :format="seconds"
                        full="Once it's used up, runs wait until next month. None is lost."
                    />
                </div>
            </AppCard>
            <AppCard
                title="Requests"
                :description="`With a key, to public files and to webhooks, in ${month(usage.month)}.`"
            >
                <dl class="mb-8 grid gap-6 text-sm sm:grid-cols-3">
                    <div>
                        <dt class="text-muted">Answered</dt>
                        <dd class="mt-1 text-lg font-medium tracking-tight tabular-nums">
                            {{ count(usage.requests.this_month) }}
                        </dd>
                    </div>
                    <div>
                        <dt class="text-muted">Refused</dt>
                        <dd class="mt-1 text-lg font-medium tracking-tight tabular-nums">
                            {{ count(usage.requests.refused) }}
                        </dd>
                        <dd v-if="usage.requests.limit_a_second !== null" class="text-muted mt-1">
                            Above {{ count(usage.requests.limit_a_second) }} in one second
                        </dd>
                    </div>
                    <div>
                        <dt class="text-muted">Emails to users</dt>
                        <dd class="mt-1 text-lg font-medium tracking-tight tabular-nums">{{ count(usage.emails) }}</dd>
                    </div>
                </dl>
                <DailyChart title="Requests a day" :days="requests" :format="count" />
            </AppCard>
            <AppCard
                title="Computing"
                description="Only while an agent's own code works. Waiting for a model, the database or an approval costs nothing."
            >
                <DailyChart title="Computing a day" :days="computing" :format="seconds" :unit="60" />
            </AppCard>
            <p class="text-muted text-sm leading-relaxed">
                Days are in UTC, and counts are up to some seconds old.
                <a :href="`${projectUrl(team, project.reference)}/agents`" class="text-ink underline underline-offset-4"
                    >What agents spent on models</a
                >
                is on their page.
            </p>
        </div>
    </AppShell>
</template>
