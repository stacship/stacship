<script setup lang="ts">
import { router, useForm } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppInput from '@/components/AppInput.vue';
import AppTable from '@/components/AppTable.vue';
import ConfirmDelete from '@/components/ConfirmDelete.vue';
import AppShell from '@/layouts/AppShell.vue';

type Login = { id: number; name: string; created_at: string; last_used_at: string | null; expires_at: string | null };

const props = defineProps<{
    code: string;
    waiting: { name: string; code: string } | null;
    days: number;
    logins: Login[];
}>();

const form = useForm({ code: props.code });

function decide(approve: boolean) {
    form.transform(() => ({ code: props.waiting?.code, approve })).post('/cli');
}

const date = (value: string) => new Date(value).toLocaleDateString(undefined, { dateStyle: 'medium' });
</script>

<template>
    <AppShell title="Command line">
        <div class="grid grid-cols-1 gap-6">
            <AppCard
                v-if="waiting"
                :title="`Sign in ${waiting.name}?`"
                description="Only approve this if you or your coding agent just ran stacship login, and the terminal shows the same code."
            >
                <p
                    class="border-line bg-surface rounded-[10px] border py-5 text-center font-mono text-3xl tracking-widest"
                >
                    {{ waiting.code }}
                </p>
                <p class="text-muted mt-4 text-sm">
                    For {{ days }} days it can do what you can do with projects: see them, create them, and create and
                    revoke their keys. Approving deploys and deleting projects stay here in the dashboard.
                </p>
                <div class="mt-5 flex gap-3">
                    <AppButton :disabled="form.processing" @click="decide(true)">Approve</AppButton>
                    <AppButton variant="secondary" :disabled="form.processing" @click="decide(false)">Deny</AppButton>
                </div>
                <p v-if="form.errors.code" role="alert" class="text-danger mt-3 text-sm">{{ form.errors.code }}</p>
            </AppCard>
            <AppCard
                v-else
                title="Sign in a command line"
                description="Run stacship login, and enter the code it shows."
            >
                <form
                    class="flex flex-wrap items-end gap-3"
                    @submit.prevent="router.get('/cli', { code: form.code }, { preserveState: false })"
                >
                    <AppInput
                        v-model="form.code"
                        label="Code"
                        required
                        maxlength="20"
                        autocomplete="off"
                        class="min-w-0 flex-1 basis-56"
                        :error="code ? 'No command line is waiting with this code. It may have expired.' : undefined"
                    />
                    <AppButton type="submit" variant="secondary">Continue</AppButton>
                </form>
            </AppCard>

            <AppCard title="Signed in">
                <AppTable
                    :columns="[
                        { key: 'name', label: 'Name' },
                        { key: 'created_at', label: 'Since' },
                        { key: 'last_used_at', label: 'Last used' },
                        { key: 'expires_at', label: 'Until' },
                        { key: 'actions', label: '' },
                    ]"
                    :rows="logins"
                    empty="No command line is signed in."
                >
                    <template #name="{ row }"><span class="font-medium">{{ row.name }}</span></template>
                    <template #created_at="{ row }">{{ date(row.created_at) }}</template>
                    <template #last_used_at="{ row }">{{
                        row.last_used_at ? date(row.last_used_at) : 'Never'
                    }}</template>
                    <template #expires_at="{ row }">{{ row.expires_at ? date(row.expires_at) : 'Never' }}</template>
                    <template #actions="{ row }">
                        <div class="text-right">
                            <ConfirmDelete :title="`Sign out ${row.name}?`" action="Sign out" :url="`/cli/${row.id}`">
                                <template #trigger="{ show }">
                                    <AppButton variant="danger" size="sm" @click="show">Sign out</AppButton>
                                </template>
                                It can't manage your projects any more. Project keys that it created keep working until
                                you revoke them.
                            </ConfirmDelete>
                        </div>
                    </template>
                </AppTable>
            </AppCard>
        </div>
    </AppShell>
</template>
