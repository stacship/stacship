<script setup lang="ts">
import { router, useForm } from '@inertiajs/vue3';
import { ref } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppInput from '@/components/AppInput.vue';
import AppSelect from '@/components/AppSelect.vue';
import AppTable from '@/components/AppTable.vue';
import ConfirmDelete from '@/components/ConfirmDelete.vue';
import AppShell from '@/layouts/AppShell.vue';
import { roles as roleNames, type Role, type Team } from '@/types';

type Member = { id: number; name: string; email: string; role: Role; is_you: boolean; can_change: boolean };
type Invitation = {
    id: number;
    email: string;
    role: Role;
    expired: boolean;
    can_change: boolean;
    url: string | null;
};

const props = defineProps<{
    team: Team;
    sends_emails: boolean;
    members: Member[];
    invitations: Invitation[];
    roles: Role[];
}>();

const url = `/teams/${props.team.slug}`;
const options = props.roles.map((role) => ({ value: role, label: roleNames[role].label }));
const invite = useForm<{ email: string; role: Role }>({ email: '', role: 'viewer' });
const roleError = ref('');
const copied = ref<number>();

function changeRole(member: Member, role: string) {
    roleError.value = '';
    router.put(
        `${url}/members/${member.id}`,
        { role },
        {
            preserveScroll: true,
            onError: (errors) => (roleError.value = Object.values(errors)[0] ?? ''),
        },
    );
}

async function copy(invitation: Invitation) {
    await navigator.clipboard.writeText(invitation.url ?? '');
    copied.value = invitation.id;
}
</script>

<template>
    <AppShell title="Members" :team="team">
        <div class="grid grid-cols-1 gap-6">
            <AppCard v-if="team.can_manage" title="Invite someone">
                <form
                    class="grid gap-3 sm:grid-cols-[1fr_9rem_auto] sm:items-start"
                    @submit.prevent="
                        invite.post(`${url}/invitations`, {
                            preserveScroll: true,
                            onSuccess: () => invite.reset(),
                        })
                    "
                >
                    <AppInput
                        v-model="invite.email"
                        label="Email"
                        type="email"
                        autocomplete="off"
                        required
                        :error="invite.errors.email"
                    />
                    <AppSelect v-model="invite.role" label="Role" :options="options" :error="invite.errors.role" />
                    <AppButton type="submit" class="sm:mt-[1.625rem]" :disabled="invite.processing">
                        {{ sends_emails ? 'Send invitation' : 'Make invitation' }}
                    </AppButton>
                </form>
                <p class="text-muted mt-3 text-sm">
                    {{ roleNames[invite.role].label }}: {{ roleNames[invite.role].description.toLowerCase() }}.
                    <template v-if="!sends_emails">
                        This server sends no emails, so you get a link to pass on.
                    </template>
                </p>
            </AppCard>

            <AppCard title="People">
                <p v-if="roleError" role="alert" class="text-danger mb-3 text-sm">{{ roleError }}</p>
                <AppTable
                    :columns="[
                        { key: 'name', label: 'Name' },
                        { key: 'role', label: 'Role' },
                        { key: 'actions', label: '' },
                    ]"
                    :rows="members"
                >
                    <template #name="{ row }">
                        <p class="font-medium">
                            {{ row.name }} <span v-if="row.is_you" class="text-muted font-normal">(you)</span>
                        </p>
                        <p class="text-muted">{{ row.email }}</p>
                    </template>
                    <template #role="{ row }">
                        <div v-if="team.can_manage && row.can_change" class="w-28">
                            <AppSelect
                                :model-value="row.role"
                                :label="`Role of ${row.name}`"
                                hide-label
                                :options="options"
                                @update:model-value="changeRole(row, $event)"
                            />
                        </div>
                        <template v-else>{{ roleNames[row.role].label }}</template>
                    </template>
                    <template #actions="{ row }">
                        <div class="text-right">
                            <ConfirmDelete
                                v-if="row.is_you || row.can_change"
                                :title="row.is_you ? `Leave ${team.name}?` : `Remove ${row.name}?`"
                                :action="row.is_you ? 'Leave team' : 'Remove'"
                                :url="`${url}/members/${row.id}`"
                            >
                                <template #trigger="{ show }">
                                    <AppButton variant="danger" size="sm" @click="show">
                                        {{ row.is_you ? 'Leave' : 'Remove' }}
                                    </AppButton>
                                </template>
                                {{ row.is_you ? 'You lose' : `${row.name} loses` }} access to this team's projects.
                            </ConfirmDelete>
                        </div>
                    </template>
                </AppTable>
            </AppCard>

            <AppCard
                v-if="invitations.length > 0"
                title="Invitations"
                description="Each link works once, for the invited email address."
            >
                <AppTable
                    :columns="[
                        { key: 'email', label: 'Email' },
                        { key: 'role', label: 'Role' },
                        { key: 'actions', label: '' },
                    ]"
                    :rows="invitations"
                >
                    <template #email="{ row }">
                        <span class="font-medium">{{ row.email }}</span>
                        <AppBadge v-if="row.expired" tone="warning" class="ml-2">Expired</AppBadge>
                    </template>
                    <template #role="{ row }">{{ roleNames[row.role].label }}</template>
                    <template #actions="{ row }">
                        <div v-if="row.can_change" class="flex justify-end gap-2">
                            <AppButton v-if="!row.expired" variant="secondary" size="sm" @click="copy(row)">
                                {{ copied === row.id ? 'Copied' : 'Copy link' }}
                            </AppButton>
                            <ConfirmDelete
                                :title="`Cancel the invitation for ${row.email}?`"
                                action="Cancel invitation"
                                :url="`${url}/invitations/${row.id}`"
                            >
                                <template #trigger="{ show }">
                                    <AppButton variant="danger" size="sm" @click="show">Cancel</AppButton>
                                </template>
                                Its link stops working.
                            </ConfirmDelete>
                        </div>
                    </template>
                </AppTable>
            </AppCard>
        </div>
    </AppShell>
</template>
