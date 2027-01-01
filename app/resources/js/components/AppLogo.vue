<script setup lang="ts">
/** `compact` shows only the mark. Its name is still read out. */
defineProps<{ compact?: boolean }>();
</script>

<template>
    <span class="inline-flex items-center gap-2 text-lg font-semibold tracking-tight">
        <!-- The same drawing as public/favicon.svg. -->
        <svg viewBox="0 0 512 512" class="size-7" aria-hidden="true">
            <rect width="512" height="512" rx="120" fill="var(--color-accent)" />
            <g class="logo-ship" fill="var(--color-on-accent)">
                <rect x="240" y="113" width="78" height="47" rx="23.5" />
                <rect x="194" y="179" width="124" height="47" rx="23.5" />
                <rect x="147" y="245" width="171" height="47" rx="23.5" />
                <rect x="337" y="113" width="28" height="179" rx="14" />
                <path d="M108.5 318.5h295l-33.5 63.5q-9 16.5-27 16.5H170q-18 0-27-16.5z" />
            </g>
        </svg>
        <span :class="{ 'sr-only': compact }">StacShip</span>
    </span>
</template>
