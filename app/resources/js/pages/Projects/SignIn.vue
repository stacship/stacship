<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';
import { ref } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppDialog from '@/components/AppDialog.vue';
import AppShell from '@/layouts/AppShell.vue';
import { providers, type Project, type SignInSettings, type Team } from '@/types';

const props = defineProps<{ team: Team; project: Project; settings: SignInSettings }>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}/users`;
const isReplacing = ref(false);
const form = useForm({ at_once: false });

function replaceKey(atOnce: boolean) {
    form.at_once = atOnce;
    form.post(`${url}/sign-in/key`, { preserveScroll: true, onSuccess: () => (isReplacing.value = false) });
}
</script>

<template>
    <AppShell
        title="Sign-in settings"
        description="Change this in [auth] of stacship.toml, then run stacship deploy."
        :team="team"
        :project="project"
        :back="{ label: 'All users', href: url }"
    >
        <div class="grid grid-cols-1 gap-6">
            <AppCard v-if="settings.notes.length > 0" title="Not working yet" class="border-warning!">
                <ul class="grid list-disc gap-2 pl-5 text-sm leading-relaxed">
                    <li v-for="note in settings.notes" :key="note" class="wrap-anywhere">
                        {{ note.replaceAll('`', '') }}
                    </li>
                </ul>
                <AppButton
                    :href="`/teams/${team.slug}/projects/${project.reference}/secrets`"
                    variant="secondary"
                    size="sm"
                    class="mt-4"
                >
                    Secrets
                </AppButton>
            </AppCard>

            <AppCard>
                <dl class="grid gap-x-6 gap-y-1 text-sm sm:grid-cols-[9rem_1fr] sm:gap-y-3 [&_dd]:mb-3 sm:[&_dd]:mb-0">
                    <dt class="text-muted">Sign-up</dt>
                    <dd>
                        <AppBadge :tone="settings.sign_up ? 'success' : 'neutral'">
                            {{ settings.sign_up ? 'Open to everyone' : 'Closed' }}
                        </AppBadge>
                    </dd>
                    <dt class="text-muted">Name in emails</dt>
                    <dd class="wrap-anywhere">{{ settings.name }}</dd>
                    <dt class="text-muted">Emails come from</dt>
                    <dd class="wrap-anywhere">{{ settings.sender ?? 'StacShip’s address, which is for testing' }}</dd>
                    <template v-for="provider in settings.providers" :key="provider.name">
                        <dt class="text-muted">{{ providers[provider.name] }}</dt>
                        <dd class="grid gap-1">
                            <p v-for="id in provider.client_ids" :key="id" class="font-mono break-all">{{ id }}</p>
                            <p class="text-muted mt-1">
                                For websites, {{ providers[provider.name] }} must know this address:
                            </p>
                            <p class="font-mono break-all select-all">{{ provider.callback_url }}</p>
                        </dd>
                    </template>
                    <template v-if="settings.providers.length === 0">
                        <dt class="text-muted">Google and Apple</dt>
                        <dd>Not used</dd>
                    </template>
                    <dt class="text-muted">Return addresses</dt>
                    <dd>
                        <p v-for="address in settings.redirect_urls" :key="address" class="font-mono break-all">
                            {{ address }}
                        </p>
                        <template v-if="settings.redirect_urls.length === 0">
                            None, so websites can't use Google or Apple
                        </template>
                    </dd>
                </dl>
            </AppCard>

            <AppCard
                v-if="settings.issuers.length > 0"
                title="Other services"
                description="Whoever controls one of these can sign in as any of its users."
            >
                <ul class="divide-line -my-3 divide-y text-sm">
                    <li v-for="issuer in settings.issuers" :key="`${issuer.url} ${issuer.audience}`" class="py-3">
                        <p class="font-mono break-all">{{ issuer.url }}</p>
                        <p v-if="issuer.audience" class="text-muted wrap-anywhere">For {{ issuer.audience }}</p>
                    </li>
                </ul>
            </AppCard>

            <AppCard title="Signing key" description="It signs the access tokens of your app's users.">
                <div class="grid gap-1 text-sm">
                    <p class="text-muted">Your other servers can check tokens with these public keys:</p>
                    <p class="font-mono break-all select-all">{{ settings.public_keys_url }}</p>
                </div>
                <AppButton v-if="team.can_manage" variant="secondary" class="mt-4" @click="isReplacing = true">
                    Replace key
                </AppButton>
            </AppCard>
        </div>

        <AppDialog v-model:open="isReplacing" title="Replace the signing key?">
            <div class="text-muted grid gap-3 text-sm leading-relaxed">
                <p>Usually, the new key takes over within an hour and nobody notices.</p>
                <p>
                    If someone else may have the key, replace it now. Access tokens stop working at once and apps fetch
                    new ones. Your other servers may refuse those for up to 10 minutes.
                </p>
            </div>
            <div class="mt-5 flex flex-wrap justify-end gap-2">
                <AppButton variant="secondary" @click="isReplacing = false">Cancel</AppButton>
                <AppButton variant="danger" :disabled="form.processing" @click="replaceKey(true)"
                    >Replace now</AppButton
                >
                <AppButton :disabled="form.processing" @click="replaceKey(false)">Within an hour</AppButton>
            </div>
        </AppDialog>
    </AppShell>
</template>
