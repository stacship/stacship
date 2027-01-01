<script setup lang="ts">
import { router } from '@inertiajs/vue3';
import { computed, ref } from 'vue';

import ActivityList from '@/components/ActivityList.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppSelect from '@/components/AppSelect.vue';
import AppShell from '@/layouts/AppShell.vue';
import type { ActivityEntry, Project, Team } from '@/types';

const props = defineProps<{
    team: Team;
    entries: ActivityEntry[];
    has_more: boolean;
    projects: Project[];
    kept_days: number;
    filter: { project: string | null; is_first_page: boolean };
}>();

const project = ref(props.filter.project ?? '');
// A project that was deleted can still be in the address...
const options = computed(() => [
    { value: '', label: 'Whole team' },
    ...props.projects.map(({ reference, name }) => ({ value: reference, label: name })),
    ...(props.filter.project && !props.projects.some(({ reference }) => reference === props.filter.project)
        ? [{ value: props.filter.project, label: props.entries[0]?.project?.name ?? props.filter.project }]
        : []),
]);
const page = (before?: number) => {
    const query = new URLSearchParams(
        Object.entries({ project: project.value, before: before?.toString() ?? '' }).filter(([, value]) => value),
    ).toString();
    const url = `/teams/${props.team.slug}/activity`;

    return query ? `${url}?${query}` : url;
};
</script>

<template>
    <AppShell
        title="Activity"
        :description="`Who changed what, in this team and its projects. Nobody can change an entry. Each is kept for ${kept_days === 365 ? 'a year' : `${kept_days} days`}.`"
        :team="team"
    >
        <AppCard>
            <div class="mb-2 sm:max-w-60">
                <AppSelect
                    v-model="project"
                    label="Project"
                    hide-label
                    :options="options"
                    @update:model-value="router.get(page(), {}, { preserveScroll: true })"
                />
            </div>
            <ActivityList :entries="entries" empty="Nothing here yet." />
            <div v-if="has_more || !filter.is_first_page" class="mt-4 flex justify-between gap-2">
                <AppButton v-if="!filter.is_first_page" :href="page()" variant="secondary" size="sm">Newest</AppButton>
                <AppButton
                    v-if="has_more"
                    :href="page(entries.at(-1)?.id)"
                    variant="secondary"
                    size="sm"
                    class="ml-auto"
                >
                    Older
                </AppButton>
            </div>
        </AppCard>
    </AppShell>
</template>
