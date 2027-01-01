<script setup lang="ts">
import { onMounted, useId, useTemplateRef } from 'vue';

defineOptions({ inheritAttrs: false });
const props = defineProps<{ label: string; hint?: string; error?: string; autofocus?: boolean }>();

const model = defineModel<string>();
const id = useId();
const input = useTemplateRef('input');

// The attribute only works when the browser loads a whole page, not when Inertia swaps one in...
onMounted(() => {
    if (props.autofocus) {
        input.value?.focus();
    }
});
</script>

<template>
    <div class="grid content-start gap-1.5">
        <label :for="id" class="text-sm font-medium">{{ label }}</label>
        <input
            :id="id"
            ref="input"
            v-model="model"
            v-bind="$attrs"
            :aria-invalid="error ? true : undefined"
            :aria-describedby="error || hint ? `${id}-note` : undefined"
            class="border-line placeholder:text-muted aria-invalid:border-danger h-10 w-full rounded-[10px] border bg-raised px-3 text-sm"
        />
        <p v-if="error || hint" :id="`${id}-note`" class="text-sm" :class="error ? 'text-danger' : 'text-muted'">
            {{ error || hint }}
        </p>
    </div>
</template>
