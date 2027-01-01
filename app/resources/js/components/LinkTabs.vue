<script setup lang="ts">
import { Link } from '@inertiajs/vue3';
import { onMounted, useTemplateRef } from 'vue';

defineProps<{ label: string; links: { label: string; href: string; current: boolean }[] }>();

// On a phone, not every link fits...
const nav = useTemplateRef('nav');
onMounted(() => {
    const current = nav.value?.querySelector<HTMLElement>('[aria-current=page]');
    if (nav.value && current) {
        nav.value.scrollLeft = current.offsetLeft - (nav.value.clientWidth - current.offsetWidth) / 2;
    }
});
</script>

<template>
    <nav
        ref="nav"
        :aria-label="label"
        class="bg-surface relative flex max-w-full [scrollbar-width:none] overflow-x-auto rounded-[10px] p-1 md:flex-wrap"
    >
        <Link
            v-for="link in links"
            :key="link.href"
            :href="link.href"
            :aria-current="link.current ? 'page' : undefined"
            class="text-muted hover:text-ink aria-[current=page]:border-line aria-[current=page]:text-ink rounded-lg border border-transparent px-2.5 py-1 text-sm font-medium whitespace-nowrap transition-colors aria-[current=page]:bg-raised"
        >
            {{ link.label }}
        </Link>
    </nav>
</template>
