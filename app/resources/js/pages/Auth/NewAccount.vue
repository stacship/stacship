<script setup lang="ts">
import { useForm, usePage } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AppInput from '@/components/AppInput.vue';
import AuthLayout from '@/layouts/AuthLayout.vue';
import { roles, type Role } from '@/types';

/** The address comes from the link, which is signed. */
defineProps<{ email: string; team?: string; role?: Role }>();

const page = usePage();
const form = useForm<{ name: string; password: string; invitation?: string }>({ name: '', password: '' });
const submit = () => form.post(page.url, { onError: () => form.reset('password') });
</script>

<template>
    <AuthLayout
        :title="team ? `Join ${team}.` : 'Welcome to StacShip.'"
        :subtitle="
            role
                ? `You're invited as ${role === 'viewer' ? 'a' : 'an'} ${roles[role].label.toLowerCase()}.`
                : 'Choose a password to begin.'
        "
    >
        <form class="grid gap-5" @submit.prevent="submit">
            <AppInput :model-value="email" label="Email" type="email" autocomplete="username" readonly />
            <AppInput
                v-model="form.name"
                label="Name"
                autocomplete="name"
                required
                autofocus
                :error="form.errors.name"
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
            <p v-if="form.errors.invitation" role="alert" class="text-danger text-sm">{{ form.errors.invitation }}</p>
            <AppButton type="submit" :disabled="form.processing">
                {{ team ? 'Create account and join' : 'Create account' }}
            </AppButton>
        </form>
    </AuthLayout>
</template>
