<script setup lang="ts">
import { usePage } from '@inertiajs/vue3';
import { computed } from 'vue';

import LinkTabs from '@/components/LinkTabs.vue';
import type { Project, Team } from '@/types';

const props = defineProps<{ team: Team; project: Project }>();

const page = usePage();
const links = computed(() => {
    const url = `/teams/${props.team.slug}/projects/${props.project.reference}/jobs`;
    const path = page.url.split('?')[0];

    return [
        { label: 'Queue', href: url },
        { label: 'Schedules', href: `${url}/schedules` },
        { label: 'Webhooks', href: `${url}/webhooks` },
        { label: 'Settings', href: `${url}/settings` },
    ].map((link) => ({ ...link, current: link.href === path }));
});
</script>

<template>
    <div class="mb-6 flex"><LinkTabs label="Jobs" :links="links" /></div>
</template>
