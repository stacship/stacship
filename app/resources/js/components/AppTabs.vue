<script setup lang="ts">
defineProps<{ options: { value: string; label: string }[]; label: string }>();

const model = defineModel<string>({ required: true });
</script>

<template>
    <div role="group" :aria-label="label" class="bg-surface inline-flex rounded-[10px] p-1">
        <button
            v-for="option in options"
            :key="option.value"
            type="button"
            :aria-pressed="model === option.value"
            class="text-muted aria-pressed:border-line aria-pressed:text-ink rounded-lg border border-transparent px-3 py-1 text-sm font-medium transition-colors aria-pressed:bg-raised"
            @click="model = option.value"
        >
            {{ option.label }}
        </button>
    </div>
</template>
