<script setup lang="ts">
import { Link } from '@inertiajs/vue3';
import { computed } from 'vue';

const props = withDefaults(
    defineProps<{
        href?: string;
        variant?: 'primary' | 'secondary' | 'danger';
        size?: 'sm' | 'md' | 'lg';
        type?: 'button' | 'submit';
        disabled?: boolean;
    }>(),
    { href: undefined, variant: 'primary', size: 'md', type: 'button' },
);

const variants = {
    primary: 'border-transparent bg-accent text-on-accent hover:bg-accent-strong',
    secondary: 'border-line bg-raised text-ink hover:bg-surface',
    danger: 'border-line bg-raised text-danger hover:bg-danger-soft',
};

const sizes = {
    sm: 'h-8 rounded-lg px-3 text-sm',
    md: 'h-10 rounded-[10px] px-4 text-sm',
    lg: 'h-12 rounded-xl px-5 text-base',
};

const classes = computed(() => [
    'inline-flex items-center justify-center gap-2 border font-medium whitespace-nowrap transition-colors',
    'disabled:pointer-events-none disabled:opacity-50',
    variants[props.variant],
    sizes[props.size],
]);
</script>

<template>
    <Link v-if="href" :href="href" :class="classes"><slot /></Link>
    <button v-else :type="type" :disabled="disabled" :class="classes"><slot /></button>
</template>
