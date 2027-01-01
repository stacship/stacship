<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppInput from '@/components/AppInput.vue';
import ConfirmDelete from '@/components/ConfirmDelete.vue';
import AppShell from '@/layouts/AppShell.vue';
import type { Team } from '@/types';

const props = defineProps<{ team: Team }>();

const form = useForm({ name: props.team.name });
</script>

<template>
    <AppShell title="Team settings" :team="team">
        <div class="grid grid-cols-1 gap-6">
            <AppCard title="Name">
                <form
                    v-if="team.can_manage"
                    class="flex max-w-md flex-wrap items-end gap-3"
                    @submit.prevent="form.put(`/teams/${team.slug}`)"
                >
                    <AppInput
                        v-model="form.name"
                        label="Team name"
                        required
                        maxlength="100"
                        :error="form.errors.name"
                    />
                    <AppButton type="submit" variant="secondary" :disabled="form.processing">Rename</AppButton>
                </form>
                <p v-else>{{ team.name }}</p>
            </AppCard>
            <AppCard
                v-if="team.role === 'owner'"
                title="Delete team"
                description="Only possible once the team has no projects."
            >
                <ConfirmDelete
                    :title="`Delete ${team.name}?`"
                    action="Delete team"
                    :url="`/teams/${team.slug}`"
                    :type-to-confirm="team.name"
                >
                    Everyone loses access to this team. This can't be undone.
                </ConfirmDelete>
            </AppCard>
        </div>
    </AppShell>
</template>
