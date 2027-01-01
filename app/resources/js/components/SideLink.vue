<script setup lang="ts">
import { Link } from '@inertiajs/vue3';
import type { Component } from 'vue';

defineProps<{ href: string; icon: Component; current?: boolean }>();
</script>

<template>
    <Link
        :href="href"
        :aria-current="current ? 'page' : undefined"
        class="group text-muted hover:text-ink aria-[current=page]:text-ink relative flex h-10 items-center gap-2.5 rounded-lg px-2.5 text-sm font-medium whitespace-nowrap transition-colors hover:bg-raised/60 focus-visible:-outline-offset-2 aria-[current=page]:bg-raised md:h-8"
    >
        <span v-if="current" class="bg-accent absolute inset-y-2 left-0 w-[3px] rounded-full" aria-hidden="true" />
        <component :is="icon" class="size-4 shrink-0" stroke-width="1.75" aria-hidden="true" />
        <slot />
    </Link>
</template>
