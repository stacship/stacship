<script setup lang="ts">
import { useId } from 'vue';

defineOptions({ inheritAttrs: false });
defineProps<{ label: string; hint?: string; error?: string }>();

const model = defineModel<string>();
const id = useId();
</script>

<template>
    <div class="grid content-start gap-1.5">
        <label :for="id" class="text-sm font-medium">{{ label }}</label>
        <textarea
            :id="id"
            v-model="model"
            rows="7"
            v-bind="$attrs"
            :aria-invalid="error ? true : undefined"
            :aria-describedby="error || hint ? `${id}-note` : undefined"
            class="border-line placeholder:text-muted aria-invalid:border-danger bg-raised w-full rounded-[10px] border px-3 py-2.5 text-sm leading-relaxed"
        />
        <p v-if="error || hint" :id="`${id}-note`" class="text-sm" :class="error ? 'text-danger' : 'text-muted'">
            {{ error || hint }}
        </p>
    </div>
</template>
