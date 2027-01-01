<script setup lang="ts">
import { Link, useForm } from '@inertiajs/vue3';
import { computed, ref } from 'vue';

import AppBadge from '@/components/AppBadge.vue';
import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppDialog from '@/components/AppDialog.vue';
import AppInput from '@/components/AppInput.vue';
import JobsNav from '@/components/JobsNav.vue';
import AppShell from '@/layouts/AppShell.vue';
import { time } from '@/lib/format';
import type { Project, Team, Webhook } from '@/types';

const props = defineProps<{ team: Team; project: Project; webhooks: Webhook[] }>();

const project = `/teams/${props.team.slug}/projects/${props.project.reference}`;
const services: Record<Webhook['verify'], string> = {
    stripe: 'Stripe',
    github: 'GitHub',
    meta: 'Meta',
    slack: 'Slack',
    shopify: 'Shopify',
    standard: 'a service with Standard Webhooks',
    hmac: 'a service of your own',
};

const testing = ref<Webhook>();
const isTesting = computed({
    get: () => testing.value !== undefined,
    set: (isOpen) => (testing.value = isOpen ? testing.value : undefined),
});
const form = useForm<{ event: string; body: string; webhook?: string }>({ event: '', body: '' });

function open(webhook: Webhook) {
    form.reset();
    form.clearErrors();
    testing.value = webhook;
}
</script>

<template>
    <AppShell
        title="Jobs"
        description="Webhooks start an agent or a job when a service such as Stripe sends something."
        :team="team"
        :project="props.project"
    >
        <JobsNav :team="team" :project="props.project" />
        <div class="grid grid-cols-1 gap-6">
            <AppCard v-if="webhooks.length === 0">
                <p class="text-muted py-6 text-center text-sm">
                    No webhooks yet. Add [webhooks.stripe] to stacship.toml, then run stacship deploy.
                </p>
            </AppCard>
            <AppCard
                v-for="webhook in webhooks"
                :key="webhook.name"
                :title="webhook.name"
                :description="`Starts ${webhook.starts} with what ${services[webhook.verify]} sends`"
                :class="{ 'border-warning!': webhook.missing_secrets.length > 0 }"
            >
                <template v-if="team.can_manage && webhook.missing_secrets.length === 0" #actions>
                    <AppButton variant="secondary" size="sm" @click="open(webhook)">Send test event</AppButton>
                </template>
                <dl class="grid gap-x-6 gap-y-1 text-sm sm:grid-cols-[9rem_1fr] sm:gap-y-3 [&_dd]:mb-3 sm:[&_dd]:mb-0">
                    <dt class="text-muted">Address</dt>
                    <dd class="font-mono break-all select-all">{{ webhook.url }}</dd>
                    <dt class="text-muted">Secret</dt>
                    <dd v-if="webhook.missing_secrets.length === 0" class="font-mono break-all">
                        {{ webhook.secret }}
                    </dd>
                    <dd v-else class="grid justify-items-start gap-2">
                        <AppBadge tone="warning">Missing</AppBadge>
                        <p>
                            Until it's there, everything is refused. Save
                            <span class="font-mono break-all">{{ webhook.missing_secrets.join(' and ') }}</span>
                            for webhooks.
                        </p>
                        <AppButton :href="`${project}/secrets`" variant="secondary" size="sm">Secrets</AppButton>
                    </dd>
                    <dt class="text-muted">Last event</dt>
                    <dd>
                        <Link
                            v-if="webhook.last_at && webhook.last_job"
                            :href="`${project}/jobs/${webhook.last_job}`"
                            class="underline underline-offset-4"
                        >
                            {{ time(webhook.last_at) }}
                        </Link>
                        <template v-else>{{ webhook.last_at ? time(webhook.last_at) : 'None yet' }}</template>
                    </dd>
                    <template v-if="webhook.refused_at">
                        <dt class="text-muted">Last refused</dt>
                        <dd>
                            {{ time(webhook.refused_at) }}
                            <p class="text-danger wrap-anywhere">{{ webhook.refused_why }}</p>
                        </dd>
                    </template>
                </dl>
            </AppCard>
        </div>

        <AppDialog v-model:open="isTesting" :title="`Test ${testing?.name}`">
            <form
                class="grid gap-5 text-sm"
                @submit.prevent="form.post(`${project}/jobs/webhooks/${testing?.name}/test`)"
            >
                <p class="text-muted leading-relaxed">
                    StacShip signs an event with your secret and takes it like a real one. This really starts
                    <span class="font-mono break-all">{{ testing?.starts }}</span>, with everything it does.
                </p>
                <AppInput
                    v-model="form.event"
                    label="Event"
                    maxlength="200"
                    autocomplete="off"
                    placeholder="A usual one"
                    :error="form.errors.event"
                />
                <div class="grid gap-1.5">
                    <label for="body" class="font-medium">What it sends, as JSON</label>
                    <textarea
                        id="body"
                        v-model="form.body"
                        rows="6"
                        spellcheck="false"
                        placeholder="A small example"
                        :aria-invalid="form.errors.body ? true : undefined"
                        :aria-describedby="form.errors.body ? 'body-note' : undefined"
                        class="border-line placeholder:text-muted aria-invalid:border-danger w-full rounded-[10px] border bg-raised px-3 py-2 font-mono text-sm"
                    />
                    <p v-if="form.errors.body" id="body-note" class="text-danger">{{ form.errors.body }}</p>
                </div>
                <p v-if="form.errors.webhook" role="alert" class="text-danger">{{ form.errors.webhook }}</p>
                <div class="flex justify-end gap-2">
                    <AppButton variant="secondary" @click="testing = undefined">Cancel</AppButton>
                    <AppButton type="submit" :disabled="form.processing">Send test event</AppButton>
                </div>
            </form>
        </AppDialog>
    </AppShell>
</template>
