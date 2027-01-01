<script setup lang="ts">
import { router, useForm } from '@inertiajs/vue3';
import { computed, ref, watch } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppDialog from '@/components/AppDialog.vue';
import AppInput from '@/components/AppInput.vue';
import AppTable from '@/components/AppTable.vue';
import ConfirmDelete from '@/components/ConfirmDelete.vue';
import AppShell from '@/layouts/AppShell.vue';
import { count, time } from '@/lib/format';
import { providers, type AppUser, type Project, type Team } from '@/types';

const props = defineProps<{
    team: Team;
    project: Project;
    users: AppUser[];
    total: number;
    search: string | null;
    page: number;
    has_more: boolean;
}>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}/users`;
const search = ref(props.search ?? '');

function show(page = 1) {
    const query = { ...(search.value && { search: search.value }), ...(page > 1 && { page }) };
    router.get(url, query, { preserveScroll: true });
}

const signsInWith = (user: AppUser) =>
    [...(user.has_password ? ['Password'] : []), ...user.providers.map((name) => providers[name])].join(', ');

const added = useForm<{ email: string; role: string; user?: string }>({ email: '', role: '' });
const add = () => added.post(url, { preserveScroll: true, onSuccess: () => added.reset() });

const chosenId = ref<string | null>(null);
const chosen = computed(() => props.users.find(({ id }) => id === chosenId.value));
const role = useForm<{ role: string; user?: string }>({ role: '' });
const access = useForm<{ blocked: boolean; user?: string }>({ blocked: false });
watch(chosen, (user) => {
    role.clearErrors();
    access.clearErrors();
    role.role = user?.role ?? '';
});
const saveRole = () => role.put(`${url}/${chosenId.value}`, { preserveScroll: true, onSuccess: close });

function changeAccess(user: AppUser) {
    access.blocked = !user.blocked;
    access.put(`${url}/${user.id}`, { preserveScroll: true, onSuccess: close });
}

function close() {
    chosenId.value = null;
}
</script>

<template>
    <AppShell title="Users" description="The people who have an account in your app." :team="team" :project="project">
        <template #actions>
            <AppButton :href="`${url}/sign-in`" variant="secondary">Sign-in settings</AppButton>
        </template>
        <div class="grid grid-cols-1 gap-6">
            <AppCard>
                <form class="mb-2 flex flex-wrap items-end gap-3" role="search" @submit.prevent="show()">
                    <div class="w-full max-w-72">
                        <AppInput v-model="search" label="Email or ID" type="search" autocomplete="off" />
                    </div>
                    <AppButton type="submit" variant="secondary">Find</AppButton>
                </form>
                <AppTable
                    :columns="[
                        { key: 'email', label: 'User' },
                        { key: 'with', label: 'Signs in with' },
                        { key: 'role', label: 'Role' },
                        { key: 'created_at', label: 'Joined' },
                        ...(team.can_manage ? [{ key: 'actions', label: '' }] : []),
                    ]"
                    :rows="users"
                    :empty="props.search ? 'Nobody matches.' : 'No users yet. They appear here once they sign up.'"
                >
                    <template #email="{ row }">
                        <div class="flex flex-wrap items-center gap-x-2">
                            <p class="font-medium break-all">{{ row.email }}</p>
                            <AppBadge v-if="row.blocked" tone="danger">Blocked</AppBadge>
                        </div>
                        <p class="text-muted font-mono text-xs whitespace-nowrap">{{ row.id }}</p>
                    </template>
                    <template #with="{ row }">
                        <span :class="{ 'text-muted': !signsInWith(row) }">{{
                            signsInWith(row) || 'Nothing yet'
                        }}</span>
                    </template>
                    <template #created_at="{ row }">
                        <span class="whitespace-nowrap">{{ time(row.created_at) }}</span>
                    </template>
                    <template #actions="{ row }">
                        <div class="text-right">
                            <AppButton
                                variant="secondary"
                                size="sm"
                                :aria-label="`Manage ${row.email}`"
                                @click="chosenId = row.id"
                            >
                                Manage
                            </AppButton>
                        </div>
                    </template>
                </AppTable>
                <div v-if="total > 0" class="mt-4 flex items-center justify-between gap-3">
                    <p class="text-muted text-sm">
                        {{ total === 1 ? '1 user' : `${count(total)} users` }}{{ page > 1 ? `, page ${page}` : '' }}
                    </p>
                    <div v-if="page > 1 || has_more" class="flex gap-2">
                        <AppButton variant="secondary" size="sm" :disabled="page === 1" @click="show(page - 1)">
                            Previous
                        </AppButton>
                        <AppButton variant="secondary" size="sm" :disabled="!has_more" @click="show(page + 1)">
                            Next
                        </AppButton>
                    </div>
                </div>
            </AppCard>

            <AppCard
                v-if="team.can_manage"
                title="Add a user"
                description="This works while sign-up is closed, too. They get no email from this."
            >
                <form class="grid gap-5" @submit.prevent="add">
                    <div class="grid gap-3 sm:grid-cols-2">
                        <AppInput
                            v-model="added.email"
                            type="email"
                            label="Email"
                            required
                            maxlength="254"
                            autocomplete="off"
                            hint="They choose a password with “forgotten password” in your app."
                            :error="added.errors.email ?? added.errors.user"
                        />
                        <AppInput
                            v-model="added.role"
                            label="Role"
                            placeholder="user"
                            maxlength="50"
                            autocomplete="off"
                            spellcheck="false"
                            hint="Your policies read it with auth.user_role()."
                        />
                    </div>
                    <AppButton type="submit" class="justify-self-start" :disabled="added.processing">
                        Add user
                    </AppButton>
                </form>
            </AppCard>
        </div>

        <AppDialog :open="chosen !== undefined" :title="chosen?.email ?? ''" @update:open="close">
            <div v-if="chosen" class="grid gap-6">
                <form class="grid gap-3" @submit.prevent="saveRole">
                    <AppInput
                        v-model="role.role"
                        label="Role"
                        required
                        maxlength="50"
                        autocomplete="off"
                        spellcheck="false"
                        hint="Works from their next request on."
                        :error="role.errors.role ?? role.errors.user"
                    />
                    <AppButton type="submit" class="justify-self-start" :disabled="role.processing">
                        Save role
                    </AppButton>
                </form>
                <div class="border-line grid gap-3 border-t pt-5">
                    <p class="text-muted text-sm leading-relaxed">
                        {{
                            chosen.blocked
                                ? 'They can’t sign in. Everything they have is still there.'
                                : 'Blocking signs them out everywhere, stops their agents’ runs and keeps everything they have.'
                        }}
                    </p>
                    <p v-if="access.errors.user" role="alert" class="text-danger text-sm">{{ access.errors.user }}</p>
                    <div class="flex flex-wrap gap-2">
                        <AppButton variant="secondary" :disabled="access.processing" @click="changeAccess(chosen)">
                            {{ chosen.blocked ? 'Unblock' : 'Block' }}
                        </AppButton>
                        <ConfirmDelete
                            :title="`Delete ${chosen.email}?`"
                            action="Delete user"
                            :url="`${url}/${chosen.id}`"
                        >
                            Rows that refer to them are deleted, emptied or stop this, as your tables say. This can't be
                            undone.
                        </ConfirmDelete>
                    </div>
                </div>
            </div>
        </AppDialog>
    </AppShell>
</template>
