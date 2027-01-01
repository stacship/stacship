<script setup lang="ts">
import AppCard from '@/components/AppCard.vue';
import CopyText from '@/components/CopyText.vue';

/** For what can't be shown again. `what` it is in a word, such as `key`. */
defineProps<{ title: string; description: string; what: string; text: string }>();
</script>

<template>
    <AppCard :title="title" :description="description" role="status"><CopyText :what="what" :text="text" /></AppCard>
</template>
