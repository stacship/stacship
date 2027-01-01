<script setup lang="ts">
import { Link, useForm } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AuthLayout from '@/layouts/AuthLayout.vue';

defineProps<{ email: string }>();

const form = useForm({});
</script>

<template>
    <AuthLayout title="Confirm your address." subtitle="Then you can create a project.">
        <p class="text-muted mb-6 text-sm leading-relaxed">
            We sent a link to <span class="text-ink font-medium break-all">{{ email }}</span>. Open it in this browser.
            If it isn't there after a minute, look in your spam folder.
        </p>
        <form class="grid" @submit.prevent="form.post('/verify-email')">
            <AppButton type="submit" :disabled="form.processing">Send a new link</AppButton>
        </form>
        <template #footer>
            Is the address wrong?
            <Link href="/account" class="text-ink underline underline-offset-4">Change it</Link>
        </template>
    </AuthLayout>
</template>
