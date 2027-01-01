<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppInput from '@/components/AppInput.vue';
import AppShell from '@/layouts/AppShell.vue';
import type { Team } from '@/types';

defineProps<{ team: Team }>();

const form = useForm({ name: '' });
</script>

<template>
    <AppShell title="New project" :team="team">
        <AppCard>
            <form class="grid max-w-sm gap-5" @submit.prevent="form.post(`/teams/${team.slug}/projects`)">
                <AppInput
                    v-model="form.name"
                    label="Name"
                    required
                    maxlength="100"
                    autofocus
                    hint="You can change it later."
                    :error="form.errors.name"
                />
                <div class="flex gap-2">
                    <AppButton type="submit" :disabled="form.processing">Create project</AppButton>
                    <AppButton variant="secondary" :href="`/teams/${team.slug}/projects`">Cancel</AppButton>
                </div>
            </form>
        </AppCard>
    </AppShell>
</template>
