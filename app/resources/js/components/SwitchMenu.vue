<script setup lang="ts">
import { Link } from '@inertiajs/vue3';
import { ChevronsUpDown } from '@lucide/vue';
import type { Component } from 'vue';

import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';

/** One step of the top bar: where you are, and a menu to go somewhere else on the same level. */
defineProps<{ icon: Component; label: string; href?: string; action: string }>();
const open = defineModel<boolean>('open', { required: true });
</script>

<template>
    <div class="flex min-w-0 items-center gap-1">
        <component
            :is="href ? Link : 'span'"
            :href="href"
            class="flex min-w-0 items-center gap-2 rounded-lg px-1.5 py-1 text-sm font-medium"
        >
            <component :is="icon" class="text-muted size-4 shrink-0" stroke-width="1.75" aria-hidden="true" />
            <span class="truncate md:max-w-40 lg:max-w-56">{{ label }}</span>
        </component>
        <slot name="badge" />
        <!-- Not modal, so that ⌘K and the page keep working while it's open. -->
        <DropdownMenu v-model:open="open" :modal="false">
            <DropdownMenuTrigger
                class="text-muted hover:text-ink data-[state=open]:text-ink data-[state=open]:bg-line/60 hover:bg-line/60 flex h-9 w-7 shrink-0 cursor-pointer items-center justify-center rounded-lg transition-colors md:h-8 md:w-6"
                :aria-label="action"
            >
                <ChevronsUpDown class="size-4" stroke-width="1.75" aria-hidden="true" />
            </DropdownMenuTrigger>
            <DropdownMenuContent align="start" class="w-60">
                <slot />
            </DropdownMenuContent>
        </DropdownMenu>
    </div>
</template>
