<script setup lang="ts">
import { useForm, usePage } from '@inertiajs/vue3';

import ActivityList from '@/components/ActivityList.vue';
import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppInput from '@/components/AppInput.vue';
import ConfirmDelete from '@/components/ConfirmDelete.vue';
import AppShell from '@/layouts/AppShell.vue';
import type { ActivityEntry } from '@/types';

const props = defineProps<{
    confirmed: boolean;
    second_factor: boolean;
    failure_emails: boolean;
    activity: ActivityEntry[];
}>();

const user = usePage().props.user!;
const name = useForm({ name: user.name });
const address = useForm({ email: '', current_password: '' });
const password = useForm({ current_password: '', password: '' });
const notices = useForm({ failures: props.failure_emails });

const saveAddress = () =>
    address.put('/account/email', {
        preserveScroll: true,
        onSuccess: () => address.reset(),
        onError: () => address.reset('current_password'),
    });
const savePassword = () =>
    password.put('/account/password', {
        preserveScroll: true,
        onSuccess: () => password.reset(),
        onError: () => password.reset('current_password'),
    });
</script>

<template>
    <AppShell title="Account">
        <div class="grid grid-cols-1 gap-6">
            <AppCard title="Name" description="The people in your teams see it.">
                <form
                    class="flex max-w-md flex-wrap items-end gap-3"
                    @submit.prevent="name.put('/account', { preserveScroll: true })"
                >
                    <AppInput
                        v-model="name.name"
                        label="Your name"
                        autocomplete="name"
                        required
                        maxlength="100"
                        :error="name.errors.name"
                    />
                    <AppButton type="submit" variant="secondary" :disabled="name.processing">Save</AppButton>
                </form>
            </AppCard>
            <AppCard
                title="Email address"
                description="We send a link to the new address. It counts once you open that link."
            >
                <p class="mb-5 flex flex-wrap items-center gap-x-3 gap-y-1 text-sm">
                    <span class="font-medium break-all">{{ $page.props.user?.email }}</span>
                    <AppBadge :tone="confirmed ? 'success' : 'neutral'">
                        {{ confirmed ? 'Confirmed' : 'Not confirmed' }}
                    </AppBadge>
                </p>
                <form class="grid max-w-md gap-4" @submit.prevent="saveAddress">
                    <AppInput
                        v-model="address.email"
                        label="New address"
                        type="email"
                        autocomplete="email"
                        required
                        :error="address.errors.email"
                    />
                    <AppInput
                        v-model="address.current_password"
                        label="Your password"
                        type="password"
                        autocomplete="current-password"
                        required
                        :error="address.errors.current_password"
                    />
                    <AppButton
                        type="submit"
                        variant="secondary"
                        class="justify-self-start"
                        :disabled="address.processing"
                    >
                        Send link
                    </AppButton>
                </form>
            </AppCard>
            <AppCard title="Password" description="Changing it logs out every other browser and command line.">
                <form class="grid max-w-md gap-4" @submit.prevent="savePassword">
                    <AppInput
                        v-model="password.current_password"
                        label="Current password"
                        type="password"
                        autocomplete="current-password"
                        required
                        :error="password.errors.current_password"
                    />
                    <AppInput
                        v-model="password.password"
                        label="New password"
                        type="password"
                        autocomplete="new-password"
                        required
                        :error="password.errors.password"
                    />
                    <AppButton
                        type="submit"
                        variant="secondary"
                        class="justify-self-start"
                        :disabled="password.processing"
                    >
                        Change password
                    </AppButton>
                </form>
            </AppCard>
            <AppCard
                title="Second factor"
                description="A code from an app on your phone, asked after your password. Whoever finds out your password can't log in with it alone."
            >
                <template #actions>
                    <AppBadge :tone="second_factor ? 'success' : 'neutral'">{{
                        second_factor ? 'On' : 'Off'
                    }}</AppBadge>
                </template>
                <AppButton href="/account/second-factor" variant="secondary">
                    {{ second_factor ? 'Manage' : 'Set up' }}
                </AppButton>
            </AppCard>
            <AppCard
                title="Emails"
                description="We always write about changes to your account. The others are your choice."
            >
                <label class="flex items-start gap-2 text-sm">
                    <input
                        v-model="notices.failures"
                        type="checkbox"
                        class="accent-ink mt-0.5 size-4"
                        :disabled="notices.processing"
                        @change="notices.put('/account/notices', { preserveScroll: true })"
                    />
                    <span>
                        When a job is dead or a run fails
                        <span class="text-muted block">
                            For projects of teams where you're owner or admin. At most once an hour for each job and
                            agent.
                        </span>
                    </span>
                </label>
            </AppCard>
            <AppCard title="Recent activity" description="What happened to this account. Only you see it.">
                <ActivityList :entries="activity" own empty="Nothing here yet." />
            </AppCard>
            <AppCard
                title="Delete account"
                description="Teams that only you are in go with it. Projects have to be deleted first, or their team needs another owner."
            >
                <ConfirmDelete title="Delete your account?" action="Delete account" url="/account" ask-password>
                    You lose access to every team, and every command line is logged out. This can't be undone.
                </ConfirmDelete>
            </AppCard>
        </div>
    </AppShell>
</template>
