<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppInput from '@/components/AppInput.vue';
import AppShell from '@/layouts/AppShell.vue';

const form = useForm({ name: '' });
</script>

<template>
    <AppShell title="New team">
        <AppCard>
            <form class="grid max-w-sm gap-5" @submit.prevent="form.post('/teams')">
                <AppInput
                    v-model="form.name"
                    label="Name"
                    required
                    maxlength="100"
                    autofocus
                    hint="A team shares projects. You'll be its owner."
                    :error="form.errors.name"
                />
                <AppButton type="submit" class="justify-self-start" :disabled="form.processing">Create team</AppButton>
            </form>
        </AppCard>
    </AppShell>
</template>
