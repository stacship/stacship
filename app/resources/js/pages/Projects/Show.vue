<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';
import { computed } from 'vue';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppInput from '@/components/AppInput.vue';
import ConfirmDelete from '@/components/ConfirmDelete.vue';
import CopyText from '@/components/CopyText.vue';
import ProjectStatusBadge from '@/components/ProjectStatusBadge.vue';
import { usePollWhile } from '@/composables/usePollWhile';
import AppShell from '@/layouts/AppShell.vue';
import { space, time } from '@/lib/format';
import type { Project, Space, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project; storage: Space; removed_at: string | null }>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}`;
const form = useForm({ name: props.project.name });
const retry = useForm({});
const bringBack = useForm({});
const facts = computed(() => [
    { label: 'Database', value: '' },
    { label: 'Files', value: space(props.storage) },
    {
        label: 'Created',
        value: new Date(props.project.created_at).toLocaleDateString(undefined, { dateStyle: 'medium' }),
    },
    { label: 'Reference', value: props.project.reference },
]);

usePollWhile(() => ['provisioning', 'restoring'].includes(props.project.status), ['project']);
</script>

<template>
    <AppShell :title="project.name" :team="team" :project="project">
        <div class="grid grid-cols-1 gap-6">
            <AppCard v-if="project.status === 'failed'" title="The database couldn't be set up">
                <p class="text-muted text-sm leading-relaxed">
                    StacShip tried a few times without success. Trying again is safe.
                    {{ team.can_manage ? '' : 'An owner or admin of this team can try again.' }}
                </p>
                <form v-if="team.can_manage" class="mt-4" @submit.prevent="retry.post(`${url}/provision`)">
                    <AppButton type="submit" :disabled="retry.processing">Try again</AppButton>
                </form>
            </AppCard>
            <AppCard v-if="removed_at && project.status === 'deleted'" title="This project is deleted">
                <p class="text-muted max-w-[65ch] text-sm leading-relaxed">
                    Nothing in it runs any more, and its keys don't work. Everything in it is kept until
                    {{ time(removed_at) }}. After that it's removed for good, with its backups.
                    {{ team.can_manage ? '' : 'Until then, an owner or admin of this team can bring it back.' }}
                </p>
                <div v-if="team.can_manage" class="mt-4 flex flex-wrap gap-2">
                    <AppButton :disabled="bringBack.processing" @click="bringBack.put(`${url}/deletion`)">
                        Bring it back
                    </AppButton>
                    <ConfirmDelete
                        :title="`Remove ${project.name} for good?`"
                        action="Remove for good"
                        :url="`${url}/deletion`"
                        :type-to-confirm="project.name"
                        ask-password
                    >
                        This removes its database, its files and its backups now, and can't be undone.
                    </ConfirmDelete>
                </div>
            </AppCard>
            <AppCard v-if="project.status === 'restoring'" title="A backup is being put in place">
                <p class="text-muted text-sm leading-relaxed">
                    That takes seconds. Requests get an answer that says to try again in a moment.
                </p>
            </AppCard>
            <AppCard v-if="project.status === 'deletion_failed'" title="The project couldn't be deleted">
                <p class="text-muted text-sm leading-relaxed">
                    Some of its data may already be gone, so it can't be used anymore.
                    {{
                        team.can_manage
                            ? 'Delete it again below.'
                            : 'An owner or admin of this team can delete it again.'
                    }}
                </p>
            </AppCard>
            <AppCard v-if="storage.almost_full" title="The storage is almost full">
                <p class="text-muted text-sm leading-relaxed">
                    The project's files take {{ storage.used }} of {{ storage.limit }}. Once that's full, the app can't
                    take new files. Everything that's there stays. Deleting files that aren't needed any more makes
                    space.
                </p>
            </AppCard>
            <dl
                class="border-line bg-line grid gap-px overflow-hidden rounded-xl border text-sm sm:grid-cols-2 lg:grid-cols-4"
            >
                <div v-for="fact in facts" :key="fact.label" class="bg-raised p-5">
                    <dt class="text-muted">{{ fact.label }}</dt>
                    <dd class="mt-2 text-lg font-medium tracking-tight wrap-anywhere">
                        <ProjectStatusBadge v-if="fact.label === 'Database'" :status="project.status" />
                        <template v-else>{{ fact.value }}</template>
                    </dd>
                </div>
            </dl>
            <AppCard
                v-if="team.can_manage && project.status === 'ready'"
                title="Connect your app's folder"
                description="Run this in its repository. It adds what you and your coding agent need to deploy from there."
            >
                <CopyText what="command" :text="`stacship init --project ${project.reference}`" variant="secondary" />
            </AppCard>
            <AppCard v-if="team.can_manage && project.status !== 'deleted'" title="Settings">
                <form class="flex max-w-md flex-wrap items-end gap-3" @submit.prevent="form.put(url)">
                    <AppInput
                        v-model="form.name"
                        label="Project name"
                        required
                        maxlength="100"
                        :error="form.errors.name"
                    />
                    <AppButton type="submit" variant="secondary" :disabled="form.processing">Rename</AppButton>
                </form>
                <div
                    v-if="!['provisioning', 'restoring', 'deleting'].includes(project.status)"
                    class="border-line mt-6 flex flex-wrap items-center justify-between gap-4 border-t pt-6 text-sm"
                >
                    <div>
                        <p class="font-medium">Delete this project</p>
                        <p class="text-muted mt-1">
                            {{
                                project.status === 'ready'
                                    ? 'It stops at once, and can be brought back for 7 days.'
                                    : 'Its database and its files go with it.'
                            }}
                        </p>
                    </div>
                    <ConfirmDelete
                        :title="`Delete ${project.name}?`"
                        action="Delete project"
                        :url="url"
                        :type-to-confirm="project.name"
                        ask-password
                    >
                        <template v-if="project.status === 'ready'">
                            Its keys and agents stop at once. You can bring it back for 7 days. After that its database,
                            its files and its backups are removed for good.
                        </template>
                        <template v-else>
                            This removes its database and its files with everything in them, and can't be undone.
                        </template>
                    </ConfirmDelete>
                </div>
            </AppCard>
        </div>
    </AppShell>
</template>
