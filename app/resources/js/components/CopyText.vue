<script setup lang="ts">
import { ref, useTemplateRef, watch } from 'vue';

import AppButton from '@/components/AppButton.vue';

/** `what` it is in a word, such as `key`. More buttons go in the slot, and then the text has its own line. */
const props = defineProps<{ what: string; text: string; variant?: 'primary' | 'secondary' }>();

const shown = useTemplateRef('shown');
const copying = ref<'copied' | 'blocked'>();
watch(
    () => props.text,
    () => (copying.value = undefined),
);

async function copy() {
    try {
        await navigator.clipboard.writeText(props.text);
        copying.value = 'copied';
    } catch {
        // Some browsers don't allow it...
        getSelection()?.selectAllChildren(shown.value!);
        copying.value = 'blocked';
    }
}
</script>

<template>
    <div>
        <div class="flex flex-wrap items-center gap-3">
            <code
                ref="shown"
                :class="$slots.default ? 'basis-full' : 'basis-64'"
                class="border-line bg-surface min-w-0 flex-1 rounded-[10px] border px-3 py-2.5 font-mono text-sm break-all whitespace-pre-line select-all"
                >{{ text }}</code
            >
            <AppButton :variant="variant" @click="copy">
                {{ copying === 'copied' ? 'Copied' : `Copy ${what}` }}
            </AppButton>
            <slot />
        </div>
        <p v-if="copying === 'blocked'" role="alert" class="text-danger mt-3 text-sm">
            Your browser blocked copying. The {{ what }} is selected, so press Ctrl+C or ⌘C.
        </p>
    </div>
</template>
