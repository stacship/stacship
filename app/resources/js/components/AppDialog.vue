<script setup lang="ts">
import { X } from '@lucide/vue';
import { useId, useTemplateRef, watch } from 'vue';

defineProps<{ title: string }>();

const open = defineModel<boolean>('open', { required: true });
const dialog = useTemplateRef('dialog');
const id = useId();
// Selecting text can end outside, and that mustn't close it...
let startedOutside = false as boolean;

watch(open, (isOpen) => (isOpen ? dialog.value?.showModal() : dialog.value?.close()));
</script>

<template>
    <dialog
        ref="dialog"
        :aria-labelledby="id"
        autofocus
        class="border-line shadow-float backdrop:bg-shade text-ink m-auto outline-none w-[min(28rem,calc(100vw-2.5rem))] rounded-xl border bg-raised text-left whitespace-normal"
        @close="open = false"
        @pointerdown="startedOutside = $event.target === dialog"
        @click.self="startedOutside && (open = false)"
    >
        <!-- The space around the text is in here, because a click on the dialog itself is one outside of it. -->
        <div class="p-6">
            <div class="flex items-start justify-between gap-4">
                <h2 :id="id" class="min-w-0 text-lg font-medium tracking-tight wrap-anywhere">{{ title }}</h2>
                <button
                    type="button"
                    class="text-muted hover:text-ink hover:bg-surface -mt-1 -mr-2 flex size-9 shrink-0 cursor-pointer items-center justify-center rounded-lg transition-colors"
                    aria-label="Close"
                    @click="open = false"
                >
                    <X class="size-4" stroke-width="1.75" aria-hidden="true" />
                </button>
            </div>
            <div v-if="open" class="mt-2"><slot /></div>
        </div>
    </dialog>
</template>
