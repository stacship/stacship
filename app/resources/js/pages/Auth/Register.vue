<script setup lang="ts">
import { Link, useForm } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AppInput from '@/components/AppInput.vue';
import AuthLayout from '@/layouts/AuthLayout.vue';

defineProps<{ is_full: boolean }>();

const form = useForm({ name: '', email: '', password: '', robot_check: '' });
const submit = () => form.post('/register', { onError: () => form.reset('password') });
</script>

<template>
    <AuthLayout title="Create your account." subtitle="Your first team comes with it.">
        <form class="grid gap-5" @submit.prevent="submit">
            <AppInput
                v-model="form.name"
                label="Name"
                autocomplete="name"
                required
                autofocus
                :error="form.errors.name"
            />
            <AppInput
                v-model="form.email"
                label="Email"
                type="email"
                autocomplete="username"
                required
                :error="form.errors.email"
            />
            <AppInput
                v-model="form.password"
                label="Password"
                type="password"
                autocomplete="new-password"
                required
                hint="At least 8 characters"
                :error="form.errors.password"
            />
            <p v-if="form.errors.robot_check" role="alert" class="text-danger text-sm">
                {{ form.errors.robot_check }}
            </p>
            <p v-if="is_full" class="text-muted text-sm">Only people with an invitation can sign up here.</p>
            <AppButton type="submit" :disabled="form.processing"> Create account </AppButton>
        </form>
        <template #footer>
            Already have an account?
            <Link href="/login" class="text-ink underline underline-offset-4">Log in</Link>
        </template>
    </AuthLayout>
</template>
