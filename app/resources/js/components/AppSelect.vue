<script setup lang="ts">
import { computed, ref, useId } from 'vue';

import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';

const props = defineProps<{
    label: string;
    options: { value: string; label: string }[];
    hideLabel?: boolean;
    error?: string;
}>();

const model = defineModel<string>({ required: true });
const id = useId();
const isOpen = ref(false);
// Reka UI refuses an empty value, and "Any status" has one, so it gets the place in the list instead...
const selected = computed({
    get: () => props.options.findIndex(({ value }) => value === model.value),
    set: (index) => (model.value = props.options[index]!.value),
});
</script>

<template>
    <div class="grid content-start gap-1.5">
        <label :for="id" class="text-sm font-medium" :class="{ 'sr-only': hideLabel }">{{ label }}</label>
        <Select v-model="selected" v-model:open="isOpen">
            <SelectTrigger
                :id="id"
                :aria-invalid="error ? true : undefined"
                :aria-describedby="error ? `${id}-note` : undefined"
            >
                <SelectValue class="truncate">{{ options[selected]?.label }}</SelectValue>
            </SelectTrigger>
            <!-- Otherwise it would stay open behind the ⌘K menu. -->
            <SelectContent @keydown.meta.k="isOpen = false" @keydown.ctrl.k="isOpen = false">
                <SelectItem v-for="(option, index) in options" :key="option.value" :value="index">
                    {{ option.label }}
                </SelectItem>
            </SelectContent>
        </Select>
        <p v-if="error" :id="`${id}-note`" class="text-danger text-sm">{{ error }}</p>
    </div>
</template>
