<script setup lang="ts">
import { Head, Link, usePage } from '@inertiajs/vue3';

import AppLogo from '@/components/AppLogo.vue';

defineProps<{ title: string; subtitle?: string }>();

const page = usePage();
</script>

<template>
    <Head :title="title" />
    <main class="mx-auto flex min-h-screen w-full max-w-sm flex-col justify-center px-5 py-12">
        <Link href="/" class="mb-10 self-start"><AppLogo /></Link>
        <h1 class="mb-8 text-3xl leading-tight font-medium tracking-tight">
            {{ title }}
            <span v-if="subtitle" class="text-muted block">{{ subtitle }}</span>
        </h1>
        <p
            v-if="page.props.status"
            role="status"
            class="bg-success-soft text-success mb-6 rounded-lg px-3 py-2 text-sm"
        >
            {{ page.props.status }}
        </p>
        <slot />
        <div v-if="$slots.footer" class="text-muted mt-8 text-sm"><slot name="footer" /></div>
    </main>
</template>
