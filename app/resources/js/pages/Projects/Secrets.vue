<script setup lang="ts">
import { Link, useForm } from '@inertiajs/vue3';
import { computed, ref, watch } from 'vue';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppInput from '@/components/AppInput.vue';
import AppSelect from '@/components/AppSelect.vue';
import AppTable from '@/components/AppTable.vue';
import ConfirmDelete from '@/components/ConfirmDelete.vue';
import AppShell from '@/layouts/AppShell.vue';
import { time } from '@/lib/format';
import type { Project, Secret, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project; secrets: Secret[] }>();

const url = `/teams/${props.team.slug}/projects/${props.project.reference}`;
/** `Provider::of_key` in src/services/model_providers.rs */
const providers: Record<string, string> = {
    ANTHROPIC_API_KEY: 'Anthropic',
    OPENAI_API_KEY: 'OpenAI',
    GEMINI_API_KEY: 'Gemini',
};
const purposes: Record<string, string> = {
    SMTP_URL: 'Sends the app’s emails',
    RESEND_API_KEY: 'Sends the app’s emails',
    GOOGLE_CLIENT_SECRET: 'Signs people in with Google on websites',
    APPLE_PRIVATE_KEY: 'Signs people in with Apple on websites',
};
const hints: Record<string, string> = {
    SMTP_URL: 'Like smtps://name:password@smtp.example.com:465, or smtp:// with port 587. Write @ in the name as %40.',
    GOOGLE_CLIENT_SECRET: 'The client secret from the Google Cloud console.',
    APPLE_PRIVATE_KEY: 'Everything in the .p8 file from your Apple developer account.',
};
/** Not a name, because each webhook has its own secret. */
const WEBHOOK = 'webhook';
const uses = [
    ...Object.entries(providers).map(([value, label]) => ({ value, label: `${label} models` })),
    { value: 'SMTP_URL', label: 'Emails through your mail server' },
    { value: 'RESEND_API_KEY', label: 'Emails through Resend' },
    { value: 'GOOGLE_CLIENT_SECRET', label: 'Sign-in with Google' },
    { value: 'APPLE_PRIVATE_KEY', label: 'Sign-in with Apple' },
    { value: WEBHOOK, label: 'A webhook' },
    { value: '', label: 'Another service' },
];

function purpose(secret: Secret): string {
    if (secret.webhook) {
        return 'Only checks what webhooks receive';
    }
    if (secret.host) {
        return `Only sent to ${secret.host}`;
    }

    return purposes[secret.name] ?? `For ${providers[secret.name]} models`;
}

const use = ref('ANTHROPIC_API_KEY');
const form = useForm<{ name: string; value: string; host: string | null; webhook: boolean; secret?: string }>({
    name: use.value,
    value: '',
    host: null,
    webhook: false,
});
const isNamed = computed(() => use.value === '' || use.value === WEBHOOK);
watch(use, (name) => {
    form.name = isNamed.value ? '' : name;
    form.host = name === '' ? '' : null;
    form.webhook = name === WEBHOOK;
    form.clearErrors();
});
const replaces = computed(() => props.secrets.some(({ name }) => name === form.name));

function save() {
    form.post(`${url}/secrets`, {
        preserveScroll: true,
        onSuccess: () => {
            form.value = '';
            if (isNamed.value) {
                form.name = '';
            }
            if (use.value === '') {
                form.host = '';
            }
        },
    });
}
</script>

<template>
    <AppShell title="Secrets" :team="team" :project="project">
        <div class="grid grid-cols-1 gap-6">
            <AppCard
                v-if="team.can_manage"
                title="Add a secret"
                description="Agents never see it, even when they use it. Nobody can read it again, not even you."
            >
                <form class="grid gap-5" autocomplete="off" @submit.prevent="save">
                    <div class="grid gap-3 sm:grid-cols-2">
                        <AppSelect v-model="use" label="For" :options="uses" />
                        <template v-if="isNamed">
                            <AppInput
                                v-model="form.name"
                                label="Name"
                                :placeholder="use === WEBHOOK ? 'STRIPE_WEBHOOK' : 'STRIPE_KEY'"
                                required
                                maxlength="60"
                                autocomplete="off"
                                spellcheck="false"
                                :error="form.errors.name"
                            />
                            <AppInput
                                v-if="use === ''"
                                :model-value="form.host ?? ''"
                                label="Host"
                                placeholder="api.stripe.com"
                                hint="It's only ever sent there."
                                required
                                autocomplete="off"
                                spellcheck="false"
                                :error="form.errors.host"
                                @update:model-value="(host) => (form.host = host ?? null)"
                            />
                        </template>
                        <AppInput
                            v-model="form.value"
                            type="password"
                            label="Secret"
                            :hint="
                                use === ''
                                    ? undefined
                                    : use === WEBHOOK
                                      ? 'The signing secret that the service shows for this webhook.'
                                      : (hints[use] ?? 'Use a key of your own account with this provider.')
                            "
                            required
                            autocomplete="new-password"
                            :error="form.errors.value"
                        />
                    </div>
                    <p v-if="form.errors.secret" role="alert" class="text-danger text-sm">{{ form.errors.secret }}</p>
                    <AppButton type="submit" class="justify-self-start" :disabled="form.processing">
                        {{ replaces ? 'Replace secret' : 'Save secret' }}
                    </AppButton>
                </form>
            </AppCard>

            <AppCard title="Secrets">
                <AppTable
                    :columns="[
                        { key: 'name', label: 'Name' },
                        { key: 'updated_at', label: 'Saved' },
                        { key: 'actions', label: '' },
                    ]"
                    :rows="secrets"
                    empty="No secrets yet. Agents need a provider's key to use its models."
                >
                    <template #name="{ row }">
                        <p class="font-mono font-medium break-all">{{ row.name }}</p>
                        <p class="text-muted break-all">
                            {{ purpose(row) }}
                        </p>
                    </template>
                    <template #updated_at="{ row }">{{ time(row.updated_at) }}</template>
                    <template #actions="{ row }">
                        <div v-if="team.can_manage" class="text-right">
                            <ConfirmDelete
                                :title="`Remove ${row.name}?`"
                                action="Remove secret"
                                :url="`${url}/secrets/${row.name}`"
                            >
                                <template #trigger="{ show }">
                                    <AppButton variant="danger" size="sm" @click="show">Remove</AppButton>
                                </template>
                                Agents and webhooks that need it fail from now on. The key itself still works at the
                                service it's from, so revoke it there if someone else may have it.
                            </ConfirmDelete>
                        </div>
                    </template>
                </AppTable>
                <p class="text-muted mt-4 text-sm">
                    <Link :href="`${url}/agents`" class="text-ink underline">Agents</Link> shows what models cost, and
                    has the monthly limit.
                </p>
            </AppCard>
        </div>
    </AppShell>
</template>
