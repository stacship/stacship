<script setup lang="ts">
import { useForm, usePage } from '@inertiajs/vue3';
import { computed, ref } from 'vue';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppDialog from '@/components/AppDialog.vue';
import AppTable from '@/components/AppTable.vue';
import JobsNav from '@/components/JobsNav.vue';
import ShownOnce from '@/components/ShownOnce.vue';
import AppShell from '@/layouts/AppShell.vue';
import { time } from '@/lib/format';
import type { JobSettings, Project, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project; settings: JobSettings }>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}/jobs/settings`;
const newSecret = computed(() => usePage().flash.new_secret);
const isReplacing = ref(false);
const form = useForm({ at_once: false });
const events = { insert: 'added', update: 'changed', delete: 'deleted' };

function replaceSecret(atOnce: boolean) {
    form.at_once = atOnce;
    form.post(url, { onSuccess: () => (isReplacing.value = false) });
}
</script>

<template>
    <AppShell title="Jobs" :team="team" :project="project">
        <JobsNav :team="team" :project="project" />
        <div class="grid grid-cols-1 gap-6">
            <ShownOnce
                v-if="newSecret"
                title="Copy the signing secret now"
                description="Your server needs it as STACSHIP_JOB_SECRET. It can't be shown again."
                what="secret"
                :text="newSecret.plain"
            />

            <AppCard
                title="Jobs for your own code"
                description="Change these in [jobs] of stacship.toml, then run stacship deploy. Agents need no entry."
            >
                <AppTable
                    :columns="[
                        { key: 'name', label: 'Job' },
                        { key: 'timeout', label: 'Timeout', numeric: true, wide: true },
                        { key: 'attempts', label: 'Attempts', numeric: true, wide: true },
                        { key: 'at_once', label: 'At once', numeric: true, wide: true },
                    ]"
                    :rows="settings.jobs.map((job) => ({ ...job, id: job.name }))"
                    empty="None yet"
                >
                    <template #name="{ row }">
                        <p class="font-mono font-medium break-all">{{ row.name }}</p>
                        <p v-if="row.url" class="text-muted font-mono break-all">{{ row.url }}</p>
                        <p v-else class="text-muted">A worker of yours fetches it</p>
                        <p class="text-muted sm:hidden">
                            {{ row.timeout }} each, {{ row.attempts }} attempts<template v-if="row.at_once"
                                >, {{ row.at_once }} at once</template
                            >
                        </p>
                    </template>
                    <template #at_once="{ row }">{{ row.at_once ?? 'Any' }}</template>
                </AppTable>
            </AppCard>

            <AppCard title="Signing secret" description="It shows your server that a job comes from StacShip.">
                <p class="text-sm">
                    <template v-if="settings.old_secret_until">
                        The old one also works until {{ time(settings.old_secret_until) }}.
                    </template>
                    <template v-else-if="settings.has_secret">There is one. Nobody can read it again.</template>
                    <template v-else>There is none yet, so StacShip can't call your server.</template>
                </p>
                <template v-if="team.can_manage">
                    <AppButton v-if="settings.has_secret" variant="secondary" class="mt-4" @click="isReplacing = true">
                        Replace secret
                    </AppButton>
                    <AppButton
                        v-else
                        variant="secondary"
                        class="mt-4"
                        :disabled="form.processing"
                        @click="replaceSecret(false)"
                    >
                        Make a secret
                    </AppButton>
                </template>
            </AppCard>

            <AppCard
                title="Changes that start something"
                description="Change these in [changes] of stacship.toml, then run stacship deploy."
            >
                <ul class="divide-line -my-3 divide-y text-sm">
                    <li v-for="(change, name) in settings.changes" :key="name" class="py-3">
                        <p class="font-mono font-medium break-all">{{ name }}</p>
                        <p class="wrap-anywhere">
                            Starts <span class="font-mono">{{ change.starts }}</span> when
                            {{ change.table === 'storage.files' ? 'a file' : 'a row of' }}
                            <span v-if="change.table !== 'storage.files'" class="font-mono">{{ change.table }}</span>
                            is {{ change.on.map((event) => events[event]).join(' or ') }}
                        </p>
                        <p v-if="change.when" class="text-muted">
                            Only if <span class="font-mono wrap-anywhere">{{ change.when }}</span>
                        </p>
                    </li>
                    <li v-if="Object.keys(settings.changes).length === 0" class="text-muted py-3">None yet</li>
                </ul>
            </AppCard>

            <AppCard title="Tables that apps watch live" description="Change these in [live] of stacship.toml.">
                <p v-if="settings.live_tables.length > 0" class="font-mono text-sm wrap-anywhere">
                    {{ settings.live_tables.join(', ') }}
                </p>
                <p v-else class="text-muted text-sm">None yet</p>
            </AppCard>
        </div>

        <AppDialog v-model:open="isReplacing" title="Replace the signing secret?">
            <div class="text-muted grid gap-3 text-sm leading-relaxed">
                <p>Usually, both work for a day. Give your server the new one in that time.</p>
                <p>
                    If someone else may have the secret, stop it now. Your server refuses jobs until it has the new one,
                    and StacShip tries them again.
                </p>
            </div>
            <div class="mt-5 flex flex-wrap justify-end gap-2">
                <AppButton variant="secondary" @click="isReplacing = false">Cancel</AppButton>
                <AppButton variant="danger" :disabled="form.processing" @click="replaceSecret(true)">
                    Stop the old one now
                </AppButton>
                <AppButton :disabled="form.processing" @click="replaceSecret(false)">Keep both for a day</AppButton>
            </div>
        </AppDialog>
    </AppShell>
</template>
