<script setup lang="ts">
defineProps<{ title?: string; description?: string }>();
</script>

<template>
    <section class="border-line min-w-0 rounded-xl border bg-raised p-5 md:p-6">
        <header v-if="title" class="mb-5 flex flex-wrap items-start justify-between gap-x-6 gap-y-3">
            <div class="min-w-0">
                <h2 class="text-lg leading-snug font-medium tracking-tight wrap-anywhere">{{ title }}</h2>
                <p v-if="description" class="text-muted mt-1 max-w-[65ch] text-sm leading-relaxed">{{ description }}</p>
            </div>
            <slot name="actions" />
        </header>
        <slot />
    </section>
</template>
