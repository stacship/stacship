<script setup lang="ts">
import { useForm, usePage } from '@inertiajs/vue3';
import { computed, watch } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppInput from '@/components/AppInput.vue';
import AppSelect from '@/components/AppSelect.vue';
import AppTable from '@/components/AppTable.vue';
import ConfirmDelete from '@/components/ConfirmDelete.vue';
import ShownOnce from '@/components/ShownOnce.vue';
import AppShell from '@/layouts/AppShell.vue';
import type { ApiKey, KeyKind, Project, Scope, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project; keys: ApiKey[] }>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}/keys`;
const kinds: Record<KeyKind, { label: string; description: string }> = {
    public: {
        label: 'Public',
        description: 'Safe in apps and browsers. It only reaches rows and files that your policies allow.',
    },
    secret: {
        label: 'Secret',
        description: 'For servers and coding agents only. It skips policies and reaches every row and file.',
    },
};
const scopes: Record<Scope, string> = {
    'data:read': 'Read data',
    'data:write': 'Change data',
    'storage:read': 'Read files',
    'storage:write': 'Add, replace and delete files',
    'agents:run': 'Run agents',
    deploy: 'Deploy tables, policies and agents',
    'agents:approve': 'Approve what agents ask',
    'auth:users': 'Manage the app’s users',
    'jobs:read': 'See jobs and schedules',
    'jobs:write': 'Queue, cancel and retry jobs, and pause schedules',
    'jobs:work': 'Do jobs, as a worker or server',
};
const lifetimes = [
    { value: '', label: 'Never' },
    { value: '30', label: 'In 30 days' },
    { value: '90', label: 'In 90 days' },
    { value: '365', label: 'In a year' },
];

const form = useForm<{ name: string; kind: KeyKind; scopes: Scope[]; days: string }>({
    name: '',
    kind: 'public',
    scopes: ['data:read', 'data:write'],
    days: '',
}).transform((data) => ({ ...data, days: data.days === '' ? null : Number(data.days) }));

const onlySecret: Scope[] = ['deploy', 'agents:approve', 'auth:users', 'jobs:read', 'jobs:write', 'jobs:work'];
const allowed = computed(() =>
    (Object.keys(scopes) as Scope[]).filter((scope) => form.kind === 'secret' || !onlySecret.includes(scope)),
);
// A tick from before the kind was changed mustn't be sent...
watch(
    () => form.kind,
    () => (form.scopes = form.scopes.filter((scope) => allowed.value.includes(scope))),
);

const newKey = computed(() => usePage().flash.new_key);

const date = (value: string) => new Date(value).toLocaleDateString(undefined, { dateStyle: 'medium' });
const hasExpired = (key: ApiKey) => key.expires_at !== null && new Date(key.expires_at) <= new Date();
</script>

<template>
    <AppShell title="API keys" :team="team" :project="project">
        <div class="grid grid-cols-1 gap-6">
            <ShownOnce
                v-if="newKey"
                :title="`Copy ${newKey.name} now`"
                description="StacShip only keeps a hash of it, so it can't be shown again."
                what="key"
                :text="newKey.plain"
            />

            <AppCard v-if="team.can_manage" title="New key">
                <form
                    class="grid gap-5"
                    @submit.prevent="form.post(url, { preserveScroll: false, onSuccess: () => form.reset() })"
                >
                    <div class="grid gap-3 sm:grid-cols-[1fr_9rem_9rem]">
                        <AppInput
                            v-model="form.name"
                            label="Name"
                            required
                            maxlength="100"
                            autocomplete="off"
                            :error="form.errors.name"
                        />
                        <AppSelect
                            v-model="form.kind"
                            label="Kind"
                            :options="[
                                { value: 'public', label: kinds.public.label },
                                { value: 'secret', label: kinds.secret.label },
                            ]"
                            :error="form.errors.kind"
                        />
                        <AppSelect v-model="form.days" label="Expires" :options="lifetimes" :error="form.errors.days" />
                    </div>
                    <p class="text-muted -mt-2 text-sm">{{ kinds[form.kind].description }}</p>
                    <fieldset>
                        <legend class="text-sm font-medium">It may</legend>
                        <div class="mt-2 flex flex-wrap gap-x-6 gap-y-2">
                            <label v-for="scope in allowed" :key="scope" class="flex items-center gap-2 text-sm">
                                <input v-model="form.scopes" type="checkbox" :value="scope" class="accent-ink size-4" />
                                {{ scopes[scope] }}
                            </label>
                        </div>
                        <p v-if="form.errors.scopes" role="alert" class="text-danger mt-2 text-sm">
                            {{ form.errors.scopes }}
                        </p>
                    </fieldset>
                    <AppButton type="submit" class="justify-self-start" :disabled="form.processing">
                        Create key
                    </AppButton>
                </form>
            </AppCard>

            <AppCard title="Keys">
                <AppTable
                    :columns="[
                        { key: 'name', label: 'Name' },
                        { key: 'scopes', label: 'It may' },
                        { key: 'last_used_at', label: 'Last used' },
                        { key: 'expires_at', label: 'Expires' },
                        { key: 'actions', label: '' },
                    ]"
                    :rows="keys"
                    empty="No keys yet. Apps and coding agents need one to use this project."
                >
                    <template #name="{ row }">
                        <p class="font-medium">
                            {{ row.name }}
                            <AppBadge v-if="hasExpired(row)" tone="warning" class="ml-1">Expired</AppBadge>
                        </p>
                        <p class="text-muted font-mono whitespace-nowrap">stacship_{{ row.kind }}_…{{ row.ending }}</p>
                    </template>
                    <template #scopes="{ row }">
                        <span>{{ row.scopes.map((scope) => scopes[scope]).join(', ') }}</span>
                    </template>
                    <template #last_used_at="{ row }">
                        <span class="whitespace-nowrap">{{ row.last_used_at ? date(row.last_used_at) : 'Never' }}</span>
                    </template>
                    <template #expires_at="{ row }">
                        <span class="whitespace-nowrap">{{ row.expires_at ? date(row.expires_at) : 'Never' }}</span>
                    </template>
                    <template #actions="{ row }">
                        <div v-if="team.can_manage" class="text-right">
                            <ConfirmDelete :title="`Revoke ${row.name}?`" action="Revoke key" :url="`${url}/${row.id}`">
                                <template #trigger="{ show }">
                                    <AppButton variant="danger" size="sm" @click="show">Revoke</AppButton>
                                </template>
                                Everything that uses it stops working at once, and it can't be turned back on.
                            </ConfirmDelete>
                        </div>
                    </template>
                </AppTable>
            </AppCard>
        </div>
    </AppShell>
</template>
