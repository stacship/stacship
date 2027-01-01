<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppInput from '@/components/AppInput.vue';
import ConfirmDelete from '@/components/ConfirmDelete.vue';
import CopyText from '@/components/CopyText.vue';
import ShownOnce from '@/components/ShownOnce.vue';
import AppShell from '@/layouts/AppShell.vue';

/** `codes_left` is null while it's off. `setup` is there from the password until the first code. */
defineProps<{ setup: { qr_code: string; key: string } | null; codes_left: number | null }>();

const url = '/account/second-factor';
const start = useForm({ current_password: '' });
const confirm = useForm({ code: '' });
const replace = useForm({ current_password: '' });

const picture = (svg: string) => `data:image/svg+xml,${encodeURIComponent(svg)}`;
</script>

<template>
    <AppShell title="Second factor" :back="{ label: 'Account', href: '/account' }">
        <div class="grid grid-cols-1 gap-6">
            <ShownOnce
                v-if="$page.flash.recovery_codes"
                title="Save your recovery codes now"
                description="With one of these you can log in when you don't have your phone. Each works once. Keep them in your password manager, because we can't show them again."
                what="list"
                :text="$page.flash.recovery_codes.join('\n')"
            />

            <template v-if="codes_left !== null">
                <AppCard
                    title="New recovery codes"
                    :description="`You have ${codes_left} left. Making new ones stops the old ones from working.`"
                >
                    <form
                        class="flex max-w-md flex-wrap items-end gap-3"
                        @submit.prevent="replace.patch(url, { onFinish: () => replace.reset() })"
                    >
                        <AppInput
                            v-model="replace.current_password"
                            label="Your password"
                            type="password"
                            autocomplete="current-password"
                            required
                            :error="replace.errors.current_password"
                        />
                        <AppButton type="submit" variant="secondary" :disabled="replace.processing">
                            Make new codes
                        </AppButton>
                    </form>
                </AppCard>
                <AppCard title="Turn it off" description="Then your password alone is enough to log in.">
                    <ConfirmDelete title="Turn off the second factor?" action="Turn off" :url="url" ask-password>
                        Whoever finds out your password can log in then. We send you an email about it.
                    </ConfirmDelete>
                </AppCard>
            </template>

            <AppCard
                v-else-if="setup"
                title="Scan this with your authenticator app"
                description="Such as 1Password, Google Authenticator or the Passwords app of your iPhone. Then enter the code that it shows."
            >
                <div class="grid gap-6 md:grid-cols-[auto_1fr]">
                    <!-- A camera needs dark on light, also in the dark theme. -->
                    <img
                        :src="picture(setup.qr_code)"
                        alt="QR code. The key next to it says the same."
                        class="border-line size-48 rounded-xl border bg-white p-3"
                    />
                    <div class="grid content-start gap-6">
                        <div>
                            <p class="mb-1.5 text-sm font-medium">Can't scan it? Enter this key</p>
                            <CopyText what="key" :text="setup.key" variant="secondary" />
                        </div>
                        <form
                            class="flex max-w-md flex-wrap items-end gap-3"
                            @submit.prevent="confirm.put(url, { onError: () => confirm.reset() })"
                        >
                            <AppInput
                                v-model="confirm.code"
                                label="Code from the app"
                                inputmode="numeric"
                                autocomplete="one-time-code"
                                required
                                autofocus
                                :error="confirm.errors.code"
                            />
                            <AppButton type="submit" :disabled="confirm.processing">Turn on</AppButton>
                        </form>
                    </div>
                </div>
            </AppCard>

            <AppCard
                v-else
                title="Set it up"
                description="You need an authenticator app on your phone or in your password manager. After your password, StacShip then asks for the code it shows."
            >
                <form
                    class="flex max-w-md flex-wrap items-end gap-3"
                    @submit.prevent="start.post(url, { onError: () => start.reset() })"
                >
                    <AppInput
                        v-model="start.current_password"
                        label="Your password"
                        type="password"
                        autocomplete="current-password"
                        required
                        :error="start.errors.current_password"
                    />
                    <AppButton type="submit" :disabled="start.processing">Continue</AppButton>
                </form>
            </AppCard>
        </div>
    </AppShell>
</template>
