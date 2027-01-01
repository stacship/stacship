<script setup lang="ts">
import { Link, useForm, usePage } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AuthLayout from '@/layouts/AuthLayout.vue';
import { roles, type Role } from '@/types';

defineProps<{ team: string; role: Role; email: string; expired: boolean; for_you: boolean }>();

const page = usePage();
const form = useForm<{ invitation?: string }>({});
</script>

<template>
    <AuthLayout :title="`Join ${team}.`" :subtitle="`You're invited as ${roles[role].label.toLowerCase()}.`">
        <p v-if="expired" class="text-muted">This invitation has expired. Ask the team for a new one.</p>
        <div v-else-if="!for_you" class="grid gap-5">
            <p class="text-muted">
                This invitation is for <strong class="text-ink font-medium">{{ email }}</strong>. You're logged in as
                {{ page.props.user?.email }}. Log out, then open the link again.
            </p>
            <Link href="/logout" method="post" as="button" class="cursor-pointer self-start underline">Log out</Link>
        </div>
        <form v-else class="grid gap-3" @submit.prevent="form.post(page.url)">
            <p class="text-muted mb-2">{{ roles[role].description }}.</p>
            <AppButton type="submit" :disabled="form.processing">Join team</AppButton>
            <p v-if="form.errors.invitation" role="alert" class="text-danger text-sm">{{ form.errors.invitation }}</p>
        </form>
    </AuthLayout>
</template>
