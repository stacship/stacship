<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AppInput from '@/components/AppInput.vue';
import AuthLayout from '@/layouts/AuthLayout.vue';

const props = defineProps<{ token: string; email: string }>();

const form = useForm({ token: props.token, email: props.email, password: '' });
</script>

<template>
    <AuthLayout title="Choose a new password.">
        <form class="grid gap-5" @submit.prevent="form.post('/reset-password')">
            <AppInput
                v-model="form.email"
                label="Email"
                type="email"
                autocomplete="username"
                readonly
                :error="form.errors.email"
            />
            <AppInput
                v-model="form.password"
                label="New password"
                type="password"
                autocomplete="new-password"
                required
                autofocus
                hint="At least 8 characters"
                :error="form.errors.password"
            />
            <AppButton type="submit" :disabled="form.processing">Save password</AppButton>
        </form>
    </AuthLayout>
</template>
