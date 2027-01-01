<script setup lang="ts">
import { Link } from '@inertiajs/vue3';
import { defineAsyncComponent } from 'vue';

import AppButton from '@/components/AppButton.vue';
import ProjectStatusBadge from '@/components/ProjectStatusBadge.vue';
import { usePollWhile } from '@/composables/usePollWhile';
import AppShell from '@/layouts/AppShell.vue';
import type { Project, Team } from '@/types';

// Most teams have projects, and then nobody needs the drawing...
const LineFigure = defineAsyncComponent(() => import('@/components/LineFigure.vue'));

const props = defineProps<{ team: Team; projects: Project[] }>();

const created = (project: Project) =>
    new Date(project.created_at).toLocaleDateString(undefined, { dateStyle: 'medium' });

usePollWhile(
    () => props.projects.some((project) => ['provisioning', 'restoring', 'deleting'].includes(project.status)),
    ['projects'],
);
</script>

<template>
    <AppShell title="Projects" :team="team">
        <template v-if="team.can_manage && projects.length > 0" #actions>
            <AppButton :href="`/teams/${team.slug}/projects/create`">New project</AppButton>
        </template>
        <ul v-if="projects.length > 0" class="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
            <li v-for="project in projects" :key="project.id" class="min-w-0">
                <Link
                    :href="`/teams/${team.slug}/projects/${project.reference}`"
                    class="border-line bg-raised hover:border-muted/50 flex h-full min-h-40 flex-col justify-between gap-6 rounded-xl border p-5 transition-colors"
                >
                    <span>
                        <span class="block text-lg leading-snug font-medium tracking-tight wrap-anywhere">
                            {{ project.name }}
                        </span>
                        <span class="text-muted mt-1 block font-mono text-sm wrap-anywhere">{{
                            project.reference
                        }}</span>
                    </span>
                    <span class="flex flex-wrap items-center justify-between gap-x-3 gap-y-2 text-sm">
                        <span class="text-muted">Created {{ created(project) }}</span>
                        <ProjectStatusBadge :status="project.status" />
                    </span>
                </Link>
            </li>
        </ul>
        <div v-else class="border-line grid items-center gap-6 rounded-xl border p-6 md:grid-cols-[1fr_20rem] md:p-10">
            <div class="flex flex-col items-start gap-6">
                <p class="text-3xl leading-tight font-medium tracking-[-0.03em]">
                    No projects yet.
                    <span class="text-muted block">{{
                        team.suspended
                            ? 'Nobody can make one now.'
                            : team.can_manage
                              ? 'Make one for each app you build.'
                              : 'An admin of this team can make one.'
                    }}</span>
                </p>
                <AppButton v-if="team.can_manage" :href="`/teams/${team.slug}/projects/create`">New project</AppButton>
            </div>
            <LineFigure name="cabinet" class="max-md:order-first max-md:max-w-56" />
        </div>
    </AppShell>
</template>
