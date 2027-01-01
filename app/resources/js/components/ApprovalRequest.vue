<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';
import { computed, ref } from 'vue';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppDialog from '@/components/AppDialog.vue';
import AppInput from '@/components/AppInput.vue';
import JsonView from '@/components/JsonView.vue';
import type { Approval } from '@/types';

/** `url` is the run's. */
const props = defineProps<{ approval: Approval; agent: string; url: string; canDecide: boolean }>();

/** The fields of simple details, which are easier to judge than JSON. */
const fields = computed(() => {
    const details = props.approval.details;
    if (typeof details !== 'object' || details === null || Array.isArray(details)) {
        return null;
    }
    const entries = Object.entries(details);
    const isSimple = entries.every(([, value]) => value === null || typeof value !== 'object');

    return entries.length > 0 && isSimple ? entries.map(([name, value]) => ({ name, value: String(value) })) : null;
});

const isRejecting = ref(false);
const form = useForm<{ name: string; approved: boolean; reason: string | null; run?: string }>({
    name: props.approval.name,
    approved: true,
    reason: null,
});

function decide(approved: boolean) {
    form.approved = approved;
    if (approved) {
        form.reason = null;
    }
    form.post(`${props.url}/decision`, { preserveScroll: true, onSuccess: () => (isRejecting.value = false) });
}
</script>

<template>
    <AppCard
        :title="`Approve “${approval.name}”?`"
        :description="`${agent} waits for this before it goes on.`"
        class="border-warning!"
    >
        <dl
            v-if="fields"
            class="bg-surface grid max-h-96 gap-x-6 gap-y-1 overflow-y-auto rounded-lg px-4 py-3.5 text-sm sm:grid-cols-[minmax(6rem,auto)_1fr] sm:gap-y-2.5"
        >
            <template v-for="field in fields" :key="field.name">
                <dt class="text-muted font-mono">{{ field.name }}</dt>
                <dd class="leading-relaxed wrap-anywhere whitespace-pre-wrap max-sm:mb-2">{{ field.value }}</dd>
            </template>
        </dl>
        <JsonView v-else :value="approval.details" />
        <p v-if="form.errors.run && !isRejecting" role="alert" class="text-danger mt-3 text-sm">
            {{ form.errors.run }}
        </p>
        <div v-if="canDecide" class="mt-5 flex gap-2">
            <AppButton :disabled="form.processing" @click="decide(true)">Approve</AppButton>
            <AppButton variant="danger" :disabled="form.processing" @click="isRejecting = true">Reject</AppButton>
        </div>
        <p v-else class="text-muted mt-3 text-sm">An owner or admin of the team can decide this.</p>

        <AppDialog v-model:open="isRejecting" :title="`Reject “${approval.name}”?`">
            <form class="grid gap-5 text-sm" @submit.prevent="decide(false)">
                <AppInput
                    :model-value="form.reason ?? ''"
                    label="Why?"
                    hint="The agent gets this text."
                    required
                    maxlength="1000"
                    autocomplete="off"
                    autofocus
                    :error="form.errors.reason ?? form.errors.run"
                    @update:model-value="(reason) => (form.reason = reason ?? null)"
                />
                <div class="flex justify-end gap-2">
                    <AppButton variant="secondary" @click="isRejecting = false">Cancel</AppButton>
                    <AppButton type="submit" variant="danger" :disabled="form.processing">Reject</AppButton>
                </div>
            </form>
        </AppDialog>
    </AppCard>
</template>
