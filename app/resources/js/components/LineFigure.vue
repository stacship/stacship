<script setup lang="ts">
import { cabinet, drawer, type Figure, hub, lockers, plug, router } from '@lucasmarkes/hairline';
import { onBeforeUnmount, onMounted, useTemplateRef } from 'vue';

/** Named one by one, so that the build leaves out the figures nobody uses. */
const figures = { cabinet, drawer, hub, lockers, plug, router };

const props = defineProps<{ name: keyof typeof figures }>();

const box = useTemplateRef('box');
let figure: Figure | undefined;
onMounted(() => {
    if (box.value) {
        figure = figures[props.name](box.value, { theme: 'light' });
    }
});
onBeforeUnmount(() => figure?.destroy());
</script>

<template>
    <!-- Only decoration: the text beside it says the same. -->
    <div aria-hidden="true"><div ref="box" class="line-figure aspect-5/4 w-full" /></div>
</template>
