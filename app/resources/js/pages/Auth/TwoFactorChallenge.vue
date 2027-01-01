<script setup lang="ts">
import { Link, useForm } from '@inertiajs/vue3';
import { ref } from 'vue';

import AppButton from '@/components/AppButton.vue';
import AppInput from '@/components/AppInput.vue';
import AuthLayout from '@/layouts/AuthLayout.vue';

const hasNoPhone = ref(false);
const form = useForm({ code: '' });

function change() {
    hasNoPhone.value = !hasNoPhone.value;
    form.reset();
    form.clearErrors();
}
</script>

<template>
    <AuthLayout title="One more step." subtitle="Show that it's you.">
        <form
            class="grid gap-5"
            @submit.prevent="form.post('/two-factor-challenge', { onError: () => form.reset('code') })"
        >
            <!-- Another input, so that the browser doesn't offer codes from an app for the other kind. -->
            <AppInput
                v-if="hasNoPhone"
                key="recovery"
                v-model="form.code"
                label="Recovery code"
                hint="One of those you saved. Each works once."
                autocomplete="off"
                spellcheck="false"
                required
                autofocus
                :error="form.errors.code"
            />
            <AppInput
                v-else
                key="app"
                v-model="form.code"
                label="Code from your authenticator app"
                inputmode="numeric"
                autocomplete="one-time-code"
                required
                autofocus
                :error="form.errors.code"
            />
            <AppButton type="submit" :disabled="form.processing">Log in</AppButton>
        </form>
        <template #footer>
            <button type="button" class="text-ink cursor-pointer underline underline-offset-4" @click="change">
                {{ hasNoPhone ? 'Use the authenticator app' : 'Use a recovery code' }}
            </button>
            or
            <Link href="/login" class="text-ink underline underline-offset-4">start again</Link>
        </template>
    </AuthLayout>
</template>
