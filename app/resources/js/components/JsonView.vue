<script setup lang="ts">
defineProps<{ value: unknown }>();
</script>

<template>
    <pre
        class="border-line bg-surface max-h-96 overflow-auto rounded-lg border px-3 py-2 font-mono text-sm wrap-anywhere whitespace-pre-wrap"
        tabindex="0"
        >{{ typeof value === 'string' ? value : JSON.stringify(value, null, 2) }}</pre>
</template>
