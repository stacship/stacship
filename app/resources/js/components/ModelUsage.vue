<script setup lang="ts">
import { useForm } from '@inertiajs/vue3';
import { computed, ref } from 'vue';

import AppButton from '@/components/AppButton.vue';
import AppCard from '@/components/AppCard.vue';
import AppDialog from '@/components/AppDialog.vue';
import AppInput from '@/components/AppInput.vue';
import AppTable from '@/components/AppTable.vue';
import { count, money, month } from '@/lib/format';
import type { Project, Team, Usage } from '@/types';

const props = defineProps<{ usage: Usage; team: Team; project: Project }>();

const open = ref(false);
const amount = ref('');
const form = useForm<{ cents: number | null }>({ cents: null });
const change = () => {
    amount.value = props.usage.limit === null ? '' : String(props.usage.limit);
    form.clearErrors();
    open.value = true;
};
const save = () => {
    const text = amount.value.trim();
    if (text !== '' && !/^\d+([.,]\d{1,2})?$/.test(text)) {
        form.setError('cents', 'Write an amount such as 20 or 20.50.');
        return;
    }
    form.cents = text === '' ? null : Math.round(Number(text.replace(',', '.')) * 100);
    form.put(`/teams/${props.team.slug}/projects/${props.project.reference}/monthly-limit`, {
        preserveScroll: true,
        onSuccess: () => (open.value = false),
    });
};

const isSpent = computed(() => props.usage.limit !== null && props.usage.cost >= props.usage.limit);
</script>

<template>
    <AppCard title="Models" :description="`What your agents used in ${month(usage.month)}.`">
        <template v-if="team.can_manage" #actions>
            <AppButton variant="secondary" size="sm" @click="change">
                {{ usage.limit === null ? 'Set a limit' : 'Change limit' }}
            </AppButton>
        </template>
        <p class="text-2xl font-medium tracking-tight tabular-nums">{{ money(usage.cost) }}</p>
        <p class="text-sm" :class="isSpent ? 'text-danger' : 'text-muted'">
            <template v-if="usage.limit === null">No monthly limit. Agents can spend any amount.</template>
            <template v-else-if="isSpent">
                The monthly limit of {{ money(usage.limit) }} is spent. Agents can't ask models until it's raised or the
                month ends.
            </template>
            <template v-else>of {{ money(usage.limit) }} a month</template>
        </p>
        <AppTable
            v-if="usage.models.length > 0"
            class="mt-4"
            :columns="[
                { key: 'model', label: 'Model' },
                { key: 'turns', label: 'Answers', numeric: true },
                { key: 'cost', label: 'Cost', numeric: true },
            ]"
            :rows="usage.models.map((model) => ({ ...model, id: model.model }))"
        >
            <template #model="{ row }">
                <span class="font-mono whitespace-nowrap">{{ row.model }}</span>
                <span class="text-muted block">
                    {{ count(row.input_tokens) }} tokens in, {{ count(row.output_tokens) }} out
                </span>
            </template>
            <template #turns="{ row }">{{ count(row.turns) }}</template>
            <template #cost="{ row }">{{ row.cost === null ? 'Unknown' : money(row.cost) }}</template>
        </AppTable>
        <p v-if="usage.models.length > 0" class="text-muted mt-4 text-sm">
            Calculated with the providers' prices of {{ usage.prices_checked_on }}. Their bill is what counts.
            <template v-if="usage.has_unknown_costs">Costs marked “Unknown” aren't in the total.</template>
        </p>

        <AppDialog v-model:open="open" title="Monthly limit">
            <form class="grid gap-5 text-sm" @submit.prevent="save">
                <p class="text-muted leading-relaxed">
                    Agents stop asking models once they have spent this much in a month. Answers that are already on
                    their way can go a little over it.
                </p>
                <AppInput
                    v-model="amount"
                    label="US dollars a month"
                    hint="Leave it empty for no limit."
                    inputmode="decimal"
                    autocomplete="off"
                    autofocus
                    :error="form.errors.cents"
                />
                <div class="flex justify-end gap-2">
                    <AppButton variant="secondary" @click="open = false">Cancel</AppButton>
                    <AppButton type="submit" :disabled="form.processing">Save</AppButton>
                </div>
            </form>
        </AppDialog>
    </AppCard>
</template>
