<script setup lang="ts">
import { Link, useForm } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AppInput from '@/components/AppInput.vue';
import AuthLayout from '@/layouts/AuthLayout.vue';

const form = useForm({ email: '', password: '', remember: false });

const submit = () => form.post('/login', { onError: () => form.reset('password') });
</script>

<template>
    <AuthLayout title="Welcome back." subtitle="Log in to StacShip.">
        <form class="grid gap-5" @submit.prevent="submit">
            <AppInput
                v-model="form.email"
                label="Email"
                type="email"
                autocomplete="username"
                required
                autofocus
                :error="form.errors.email"
            />
            <AppInput
                v-model="form.password"
                label="Password"
                type="password"
                autocomplete="current-password"
                required
                :error="form.errors.password"
            />
            <div class="flex items-center justify-between text-sm">
                <label class="flex items-center gap-2">
                    <input v-model="form.remember" type="checkbox" class="accent-ink size-4" /> Stay logged in
                </label>
                <Link href="/forgot-password" class="text-muted hover:text-ink underline underline-offset-4">
                    Forgot password?
                </Link>
            </div>
            <AppButton type="submit" :disabled="form.processing">Log in</AppButton>
        </form>
        <template #footer>
            New here?
            <Link href="/register" class="text-ink underline underline-offset-4">Create an account</Link>
        </template>
    </AuthLayout>
</template>
