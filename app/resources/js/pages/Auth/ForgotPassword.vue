<script setup lang="ts">
import { Link, useForm } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AppInput from '@/components/AppInput.vue';
import AuthLayout from '@/layouts/AuthLayout.vue';

const form = useForm({ email: '' });
</script>

<template>
    <AuthLayout title="Forgot your password?" subtitle="We'll email you a link.">
        <form class="grid gap-5" @submit.prevent="form.post('/forgot-password')">
            <AppInput
                v-model="form.email"
                label="Email"
                type="email"
                autocomplete="username"
                required
                autofocus
                :error="form.errors.email"
            />
            <AppButton type="submit" :disabled="form.processing">Send reset link</AppButton>
        </form>
        <template #footer>
            <Link href="/login" class="text-ink underline underline-offset-4">Back to log in</Link>
        </template>
    </AuthLayout>
</template>
