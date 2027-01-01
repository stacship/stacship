<script setup lang="ts">
import AppButton from '@/components/AppButton.vue';

defineProps<{ error: { status: number; message: string } }>();
</script>

<template>
    <main class="flex min-h-screen flex-col items-start justify-center gap-6 px-6 md:px-24">
        <h1 class="text-5xl font-medium tracking-tight">
            {{ error.status }}
            <span class="text-muted block">{{ error.message }}</span>
        </h1>
        <AppButton href="/" variant="secondary">Back to home</AppButton>
    </main>
</template>
